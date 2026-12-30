use super::*;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::Component;

const LIMIT: u64 = 8 * 1024 * 1024 * 1024;
const MAX_ENTRIES: usize = 100_000;

fn write_entry(
    root: &Path,
    path: &Path,
    dir: bool,
    reader: impl Read,
    budget: &mut u64,
) -> anyhow::Result<()> {
    anyhow::ensure!(
        !path.is_absolute()
            && path.components().all(|c| match c {
                Component::Normal(name) =>
                    name.to_str().is_some_and(
                        |s| files::valid_local_name(s) && !s.chars().any(char::is_control)
                    ),
                Component::CurDir => true,
                _ => false,
            }),
        "Invalid archive path"
    );
    let target = root.join(path);
    if dir {
        fs::create_dir_all(target)?;
    } else {
        fs::create_dir_all(target.parent().unwrap())?;
        let mut file = File::create_new(target)?;
        let bytes = io::copy(&mut reader.take(*budget + 1), &mut file)?;
        *budget = budget
            .checked_sub(bytes)
            .ok_or_else(|| anyhow::anyhow!("Archive exceeds 8 GiB"))?;
    }
    Ok(())
}

fn unpack(input: &Path, root: &Path) -> anyhow::Result<()> {
    let name = input.to_string_lossy().to_ascii_lowercase();
    let file = File::open(input)?;
    fs::create_dir(root)?;
    let mut budget = LIMIT;
    if name.ends_with(".zip") {
        let mut zip = zip::ZipArchive::new(file)?;
        anyhow::ensure!(zip.len() <= MAX_ENTRIES, "Too many archive entries");
        for i in 0..zip.len() {
            let entry = zip.by_index(i)?;
            anyhow::ensure!(!entry.is_symlink(), "Archive links are not supported");
            let path = entry
                .enclosed_name()
                .ok_or_else(|| anyhow::anyhow!("Invalid archive path"))?;
            write_entry(root, &path, entry.is_dir(), entry, &mut budget)?;
        }
    } else {
        let reader: Box<dyn Read> = if name.ends_with(".gz") || name.ends_with(".tgz") {
            Box::new(flate2::read::GzDecoder::new(file))
        } else if name.ends_with(".xz") || name.ends_with(".txz") {
            Box::new(lzma_rust2::XzReader::new(file, false))
        } else if name.ends_with(".bz2") || name.ends_with(".tbz2") {
            Box::new(bzip2::read::BzDecoder::new(file))
        } else {
            Box::new(file)
        };
        for (index, entry) in tar::Archive::new(reader).entries()?.enumerate() {
            anyhow::ensure!(index < MAX_ENTRIES, "Too many archive entries");
            let entry = entry?;
            let ty = entry.header().entry_type();
            anyhow::ensure!(ty.is_dir() || ty.is_file(), "Unsupported archive entry");
            let path = entry.path()?.into_owned();
            write_entry(root, &path, ty.is_dir(), entry, &mut budget)?;
        }
    }
    Ok(())
}

fn pack(root: &Path, target: &Path) -> anyhow::Result<()> {
    let file = File::create_new(target)?;
    if target
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("zip"))
    {
        let mut zip = zip::ZipWriter::new(file);
        let mut dirs = vec![root.to_owned()];
        while let Some(dir) = dirs.pop() {
            for entry in fs::read_dir(dir)? {
                let path = entry?.path();
                let name = path
                    .strip_prefix(root)?
                    .to_str()
                    .ok_or_else(|| anyhow::anyhow!("Invalid path"))?
                    .replace('\\', "/");
                let options = zip::write::SimpleFileOptions::default();
                if path.is_dir() {
                    zip.add_directory(name, options)?;
                    dirs.push(path);
                } else {
                    let mut source = File::open(path)?;
                    zip.start_file(
                        name,
                        options.large_file(source.metadata()?.len() >= u32::MAX as u64),
                    )?;
                    io::copy(&mut source, &mut zip)?;
                }
            }
        }
        zip.finish()?;
    } else {
        let mut archive = tar::Builder::new(flate2::write::GzEncoder::new(
            file,
            flate2::Compression::default(),
        ));
        archive.follow_symlinks(false);
        archive.append_dir_all(".", root)?;
        archive.into_inner()?.finish()?;
    }
    Ok(())
}

pub(super) async fn process(
    remote: Fs,
    jobs: Vec<Job>,
    dest: Option<String>,
    events: &Events,
    temp: &Path,
) -> Result<(), String> {
    let temp = tempfile::tempdir_in(temp).map_err(err)?;
    let input = temp.path().join("input");
    let output = temp.path().join("output");
    fs::create_dir(&input).map_err(err)?;
    fs::create_dir(&output).map_err(err)?;
    let mut results = Vec::new();
    for mut item in jobs {
        let name = item.planned.item.name.clone();
        let parent = item.source_dir.clone();
        item.destination_dir = input.to_str().ok_or("Invalid path")?.into();
        copy(remote.clone(), Fs::Local, item, events, false).await?;
        if dest.is_none() {
            let folder = format!("{name}.unpacked");
            let source = input.join(&name);
            let target = output.join(&folder);
            tokio::task::spawn_blocking(move || unpack(&source, &target))
                .await
                .map_err(err)?
                .map_err(err)?;
            results.push((parent, folder, true));
        }
    }
    if let Some(path) = dest {
        let (parent, name) = path.rsplit_once('/').ok_or("Invalid archive path")?;
        if !files::valid_local_name(name) {
            return Err("Invalid archive name".into());
        }
        let target = output.join(name);
        tokio::task::spawn_blocking(move || pack(&input, &target))
            .await
            .map_err(err)?
            .map_err(err)?;
        results.push((
            if parent.is_empty() {
                "/".into()
            } else {
                parent.to_owned()
            },
            name.to_owned(),
            false,
        ));
    }
    for (parent, name, dir) in results {
        let upload = job(
            Direction::Upload,
            output.to_str().ok_or("Invalid path")?.into(),
            parent,
            name,
            dir,
        );
        copy(Fs::Local, remote.clone(), upload, events, false).await?;
    }
    Ok(())
}
