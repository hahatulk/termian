use eframe::egui;
use std::{
    collections::BTreeMap,
    net::Ipv4Addr,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};
use termian_native::language::{self, text as tr, Language};
use termian_native::local_servers::{Config, Protocol, Service, SshFingerprints};
use zeroize::Zeroizing;

struct Slot {
    service: Service,
    address: Ipv4Addr,
    port: u16,
    ready: bool,
    fingerprints: Option<SshFingerprints>,
    uploads: bool,
    browse: bool,
    vnc_control: bool,
}
type Slots = Arc<Mutex<BTreeMap<Protocol, Slot>>>;
struct Manager {
    protocol: Protocol,
    port: u16,
    allow_lan: bool,
    lan_address: String,
    folder: Option<PathBuf>,
    host: Option<PathBuf>,
    host_passphrase: Zeroizing<String>,
    client: Option<PathBuf>,
    uploads: bool,
    browse: bool,
    password: Zeroizing<String>,
    displays: Vec<(u32, String)>,
    display: Option<u32>,
    vnc_control: bool,
    slots: Slots,
    closed: Arc<AtomicBool>,
    error: String,
}
impl eframe::App for Manager {
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        if self.closed.load(Ordering::Acquire) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }
        let old = self.protocol;
        let mut protocols = |ui: &mut egui::Ui| {
            for p in [
                Protocol::Sftp,
                Protocol::Ssh,
                Protocol::Http,
                Protocol::Tftp,
                Protocol::Vnc,
                Protocol::Nfs,
                Protocol::Ftp,
                Protocol::Telnet,
            ] {
                ui.selectable_value(&mut self.protocol, p, p.label());
            }
        };
        let nav_frame = egui::Frame::side_top_panel(&ctx.style())
            .fill(crate::desktop_style::color(crate::theme::SIDEBAR))
            .inner_margin(12.0);
        if ctx.screen_rect().width() < 520.0 {
            egui::TopBottomPanel::top("server-protocol-tabs")
                .frame(nav_frame)
                .show(ctx, |ui| {
                    ui.horizontal_wrapped(&mut protocols);
                });
        } else {
            egui::SidePanel::left("server-protocols")
                .resizable(false)
                .exact_width(144.0)
                .frame(nav_frame)
                .show(ctx, |ui| {
                    ui.heading(tr("Local Servers"));
                    ui.separator();
                    ui.with_layout(
                        egui::Layout::top_down_justified(egui::Align::Min),
                        &mut protocols,
                    );
                });
        }
        if self.protocol != old {
            self.host_passphrase = Default::default();
            self.password = Default::default();
            self.allow_lan = false;
            self.lan_address.clear();
            self.port = self.protocol.port();
            self.uploads = false;
            self.browse = false;
            self.vnc_control = false;
            self.error.clear();
        }
        egui::CentralPanel::default().show(ctx,|ui| egui::ScrollArea::vertical().show(ui, |ui| {
            ui.heading(self.protocol.label());
            ui.colored_label(crate::desktop_style::color(crate::theme::TEXT_MUTED), tr("Servers use loopback by default. Closing this window stops them."));
            ui.separator();
            let running = self.slots.lock().unwrap().contains_key(&self.protocol);
            ui.horizontal(|ui|{ui.label(tr("Port"));ui.add_enabled(!running, egui::DragValue::new(&mut self.port).range(1..=65535));});
            if self.protocol.allows_lan() && !running {
                ui.checkbox(&mut self.allow_lan, tr("Allow access from the local network"));
                if self.allow_lan {
                    ui.label(tr("Private IPv4 address of this computer"));
                    ui.text_edit_singleline(&mut self.lan_address);
                }
            }
            if self.protocol.folder(){ui.vertical(|ui|{
                if ui.button(tr("Select folder")).clicked(){if let Some(p)=rfd::FileDialog::new().pick_folder(){self.browse=false;self.folder=Some(p);}}
                if let Some(p)=&self.folder{ui.label(p.display().to_string());}
            });}
            if matches!(self.protocol,Protocol::Sftp|Protocol::Ssh){
                ui.label(tr("SSH username: termian. Only the selected client key is accepted."));
                for(is_host,label,path)in [(true,tr("Server host private key"),&mut self.host),(false,tr("Authorized client public key"),&mut self.client)]{
                    ui.vertical(|ui|{if ui.button(label).clicked(){if let Some(p)=rfd::FileDialog::new().pick_file(){if is_host && path.as_ref()!=Some(&p){self.host_passphrase=Default::default();}*path=Some(p);}}if let Some(p)=path{ui.label(p.display().to_string());}});
                }
                if !self.slots.lock().unwrap().contains_key(&self.protocol) {
                    ui.label(tr("Server key passphrase (if encrypted)"));
                    let mut field = egui::TextEdit::singleline(&mut *self.host_passphrase).id_salt("server-key-passphrase").password(true).show(ui);
                    field.state.clear_undoer();
                    field.state.store(ui.ctx(), field.response.id);
                }
                if self.protocol==Protocol::Ssh{ui.colored_label(ui.visuals().warn_fg_color,tr("The authorized client gets an interactive shell with your operating-system account's permissions."));}
            }
            let active_uploads=self.slots.lock().unwrap().get(&self.protocol).map(|s|s.uploads);
            if matches!(self.protocol,Protocol::Sftp|Protocol::Tftp) {
                let label=tr(if self.protocol==Protocol::Sftp {"Allow new files and folders"} else {"Allow uploads of new files"});
                if let Some(mut uploads)=active_uploads {
                    ui.add_enabled(false,egui::Checkbox::new(&mut uploads,label));
                } else {
                    ui.checkbox(&mut self.uploads,label);
                }
            }
            if self.protocol==Protocol::Http {
                let active=self.slots.lock().unwrap().get(&Protocol::Http).map(|s|s.browse);
                if let Some(mut browse)=active {
                    ui.add_enabled(false,egui::Checkbox::new(&mut browse,tr("Allow folder browsing")));
                } else {
                    ui.checkbox(&mut self.browse,tr("Allow folder browsing"));
                }
            }
            if self.protocol==Protocol::Vnc {
                let running=self.slots.lock().unwrap().contains_key(&Protocol::Vnc);
                ui.add_enabled_ui(!running, |ui| {
                    if ui.button(tr("Refresh displays")).clicked() {
                        match screenshots::Screen::all() {
                            Ok(screens) => {
                                self.displays=screens.into_iter().enumerate().map(|(i,s)| {
                                    let d=s.display_info;
                                    (d.id,format!("{} {}: {} × {} ({}, {})",tr("Display"),i+1,d.width,d.height,d.x,d.y))
                                }).collect();
                                self.error.clear();
                            }
                            Err(_) => { self.displays.clear(); self.error=tr("Could not list displays.").into(); }
                        }
                    }
                    let label=self.display.map_or(tr("Primary display"), |id| self.displays.iter().find(|d|d.0==id)
                        .map_or(tr("Selected display is unavailable."), |d|d.1.as_str()));
                    egui::ComboBox::from_id_salt("vnc-display").selected_text(label).show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.display,None,tr("Primary display"));
                        for (id,label) in &self.displays { ui.selectable_value(&mut self.display,Some(*id),label.as_str()); }
                    });
                });
                #[cfg(target_os = "macos")]
                {
                    if let Some(mut active)=self.slots.lock().unwrap().get(&Protocol::Vnc).map(|s|s.vnc_control) {
                        ui.add_enabled(false,egui::Checkbox::new(&mut active,tr("Allow remote keyboard and mouse")));
                        if active {
                            ui.colored_label(ui.visuals().warn_fg_color,tr("Authenticated clients can control this computer."));
                        }
                    } else {
                        ui.checkbox(&mut self.vnc_control,tr("Allow remote keyboard and mouse"));
                        if self.vnc_control {
                            ui.colored_label(ui.visuals().warn_fg_color,tr("Authenticated clients can control this computer. Termian needs Accessibility permission."));
                        }
                    }
                }
                ui.label(tr("VNC uses loopback and is unencrypted. Use an SSH tunnel for remote access."));
                if !running {
                    ui.label(tr("VNC password (8 printable ASCII characters)"));
                    let mut field = egui::TextEdit::singleline(&mut *self.password).id_salt("vnc-server-password").password(true).show(ui);
                    field.state.clear_undoer();
                    field.state.store(ui.ctx(), field.response.id);
                }
            }
            if matches!(self.protocol, Protocol::Ftp | Protocol::Telnet) {
                if self.protocol == Protocol::Ftp {
                    ui.label(tr("FTP username: termian. The selected folder is read-only."));
                    ui.colored_label(ui.visuals().warn_fg_color, tr("FTP sends the password and files without encryption. Use SFTP on untrusted networks."));
                } else {
                    ui.colored_label(ui.visuals().warn_fg_color, tr("Telnet opens a shell as your operating-system user. It is unencrypted and available from this computer only."));
                }
                if !running {
                    ui.label(tr("Password (12 to 128 printable ASCII characters without spaces)"));
                    let mut field = egui::TextEdit::singleline(&mut *self.password).id_salt("local-server-password").password(true).show(ui);
                    field.state.clear_undoer();
                    field.state.store(ui.ctx(), field.response.id);
                }
            }
            if self.protocol==Protocol::Tftp && active_uploads.unwrap_or(self.uploads) { ui.label(tr("Any local process can read and upload files in the selected folder.")); } else if matches!(self.protocol,Protocol::Http|Protocol::Tftp|Protocol::Nfs){ui.label(tr("Read-only share. Any local process can read files in the selected folder."));}
            let mut slots=self.slots.lock().unwrap();
            slots.retain(|_,slot|match slot.service.events.try_recv(){
                Ok(Ok(fingerprints))=>{slot.ready=true;slot.fingerprints=fingerprints;true}
                Ok(Err(e))=>{self.error=e;false}
                Err(std::sync::mpsc::TryRecvError::Disconnected)=>false,
                Err(_)=>true,
            });
            if ui.add_enabled(!slots.contains_key(&self.protocol),egui::Button::new(tr("Start server"))).clicked() && !self.closed.load(Ordering::Acquire) {
                let address = if self.allow_lan {
                    self.lan_address.trim().parse::<Ipv4Addr>().map(Some)
                } else {
                    Ok(None)
                };
                match address {
                    Ok(lan_address) => {
                        let config=Config{protocol:self.protocol,port:self.port,lan_address,folder:self.folder.clone(),host_key:self.host.clone(),host_passphrase:std::mem::take(&mut self.host_passphrase),client_key:self.client.clone(),uploads:self.uploads,browse:self.browse,display:self.display,vnc_control:self.protocol==Protocol::Vnc && self.vnc_control,password:if matches!(self.protocol, Protocol::Ftp | Protocol::Telnet | Protocol::Vnc){std::mem::take(&mut self.password)}else{Default::default()}};
                        match Service::start(config){
                            Ok(service)=>{slots.insert(self.protocol,Slot{service,address:lan_address.unwrap_or(Ipv4Addr::LOCALHOST),port:self.port,ready:false,fingerprints:None,browse:self.browse,uploads:self.uploads,vnc_control:self.vnc_control});self.vnc_control=false;self.error.clear();}
                            Err(e)=>self.error=e.to_string(),
                        }
                    }
                    Err(_) => self.error=tr("Enter a private or link-local IPv4 address assigned to this computer.").into(),
                }
            }
            let mut stop=None;
            for (p,s) in slots.iter(){ui.horizontal_wrapped(|ui|{
                ui.label(format!("{}   {}:{}   {}",p.label(),s.address,s.port,if s.ready{tr("Listening")}else{tr("Starting…")}));
                if *p==Protocol::Http && s.ready && s.browse && ui.button(tr("Copy folder URL")).clicked(){ctx.copy_text(format!("http://127.0.0.1:{}/",s.port));}
                if ui.button(tr("Stop")).clicked(){stop=Some(*p);}
            });
                if let Some(keys)=&s.fingerprints {
                    for (label,value) in [("Server key fingerprint",&keys.host),("Authorized client fingerprint",&keys.authorized_client)] {
                        ui.label(tr(label));
                        ui.horizontal_wrapped(|ui|{
                            ui.monospace(value.as_str());
                            if ui.button(tr("Copy")).clicked(){ctx.copy_text(value.clone());}
                        });
                    }
                }
            }
            if let Some(p)=stop{slots.remove(&p);}
            ui.colored_label(ui.visuals().error_fg_color,&self.error);
            if !slots.is_empty(){ctx.request_repaint_after(Duration::from_millis(200));}
        }));
    }
}
impl Drop for Manager {
    fn drop(&mut self) {
        self.closed.store(true, Ordering::Release);
        self.slots.lock().unwrap().clear();
    }
}

pub fn run() {
    if let Some(language) = std::env::args().nth(2).and_then(|arg| serde_json::from_str::<Language>(&arg).ok()) {
        language::set(language);
    }
    let _ = eframe::run_native(
        "Termian Local Servers",
        Default::default(),
        Box::new(|cc| {
            crate::desktop_style::apply(&cc.egui_ctx);
            let slots: Slots = Default::default();
            let control = slots.clone();
            let ctx = cc.egui_ctx.clone();
            let closed = Arc::new(AtomicBool::new(false));
            let quit = closed.clone();
            std::thread::spawn(move || {
                let _ = std::io::copy(&mut std::io::stdin().lock(), &mut std::io::sink());
                quit.store(true, Ordering::Release);
                control.lock().unwrap().clear();
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                ctx.request_repaint();
            });
            Ok(Box::new(Manager {
                protocol: Protocol::Sftp,
                port: Protocol::Sftp.port(),
                allow_lan: false,
                lan_address: String::new(),
                folder: None,
                host: None,
                host_passphrase: Default::default(),
                client: None,
                uploads: false,
                browse: false,
                password: Default::default(),
                displays: Vec::new(),
                display: None,
                vnc_control: false,
                slots,
                closed,
                error: String::new(),
            }))
        }),
    );
}
