use eframe::egui;
use std::{
    io,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    thread::JoinHandle,
    time::Duration,
};
use termian_native::{
    file_clients::{self, Action, Entry, Output, Protocol},
    language::{self, text as tr},
};

pub fn run() {
    if let Some(language) = std::env::args()
        .nth(2)
        .and_then(|arg| serde_json::from_str(&arg).ok())
    {
        language::set(language);
    }
    let _ = eframe::run_native(
        tr("File Clients"),
        eframe::NativeOptions {
            viewport: egui::ViewportBuilder::default().with_inner_size([630., 580.]),
            ..Default::default()
        },
        Box::new(|cc| {
            crate::desktop_style::apply(&cc.egui_ctx);
            let ctx = cc.egui_ctx.clone();
            std::thread::spawn(move || {
                let _ = io::copy(&mut io::stdin().lock(), &mut io::sink());
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            });
            Ok(Box::new(Clients::default()))
        }),
    );
}

struct Job {
    cancel: Arc<AtomicBool>,
    worker: JoinHandle<Result<Output, String>>,
}

struct Clients {
    protocol: Protocol,
    endpoint: String,
    path: String,
    listed_path: String,
    remote_file: String,
    remotes: Vec<String>,
    entries: Vec<Entry>,
    listing: String,
    local_file: Option<PathBuf>,
    upload: bool,
    job: Option<Job>,
    status: String,
}

impl Default for Clients {
    fn default() -> Self {
        Self {
            protocol: Protocol::Scp,
            endpoint: String::new(),
            path: String::new(),
            listed_path: String::new(),
            remote_file: String::new(),
            remotes: Vec::new(),
            entries: Vec::new(),
            listing: String::new(),
            local_file: None,
            upload: false,
            job: None,
            status: String::new(),
        }
    }
}

impl Drop for Clients {
    fn drop(&mut self) {
        if let Some(job) = self.job.take() {
            job.cancel.store(true, Ordering::Relaxed);
            let _ = job.worker.join();
        }
    }
}

impl Clients {
    fn start(&mut self, action: Action) {
        if matches!(&action, Action::Browse { .. }) {
            self.listed_path = self.path.clone();
            self.listing.clear();
            self.entries.clear();
        }
        let cancel = Arc::new(AtomicBool::new(false));
        let flag = cancel.clone();
        let worker = std::thread::spawn(move || file_clients::execute(action, &flag));
        self.job = Some(Job { worker, cancel });
        self.status.clear();
    }

    fn browse(&mut self) {
        self.start(Action::Browse {
            protocol: self.protocol,
            endpoint: self.endpoint.clone(),
            path: self.path.clone(),
        });
    }

    fn finish(&mut self, ctx: &egui::Context) {
        let Some(job) = self.job.as_ref() else { return };
        if !job.worker.is_finished() {
            ctx.request_repaint_after(Duration::from_millis(100));
            return;
        }
        let Some(job) = self.job.take() else { return };
        match job.worker.join() {
            Ok(Ok(Output::Remotes(remotes))) => {
                if remotes.is_empty() {
                    self.status =
                        tr("No remotes match this protocol. Configure one with rclone config.")
                            .into();
                }
                if !remotes.contains(&self.endpoint) {
                    self.clear_paths();
                    self.endpoint = remotes.first().cloned().unwrap_or_default();
                }
                self.remotes = remotes;
            }
            Ok(Ok(Output::Entries(entries))) => self.entries = entries,
            Ok(Ok(Output::Listing(listing))) => self.listing = listing,
            Ok(Ok(Output::Transferred)) => self.status = tr("Transfer complete.").into(),
            Ok(Err(error)) => self.status = tr(&error).to_owned(),
            Err(_) => self.status = tr("The file operation stopped.").into(),
        }
    }

    fn clear_paths(&mut self) {
        self.path.clear();
        self.remote_file.clear();
        self.listed_path.clear();
        self.entries.clear();
        self.listing.clear();
    }

    fn endpoint_controls(&mut self, ui: &mut egui::Ui) {
        if self.protocol.backend().is_some() {
            ui.label(tr("Set up credentials and remotes with rclone config."));
            ui.horizontal_wrapped(|ui| {
                let previous = self.endpoint.clone();
                egui::ComboBox::from_id_salt("file-client-remote")
                    .selected_text(if self.endpoint.is_empty() {
                        tr("Select remote")
                    } else {
                        &self.endpoint
                    })
                    .show_ui(ui, |ui| {
                        for remote in &self.remotes {
                            ui.selectable_value(&mut self.endpoint, remote.clone(), remote);
                        }
                    });
                if self.endpoint != previous {
                    self.clear_paths();
                }
                if ui.button(tr("Load remotes")).clicked() {
                    self.start(Action::Remotes(self.protocol));
                }
            });
        } else {
            let label = if self.protocol == Protocol::Scp {
                tr("SSH host, alias or user@host")
            } else {
                tr("NFS server and export URL")
            };
            ui.label(label);
            if ui.text_edit_singleline(&mut self.endpoint).changed() {
                self.clear_paths();
            }
            if self.protocol == Protocol::Scp {
                ui.label(tr(
                    "Use an SSH key or agent. Verify the host key in OpenSSH first.",
                ));
            } else {
                ui.label(tr(
                    "Install nfs-ls and nfs-cp from libnfs. NFS sends files without encryption.",
                ));
            }
        }
        if self.protocol == Protocol::Ftp {
            ui.label(tr("FTP sends credentials and files without encryption."));
        }
    }

    fn listing_controls(&mut self, ui: &mut egui::Ui) {
        if self.protocol == Protocol::Scp {
            return;
        }
        ui.label(tr("Remote folder"));
        ui.horizontal_wrapped(|ui| {
            if ui.text_edit_singleline(&mut self.path).changed() {
                self.entries.clear();
                self.listing.clear();
            }
            let can_browse = !self.endpoint.is_empty();
            if ui
                .add_enabled(can_browse, egui::Button::new(tr("Browse")))
                .clicked()
            {
                self.browse();
            }
            if ui
                .add_enabled(
                    can_browse && !self.path.is_empty(),
                    egui::Button::new(tr("Up")),
                )
                .clicked()
            {
                self.path = self
                    .path
                    .trim_end_matches('/')
                    .rsplit_once('/')
                    .map_or("", |(parent, _)| parent)
                    .into();
                self.browse();
            }
        });
        let mut next = None;
        egui::ScrollArea::vertical()
            .id_salt("file-client-list")
            .max_height(220.)
            .show(ui, |ui| {
                if !self.listing.is_empty() {
                    ui.monospace(&self.listing);
                }
                for entry in &self.entries {
                    let path = if self.listed_path.is_empty() {
                        entry.name.clone()
                    } else {
                        format!("{}/{}", self.listed_path.trim_end_matches('/'), entry.name)
                    };
                    let label = if entry.is_dir {
                        format!("{}/", entry.name)
                    } else {
                        entry.name.clone()
                    };
                    if ui
                        .selectable_label(!entry.is_dir && self.remote_file == path, label)
                        .clicked()
                    {
                        if entry.is_dir {
                            next = Some(path);
                        } else {
                            self.remote_file = path;
                        }
                    }
                }
            });
        if let Some(path) = next {
            self.path = path;
            self.browse();
        }
    }

    fn transfer_controls(&mut self, ui: &mut egui::Ui) {
        ui.separator();
        ui.horizontal(|ui| {
            let prior = self.upload;
            ui.selectable_value(&mut self.upload, false, tr("Download"));
            ui.selectable_value(&mut self.upload, true, tr("Upload"));
            if prior != self.upload {
                self.local_file = None;
            }
        });
        ui.label(tr("Remote file path"));
        ui.text_edit_singleline(&mut self.remote_file);
        if ui.button(tr("Select local file")).clicked() {
            let dialog = rfd::FileDialog::new();
            if let Some(local) = if self.upload {
                dialog.pick_file()
            } else {
                dialog.save_file()
            } {
                self.local_file = Some(local);
            }
        }
        if let Some(local) = &self.local_file {
            ui.label(local.display().to_string());
        }
        if self.upload && self.protocol != Protocol::Nfs {
            ui.label(tr("Uploading can replace an existing remote file."));
        }
        let ready =
            !self.endpoint.is_empty() && !self.remote_file.is_empty() && self.local_file.is_some();
        if ui
            .add_enabled(
                ready,
                egui::Button::new(tr(if self.upload { "Upload" } else { "Download" })),
            )
            .clicked()
        {
            if let Some(local) = self.local_file.clone() {
                self.start(Action::Transfer {
                    protocol: self.protocol,
                    endpoint: self.endpoint.clone(),
                    remote: self.remote_file.clone(),
                    local,
                    upload: self.upload,
                });
            }
        }
    }
}

impl eframe::App for Clients {
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        self.finish(ctx);
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.heading(tr("File Clients"));
            let busy = self.job.is_some();
            egui::ScrollArea::vertical().show(ui, |ui| {
                ui.add_enabled_ui(!busy, |ui| {
                    let prior = self.protocol;
                    egui::ComboBox::from_id_salt("file-client-protocol")
                        .selected_text(tr(self.protocol.label()))
                        .show_ui(ui, |ui| {
                            for protocol in Protocol::ALL {
                                ui.selectable_value(
                                    &mut self.protocol,
                                    protocol,
                                    tr(protocol.label()),
                                );
                            }
                        });
                    if self.protocol != prior {
                        self.endpoint.clear();
                        self.remotes.clear();
                        self.status.clear();
                        self.clear_paths();
                    }
                    self.endpoint_controls(ui);
                    self.listing_controls(ui);
                    self.transfer_controls(ui);
                });
                if let Some(job) = self.job.as_ref() {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        if ui.button(tr("Cancel")).clicked() {
                            job.cancel.store(true, Ordering::Relaxed);
                        }
                    });
                }
                if !self.status.is_empty() {
                    ui.label(&self.status);
                }
            });
        });
        if self.job.is_some() {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
    }
}
