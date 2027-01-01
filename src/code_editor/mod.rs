mod format;
mod view;

use gpui::{App, Global};
use serde::{Deserialize, Serialize};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Sender};
use termian_native::editor_file::{local, Reply, Request, LIMIT};
use termian_native::remote_fs::EditorFile;

#[derive(Serialize, Deserialize)]
enum Message {
    Reply(Reply),
    Lock(bool),
}

#[derive(Default)]
struct Editors(Vec<std::sync::Weak<Sender<Message>>>);
impl Global for Editors {}

pub fn lock(value: bool, cx: &mut App) {
    cx.default_global::<Editors>().0.retain(|tx| {
        tx.upgrade()
            .is_some_and(|tx| tx.send(Message::Lock(value)).is_ok())
    });
}

fn next<T: serde::de::DeserializeOwned>(reader: &mut impl BufRead) -> Option<T> {
    let mut line = Vec::new();
    Read::by_ref(reader)
        .take((LIMIT * 6 + 1024) as u64)
        .read_until(b'\n', &mut line)
        .ok()?;
    if line.last() != Some(&b'\n') {
        return None;
    }
    serde_json::from_slice(&line).ok()
}

fn send<T: Serialize>(out: &mut impl Write, value: &T) -> io::Result<()> {
    serde_json::to_writer(&mut *out, value)?;
    out.write_all(b"\n")?;
    out.flush()
}

pub fn open(path: String, remote: Option<(String, EditorFile)>, cx: &mut App) -> io::Result<()> {
    if let Some((label, file)) = remote {
        open_remote(path, label, move |request| file.request(request), cx)
    } else {
        let local_path = path.clone();
        open_with(path, None, move |request| local(std::path::Path::new(&local_path), request), cx)
    }
}

pub fn open_remote(path: String, label: String, request: impl Fn(Request) -> Reply + Send + 'static, cx: &mut App) -> io::Result<()> {
    open_with(path, Some(label), request, cx)
}

fn open_with(path: String, label: Option<String>, request: impl Fn(Request) -> Reply + Send + 'static, cx: &mut App) -> io::Result<()> {
    let mut child = Command::new(std::env::current_exe()?)
        .env("TERMIAN_WINDOW_PALETTE", crate::ui::appearance::window_palette())
        .arg("--code-editor")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let mut input = child.stdin.take().unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap());
    let (tx, rx) = mpsc::channel();
    let editors = cx.default_global::<Editors>();
    let tx = std::sync::Arc::new(tx);
    editors.0.retain(|e| e.strong_count() > 0);
    editors.0.push(std::sync::Arc::downgrade(&tx));
    let header = (path, label);
    std::thread::spawn(move || {
        if send(&mut input, &header).is_err() {
            return;
        }
        for msg in rx {
            if send(&mut input, &msg).is_err() {
                break;
            }
        }
    });
    std::thread::spawn(move || {
        while let Some(req) = next::<Request>(&mut output) {
            let result = request(req);
            if tx.send(Message::Reply(result)).is_err() {
                break;
            }
        }
        drop(tx);
        let _ = child.wait();
    });
    Ok(())
}

pub fn run() {
    let Some((title, remote)) = next::<(String, Option<String>)>(&mut io::stdin().lock()) else {
        return;
    };
    let _ = eframe::run_native(
        "Termian Code & Text Editor",
        Default::default(),
        Box::new(move |cc| {
            crate::desktop_style::apply(&cc.egui_ctx);
            let (tx, rx) = mpsc::channel();
            let ctx = cc.egui_ctx.clone();
            std::thread::spawn(move || {
                let stdin = io::stdin();
                let mut reader = stdin.lock();
                while let Some(msg) = next::<Message>(&mut reader) {
                    if tx.send(msg).is_err() {
                        return;
                    }
                    ctx.request_repaint();
                }
                std::process::exit(0);
            });
            Ok(Box::new(view::Editor::new(title, remote, rx)))
        }),
    );
}
