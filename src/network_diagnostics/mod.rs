mod map;
mod view;

use serde::{Deserialize, Serialize};
use std::{
    collections::VecDeque,
    io::{self, BufRead, Write},
    process::{Command, Stdio},
    sync::{
        mpsc::{self, SyncSender, TrySendError},
        LazyLock, Mutex,
    },
};

#[derive(Clone, Serialize, Deserialize)]
struct Entry {
    time: String,
    source: String,
    text: String,
}

impl Entry {
    fn new(source: &str, text: &str) -> Self {
        Self {
            time: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
            source: source.into(),
            text: termian_native::assistant::mask_secrets(text)
                .chars()
                .filter(|c| !c.is_control() || matches!(*c, '\n' | '\t'))
                .take(4096)
                .collect(),
        }
    }
}

#[derive(Default)]
struct Journal {
    entries: VecDeque<Entry>,
    windows: Vec<(u32, SyncSender<Entry>)>,
}
static JOURNAL: LazyLock<Mutex<Journal>> = LazyLock::new(Default::default);

pub fn record(source: &str, text: &str) {
    let entry = Entry::new(source, text);
    let mut journal = JOURNAL.lock().unwrap();
    if journal.entries.len() == 256 {
        journal.entries.pop_front();
    }
    journal.entries.push_back(entry.clone());
    journal.windows.retain(|(_, tx)| {
        !matches!(
            tx.try_send(entry.clone()),
            Err(TrySendError::Disconnected(_))
        )
    });
}

pub fn close() {
    JOURNAL.lock().unwrap().windows.clear();
}

pub fn open() -> io::Result<()> {
    let mut child = Command::new(std::env::current_exe()?)
        .env("TERMIAN_WINDOW_PALETTE", crate::ui::appearance::window_palette())
        .arg("--network-diagnostics")
        .stdin(Stdio::piped())
        .spawn()?;
    let mut pipe = child.stdin.take().unwrap();
    let (tx, rx) = mpsc::sync_channel(256);
    let mut journal = JOURNAL.lock().unwrap();
    let entries = journal.entries.clone();
    let id = child.id();
    journal.windows.push((id, tx));
    drop(journal);
    std::thread::spawn(move || {
        for entry in entries.into_iter().chain(rx) {
            if serde_json::to_writer(&mut pipe, &entry).is_err()
                || pipe.write_all(b"\n").and_then(|_| pipe.flush()).is_err()
            {
                break;
            }
        }
    });
    std::thread::spawn(move || {
        let _ = child.wait();
        JOURNAL
            .lock()
            .unwrap()
            .windows
            .retain(|(pid, _)| *pid != id);
    });
    Ok(())
}

pub fn run() {
    let _ = eframe::run_native(
        "Termian Network Diagnostics",
        Default::default(),
        Box::new(|cc| {
            crate::desktop_style::apply(&cc.egui_ctx);
            let ctx = cc.egui_ctx.clone();
            let (tx, rx) = mpsc::channel();
            std::thread::spawn(move || {
                for line in io::stdin()
                    .lock()
                    .lines()
                    .map_while(std::result::Result::ok)
                {
                    if let Ok(entry) = serde_json::from_str::<Entry>(&line) {
                        if tx.send(entry).is_err() {
                            return;
                        }
                        ctx.request_repaint();
                    }
                }
                ctx.send_viewport_cmd(eframe::egui::ViewportCommand::Visible(false));
                ctx.send_viewport_cmd(eframe::egui::ViewportCommand::Close);
                ctx.request_repaint();
            });
            Ok(Box::new(view::Diagnostics::new(rx)))
        }),
    );
}
