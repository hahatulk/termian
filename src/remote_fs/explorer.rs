use super::{open_sftp, raw_session, Operation};
use crate::files::{self, join, Entry};
use crate::transfer::{
    self, Control, Destination, Direction, Fs, Item, Job, Planned, TransferEvent,
};
use futures::channel::{
    mpsc::{unbounded, UnboundedSender},
    oneshot,
};
use russh_sftp::{client::SftpSession, protocol::OpenFlags};
use std::{path::Path, sync::Arc};

mod archive;

pub enum Action {
    Symlink(String, String),
    Change(Vec<Operation>),
    Create(String),
    Hardlink(String, String),
    Transfer(Vec<Job>),
    Copy(Vec<Job>),
    Search(String, String),
    Usage(String),
    Compress(Vec<Job>, String),
    Extract(Vec<Job>),
}

pub enum Event {
    Progress(String),
    Conflict(String, oneshot::Sender<bool>),
    Retry(String),
    Control(UnboundedSender<Control>),
    Results(Vec<(String, Entry)>),
    Done(Result<(), String>),
}

pub(crate) struct Task {
    pub action: Action,
    pub events: UnboundedSender<Event>,
}

type Handle = russh::client::Handle<crate::session::Verifier>;
type Events = UnboundedSender<Event>;

impl Task {
    pub async fn run(self, handle: &Handle, temp: &Path) {
        let result = run(handle, self.action, &self.events, temp).await;
        let _ = self.events.unbounded_send(Event::Done(result));
    }
}

fn err(error: impl std::fmt::Display) -> String {
    error.to_string()
}

async fn run(handle: &Handle, action: Action, events: &Events, temp: &Path) -> Result<(), String> {
    let sftp = Arc::new(open_sftp(handle).await?);
    match action {
        Action::Symlink(from,to)=> {
            if sftp.symlink_metadata(&to).await.is_ok(){return Err("Destination exists.".into())}
            sftp.symlink(from,to).await.map_err(err)
        }
        Action::Create(path) => {
            use tokio::io::AsyncWriteExt;
            let mut file = sftp
                .open_with_flags_and_attributes(
                    path,
                    OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::EXCLUDE,
                    russh_sftp::client::fs::Metadata {
                        permissions: Some(0o600),
                        ..Default::default()
                    },
                )
                .await
                .map_err(err)?;
            file.shutdown().await.map_err(err)
        }
        Action::Hardlink(from, to) => {
            if sftp.hardlink(from, to).await.map_err(err)? {
                Ok(())
            } else {
                Err("The server does not support hard links.".into())
            }
        }
        Action::Change(ops) => {
            let raw = if ops.iter().any(|op| matches!(op,Operation::Remove { is_dir:true,.. })) {
                raw_session(handle).await.map(Arc::new)
            } else {None};
            let fs = Fs::Remote(sftp.clone(), raw);
            for op in ops {
                if events.is_closed() {
                    return Err("Cancelled".into());
                }
                match op {
                    Operation::MakeDir(path) => sftp.create_dir(path).await.map_err(err)?,
                    Operation::Rename { from, to } => {
                        if fs.kind(&to).await?.is_some() {
                            return Err(format!("{to}: already exists"));
                        }
                        fs.rename(&from, &to).await?;
                    }
                    Operation::Chmod { path, mode } => {
                        if sftp
                            .symlink_metadata(&path)
                            .await
                            .map_err(err)?
                            .is_symlink()
                        {
                            return Err("Cannot change link permissions.".into());
                        }
                        fs.chmod(&path, mode).await?;
                    }
                    op => super::operate(&fs, vec![op]).await?,
                }
            }
            Ok(())
        }
        Action::Search(root, query) => scan(&sftp, root, Some(query.to_lowercase()), events).await,
        Action::Usage(root) => scan(&sftp, root, None, events).await,
        action => {
            let fs = Fs::Remote(sftp, raw_session(handle).await.map(Arc::new));
            match action {
                Action::Transfer(jobs) => {
                    for job in jobs {
                        let (source, target) = match job.direction {
                            Direction::Upload => (Fs::Local, fs.clone()),
                            Direction::Download => (fs.clone(), Fs::Local),
                        };
                        copy(source, target, job, events, true).await?;
                    }
                }
                Action::Copy(jobs) => {
                    for job in jobs {
                        copy(fs.clone(), fs.clone(), job, events, true).await?;
                    }
                }
                Action::Compress(jobs, dest) => {
                    archive::process(fs, jobs, Some(dest), events, temp).await?
                }
                Action::Extract(jobs) => archive::process(fs, jobs, None, events, temp).await?,
                _ => unreachable!(),
            }
            Ok(())
        }
    }
}

async fn scan(
    sftp: &SftpSession,
    root: String,
    query: Option<String>,
    events: &Events,
) -> Result<(), String> {
    let mut pending = vec![(root, None)];
    let mut results: Vec<(String, Entry)> = Vec::new();
    let mut count = 0;
    while let Some((path, parent)) = pending.pop() {
        events
            .unbounded_send(Event::Progress(path.clone()))
            .map_err(err)?;
        if !sftp.symlink_metadata(&path).await.map_err(err)?.is_dir() {
            return Err(format!("{path}: not a directory"));
        }
        for entry in super::directory_entries(sftp, &path, false).await? {
            count += 1;
            if count > 100_000 || results.len() >= 5000 {
                return Err("Too many entries. Select a smaller folder.".into());
            }
            let full = join(&path, &entry.name);
            if let Some(q) = &query {
                if entry.is_dir {
                    pending.push((full.clone(), None))
                }
                if entry.name.to_lowercase().contains(q) {
                    results.push((full, entry))
                }
            } else {
                let index: usize = parent.unwrap_or(results.len());
                if entry.is_dir {
                    pending.push((full.clone(), Some(index)))
                }
                if parent.is_none() {
                    let mut e = entry;
                    if e.is_dir {
                        e.size = 0;
                    }
                    results.push((full, e));
                } else if !entry.is_dir {
                    results[index].1.size = results[index].1.size.saturating_add(entry.size);
                }
            }
        }
    }
    if query.is_none() {
        results.sort_by_key(|(_, e)| std::cmp::Reverse(e.size));
    }
    events.unbounded_send(Event::Results(results)).map_err(err)
}

pub fn mode(input: &str) -> Option<u32> {
    if input.len() == 9 {
        let mut mode = 0;
        for (i, (ch, want)) in input.bytes().zip(b"rwxrwxrwx").enumerate() {
            if ch == *want {
                mode |= 0o400 >> i;
            } else if ch != b'-' {
                return None;
            }
        }
        Some(mode)
    } else {
        u32::from_str_radix(input, 8).ok().filter(|n| *n <= 0o7777)
    }
}

pub fn job(
    direction: Direction,
    source_dir: String,
    destination_dir: String,
    name: String,
    is_dir: bool,
) -> Job {
    Job {
        direction,
        source_dir,
        destination_dir,
        planned: Planned {
            target: name.clone(),
            item: Item { name, is_dir },
            destination: Destination::Create,
        },
    }
}

async fn copy(
    source: Fs,
    target: Fs,
    mut job: Job,
    events: &Events,
    replace: bool,
) -> Result<(), String> {
    let name = job.planned.item.name.clone();
    let dest = join(&job.destination_dir, &job.planned.target);
    let from = join(&job.source_dir, &name);
    if matches!((&source, &target), (Fs::Remote(..), Fs::Remote(..)))
        && (from == dest || dest.starts_with(&format!("{from}/")))
    {
        return Err("Choose a different destination.".into());
    }
    if let Some(is_dir) = target.kind(&dest).await? {
        if !replace || is_dir || job.planned.item.is_dir {
            return Err(format!("{dest}: already exists"));
        }
        let (tx, rx) = oneshot::channel();
        events
            .unbounded_send(Event::Conflict(dest, tx))
            .map_err(err)?;
        if !rx.await.map_err(err)? {
            return Err("Cancelled".into());
        }
        job.planned.destination = Destination::Replace;
    }
    let dir = job.planned.item.is_dir;
    let (control, rx) = unbounded();
    events
        .unbounded_send(Event::Control(control))
        .map_err(err)?;
    let result = std::sync::Mutex::new(Err("Cancelled".into()));
    transfer::transfer(source, target, job, rx, |event| {
        let update = match event {
            TransferEvent::Progress(p) => Event::Progress(format!("{name}: {}", p.summary(dir))),
            TransferEvent::Failed { path, error } => Event::Retry(format!("{path}: {error}")),
            TransferEvent::Finished => {
                *result.lock().unwrap() = Ok(());
                return;
            }
            TransferEvent::CommitFailed { error } => {
                *result.lock().unwrap() = Err(error);
                return;
            }
            _ => return,
        };
        let _ = events.unbounded_send(update);
    })
    .await;
    result.into_inner().unwrap()
}
