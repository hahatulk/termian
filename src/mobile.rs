use base64::{engine::general_purpose::STANDARD, Engine as _};
use std::{
    collections::{BTreeMap, HashSet, VecDeque},
    path::PathBuf,
};

mod assistant;
mod desktop;
mod files;
mod settings;
mod tabs;
mod updates;
mod vault;
use std::sync::{mpsc, Mutex};

use futures::channel::mpsc::Receiver;
use jni::{
    objects::{JByteArray, JClass, JString},
    sys::jstring,
    JNIEnv,
};
use serde_json::{json, Value};
use zeroize::Zeroizing;

use crate::{
    assistant::archive::Archive,
    cloud::CloudConfig,
    desktop_host::{Desktop, Resolution, VncTransport},
    login::{Answer, HostKeyDecision, LoginEvent, Stage},
    session::{self, Session, SessionEvent, SshTarget},
    store::Store,
    terminal::{self, Modifiers, Terminal},
    vault::{Host, Vault},
    vault_set::{AppSettings, Destination, VaultEntry, VaultSet},
};

static APP: Mutex<Option<App>> = Mutex::new(None);

#[no_mangle]
pub extern "system" fn Java_app_termian_mobile_MainActivity_applyLanguage(
    mut env: JNIEnv, _: JClass, tag: JString,
) {
    use crate::language::{self, Language};
    let Ok(tag) = env.get_string(&tag) else { return };
    language::set(match tag.to_string_lossy().as_ref() {
        "ru" => Language::Russian,
        "de" => Language::German,
        "es" => Language::Spanish,
        "fr" => Language::French,
        "zh-CN" => Language::SimplifiedChinese,
        _ => Language::English,
    });
}

#[no_mangle]
pub extern "system" fn Java_app_termian_mobile_MainActivity_text(
    mut env: JNIEnv, _: JClass, value: JString,
) -> jstring {
    let Ok(value) = env.get_string(&value) else { return std::ptr::null_mut() };
    let source = value.to_string_lossy();
    env.new_string(crate::language::text(&source)).map(JString::into_raw).unwrap_or(std::ptr::null_mut())
}

struct Connection {
    assistant: assistant::Assistant,
    archive: Option<Archive>,
    session: Option<Session>,
    events: Receiver<SessionEvent>,
    screen: Terminal,
    ready: bool,
    backspace: bool,
    startup: Option<String>,
    dirty: bool,
    title: String,
    source: Option<crate::workspace_template::Target>,
    ssh: Option<SshTarget>,
    tcp: Option<(String, u16, bool)>,
    reconnect: Option<(session::Backoff, std::time::Instant)>,
    history: Option<u64>,
    log: Option<crate::session_log::SessionLog>,
    pending_log: Option<mpsc::Receiver<()>>,
    notices: VecDeque<Value>,
    status: String,
}

enum PickerUpdate {
    Entries(Vec<VaultEntry>),
    Downloaded(VaultEntry, Box<Vault>),
}

struct App {
    parked: BTreeMap<uuid::Uuid, App>,
    store: Store,
    vaults: VaultSet,
    remote_entries: Vec<VaultEntry>,
    picker_job: Option<mpsc::Receiver<Result<PickerUpdate, String>>>,
    root: PathBuf,
    vault: Vault,
    undo: crate::address_book::Undo,
    sessions: BTreeMap<u64, Connection>,
    desktops: BTreeMap<u64, desktop::Tab>,
    countries: crate::country::Countries,
    offline_assistant: assistant::Assistant,
    selected: Option<u64>,
    secondary: Option<u64>,
    broadcast: bool,
    next_tab: u64,
    order: Vec<u64>,
    pinned: HashSet<u64>,
    restore: Option<(u64,std::time::Instant)>,
    files: Option<files::Browser>,
    other_files: BTreeMap<String,files::Browser>,
    forwards: BTreeMap<u64, vault::Forward>,
    sync: Option<mpsc::Receiver<Result<(VaultSet, Vault, Result<String, String>), String>>>,
    cloud_check: Option<
        mpsc::Receiver<
            Result<
                (
                    crate::self_cloud::Preview,
                    Option<crate::self_cloud::UploadPreview>,
                ),
                String,
            >,
        >,
    >,
    ticket: Option<(bool, crate::self_cloud::UploadPreview)>,
    log_download: Option<mpsc::Receiver<Result<String, String>>>,
    size: (u16, u16),
}

fn completed<T>(job: &mut Option<mpsc::Receiver<Result<T, String>>>) -> Option<Result<T, String>> {
    let result = match job.as_ref()?.try_recv() {
        Ok(result) => result,
        Err(mpsc::TryRecvError::Disconnected) => Err("Operation interrupted.".into()),
        Err(mpsc::TryRecvError::Empty) => return None,
    };
    *job = None;
    Some(result)
}

fn text<'a>(v: &'a Value, field: &str) -> &'a str {
    v[field].as_str().unwrap_or_default()
}

impl App {
    fn new(root: PathBuf, key: [u8; 32]) -> Result<Self, String> {
        let base = Store::open_android(root.join("vault.bin"), key)?;
        let personal = base.load()?.unwrap_or_default();
        let (vaults, store, vault) = VaultSet::load(base, personal)?;
        let root = store.path().parent().ok_or("Invalid Vault path.")?.to_owned();
        let logs = store.logs_dir();
        crate::session_log::prune(
            &logs,
            std::time::SystemTime::now(),
            crate::session_log::RETENTION,
        );
        Ok(Self::for_vault(vaults, store, vault, root))
    }

    fn for_vault(vaults: VaultSet, store: Store, vault: Vault, root: PathBuf) -> Self {
        Self {
            parked: BTreeMap::new(),
            countries: crate::country::Countries::load(&store, vaults.selected()),
            store,
            vaults,
            remote_entries: Vec::new(),
            picker_job: None,
            root,
            vault,
            undo: Default::default(),
            sessions: BTreeMap::new(),
            desktops: BTreeMap::new(),
            offline_assistant: Default::default(),
            selected: None,
            secondary: None,
            broadcast: false,
            next_tab: 0,
            order: Vec::new(),
            pinned: HashSet::new(),
            restore: None,
            files: None,
            other_files: BTreeMap::new(),
            forwards: BTreeMap::new(),
            sync: None,
            cloud_check: None,
            ticket: None,
            log_download: None,
            size: (40, 24),
        }
    }

    fn list_vaults(&self) -> Value {
        let entries = self.vaults.entries().iter().map(|entry| {
            json!({"id": entry.id.to_string(), "name": entry.name()})
        }).collect::<Vec<_>>();
        json!({"entries": entries, "selected": self.vaults.selected().to_string(), "vaultName": self.vaults.selected_name(), "cloud": self.vault.cloud.as_ref().is_some_and(|c| c.validate().is_ok())})
    }

    fn can_switch_vault(&self) -> Result<(), String> {
        use crate::language::text as tr;
        if self.sync.is_some() || self.cloud_check.is_some() || self.log_download.is_some() {
            return Err(tr("Wait for the current operation to finish before switching Vaults.").into());
        }
        Ok(())
    }

    fn start_picker_job(&mut self, work: impl FnOnce() -> Result<PickerUpdate, String> + Send + 'static) -> Result<Value, String> {
        let (tx, rx) = mpsc::sync_channel(1);
        std::thread::Builder::new().spawn(move || { let _ = tx.send(work()); }).map_err(|e| e.to_string())?;
        self.picker_job = Some(rx);
        Ok(json!({"pending":true}))
    }

    fn cancel_picker(&mut self) {
        self.picker_job = None;
        self.remote_entries.clear();
    }

    fn select_vault(&mut self, id: uuid::Uuid) -> Result<Value, String> {
        if id == self.vaults.selected() {
            return Ok(json!({"unchanged":true}));
        }
        if self.vaults.entries().iter().any(|e| e.id == id) {
            return self.change_vault(Destination::Existing(id));
        }
        self.can_switch_vault()?;
        let entry = self.remote_entries.iter().find(|e| e.id == id).cloned().ok_or("Vault not found.")?;
        let config = self.vault.cloud.as_ref().ok_or(crate::self_cloud::NOT_CONFIGURED)?.scoped(id);
        self.start_picker_job(move || {
            let vault = crate::self_cloud::fetch_new_vault(&config)?;
            Ok(PickerUpdate::Downloaded(entry, Box::new(vault)))
        })
    }

    fn poll_picker(&mut self) -> Result<Value, String> {
        let Some(update) = completed(&mut self.picker_job) else {
            return Ok(json!({"pending":self.picker_job.is_some()}));
        };
        match update? {
            PickerUpdate::Entries(mut entries) => {
                let local: HashSet<_> = self.vaults.entries().iter().map(|entry| entry.id).collect();
                entries.retain(|entry| !local.contains(&entry.id));
                self.remote_entries = entries;
                Ok(json!({"entries":self.remote_entries}))
            }
            PickerUpdate::Downloaded(entry, vault) => self.change_vault(Destination::Downloaded(entry, vault)),
        }
    }

    fn change_vault(&mut self, dest: Destination<'_>) -> Result<Value, String> {
        self.can_switch_vault()?;
        self.finish_restore();
        let old = self.vaults.selected();
        let mut vaults = self.vaults.clone();
        let (store, vault) = vaults.select(&self.vault, dest)?;
        let id = vaults.selected();
        let root = store.path().parent().ok_or("Invalid Vault path.")?.to_owned();
        self.cancel_picker();
        let mut parked = std::mem::take(&mut self.parked);
        let returning = parked.remove(&id);
        let next = if let Some(mut app) = returning {
            app.vault = vault;
            app.vaults = vaults;
            app.ticket = None;
            app.redraw_panes();
            app
        } else {
            Self::for_vault(vaults, store, vault, root)
        };
        let previous = std::mem::replace(self, next);
        if !previous.sessions.is_empty() || !previous.desktops.is_empty() || previous.files.is_some() || !previous.forwards.is_empty() {
            parked.insert(old, previous);
        }
        self.vaults.set_open_elsewhere(parked.keys().copied());
        self.parked = parked;
        let mut state = self.tab_state();
        state["vaultName"] = json!(self.vaults.selected_name());
        state["previous"] = json!(old);
        state["vaultId"] = json!(id);
        state["background"] = json!(!self.parked.is_empty());
        state["forwarding"] = json!(!self.forwards.is_empty());
        Ok(state)
    }

    fn hosts(&self) -> Value {
        self.hosts_sorted(0)
    }

    fn hosts_sorted(&self, sort: u64) -> Value {
        use crate::listing::SortOrder;
        let mut hosts: Vec<_> = self.vault.hosts.iter().collect();
        crate::address_book::sort_hosts(&mut hosts,match sort {
            5 => SortOrder::Cpu, 6 => SortOrder::Ram, 7 => SortOrder::Disk, 8 => SortOrder::Address,
            _ => SortOrder::Manual,
        });
        let connected: HashSet<u64> = self.sessions.values().filter_map(|c| match c.source {
            Some(crate::workspace_template::Target::Host(id)) if c.ready => Some(id),
            _ => None,
        }).chain(self.desktops.values().filter(|d|d.remote.ready()).filter_map(|t|t.remote.host)).collect();
        json!(hosts.iter().map(|h| json!({
            "id": h.id.to_string(), "label": h.label, "address": h.address,
            "flag":h.settings.card.flag(||self.countries.get(&h.address)), "vault":self.vaults.selected(),
            "favorite":h.settings.card.favorite, "connected":connected.contains(&h.id),
            "environment":h.settings.card.environment, "hardware":h.settings.card.hardware(),
            "cpu":h.settings.card.cpu,"ram":h.settings.card.ram,"disk":h.settings.card.disk,
            "icon":h.settings.card.icon,"image":h.settings.card.image,"country":h.settings.card.country,
            "hideFlag":h.settings.card.hide_flag,"tmux":h.settings.card.tmux,
            "vpnRequired":h.settings.vpn.is_some(), "backspace":h.settings.ctrl_h_backspace, "gateway":h.settings.gateway.map(|id|id.to_string()),
            "missing":h.settings.card.gateway_missing,
            "canJump":h.settings.desktop.is_none() && h.settings.gateway.is_none()
                && !h.settings.card.gateway_missing && h.settings.route.jumps.trim().is_empty(),
            "protocol":h.settings.desktop.as_ref().map_or("SSH", Desktop::name),
            "port":h.port.unwrap_or_else(|| h.settings.desktop.as_ref().map_or(22, Desktop::port)), "user": h.username,
            "domain":match &h.settings.desktop { Some(Desktop::Rdp { domain, .. }) => domain.as_str(), _ => "" },
            "resolution":match &h.settings.desktop {
                Some(Desktop::Rdp { resolution: Some(Resolution::Fixed((w,h))), .. }) => format!("{w}x{h}"),
                Some(Desktop::Rdp { resolution: Some(Resolution::Auto), .. }) => "Auto".to_owned(),
                _ => String::new(),
            },
            "transport":match h.settings.desktop { Some(Desktop::Vnc(mode)) => Some(mode), _ => None },
            "group": self.vault.host_location(h), "groupId": h.group.map(|id| id.to_string()),
            "os":h.os, "tags": h.tags, "keyId":h.key.map(|id| id.to_string()), "identityId":h.identity.map(|id| id.to_string()),
            "identity": h.identity.and_then(|id| self.vault.identity(id)).map(|i| i.label.as_str()),
            "theme": h.settings.theme_name().map(|name| crate::terminal_settings::theme(name).name.as_str()),
            "startupCommand": h.settings.startup_text(&self.vault),
        })).collect::<Vec<_>>())
    }

    fn save(&mut self, vault: Vault) -> Result<(), String> {
        self.ticket = None;
        self.store.save(&vault)?;
        self.vault = vault;
        Ok(())
    }

    fn edit_host(&mut self, args: &Value) -> Result<Value, String> {
        let address = text(args, "address").trim();
        if address.is_empty()
            || address.len() > 512
            || address
                .chars()
                .any(|c| c.is_whitespace() || c.is_control() || matches!(c, '/' | '@' | '\\'))
        {
            return Err("Введите адрес без имени пользователя и порта.".into());
        }
        let address = address
            .strip_prefix('[')
            .and_then(|s| s.strip_suffix(']'))
            .unwrap_or(address);
        if address.contains(':') && address.parse::<std::net::Ipv6Addr>().is_err() {
            return Err("Укажите порт в отдельном поле.".into());
        }
        let port = text(args, "port")
            .trim()
            .parse::<u16>()
            .ok()
            .filter(|p| *p > 0)
            .ok_or("Порт должен быть от 1 до 65535.")?;
        let id = text(args, "id");
        let destination = match args["destinationVault"].as_str() {
            Some(value) => Some(value.parse::<uuid::Uuid>().map_err(|_| crate::language::text("Vault not found."))?),
            None => None,
        }.filter(|dest| *dest != self.vaults.selected());
        let mut h = if id.is_empty() {
            Host {
                id: self.vault.next_id(),
                label: String::new(),
                address: String::new(),
                os: None,
                group: None,
                username: None,
                tags: vec![],
                port: None,
                password: None,
                key: None,
                identity: None,
                settings: Default::default(),
            }
        } else {
            self.vault
                .host(id.parse().map_err(|_| "Некорректный хост.")?)
                .cloned()
                .ok_or("Хост не найден.")?
        };
        let label = text(args, "label").trim();
        h.label = if label.is_empty() {
            address.into()
        } else {
            label.into()
        };
        h.address = address.into();
        let protocol = text(args, "protocol");
        if protocol != h.settings.desktop.as_ref().map_or("SSH", Desktop::name) {
            h.password = None;
            h.key = None;
            h.identity = None;
        }
        h.settings.desktop = match protocol {
            "SSH" => None,
            "RDP" => {
                let resolution = match text(args, "resolution").trim() {
                    "" => None,
                    "Auto" => Some(Resolution::Auto),
                    value => {
                        let size = value.split_once('x').and_then(|(w,h)| {
                            Some((w.trim().parse::<u16>().ok()?, h.trim().parse::<u16>().ok()?))
                        }).filter(|&(w,h)| (320..=8192).contains(&w) && (200..=4096).contains(&h)
                            && u32::from(w) * u32::from(h) <= 16_777_216)
                            .ok_or("Invalid display size or monitor count.")?;
                        Some(Resolution::Fixed(size))
                    }
                };
                Some(Desktop::Rdp { domain: text(args,"domain").trim().to_owned(), resolution })
            }
            "VNC" => Some(Desktop::Vnc(match text(args,"transport") {
                "Tls" => VncTransport::Tls,
                "VeNCrypt" => VncTransport::VeNCrypt,
                "Unencrypted" => VncTransport::Unencrypted,
                _ => return Err("Invalid VNC transport.".into()),
            })),
            _ => return Err("Select a protocol.".into()),
        };
        h.port = (port != h.settings.desktop.as_ref().map_or(22, Desktop::port)).then_some(port);
        if args.get("identity").is_some() {
            h.identity = vault::optional_id(args, "identity")?;
        }
        if let Some(identity) = h.identity {
            if self.vault.identity(identity).is_none_or(|i| !i.matches_host(&h)) {
                return Err("Identity not found.".into());
            }
        }
        if args.get("group").is_some() {
            h.group = vault::optional_id(args, "group")?;
        }
        if h.settings.desktop.is_none() && args.get("key").is_some() {
            h.key = vault::optional_id(args, "key")?;
        }
        if let Some(tags) = args["tags"].as_str() {
            h.tags = tags
                .split(',')
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .map(str::to_owned)
                .collect();
        }
        if h.identity.is_none() {
            let user = text(args, "user").trim();
            h.username = (!user.is_empty()).then(|| user.to_owned());
            if args["clearPassword"] == true {
                h.password = None;
            }
            let password = text(args, "password");
            if !password.is_empty() {
                h.password = Some(password.to_owned());
            }
        }
        if args.get("environment").is_some() {
            let card = &mut h.settings.card;
            card.environment = text(args,"environment").trim().to_owned();
            card.cpu = text(args,"cpu").trim().to_owned();
            card.ram = text(args,"ram").trim().to_owned();
            card.disk = text(args,"disk").trim().to_owned();
            let country = text(args,"country").trim();
            if country != card.country {
                card.country = country.to_owned();
                card.manual_country = !country.is_empty();
            }
            card.hide_flag = args["hideFlag"] == true;
            if let Some(icon) = args["icon"].as_str() {
                card.icon = icon.to_owned();
                card.image.clear();
            }
            if let Some(image) = args["image"].as_str().filter(|s|!s.is_empty() && s.len() <= 512*1024) {
                card.image = image.into();
            }
            if h.settings.desktop.is_none() {
                card.tmux = args["tmux"] == true;
                h.settings.ctrl_h_backspace = args["backspace"] == true;
                if text(args,"gateway") != "missing" {
                    let gateway = vault::optional_id(args,"gateway")?;
                    if gateway.is_some_and(|id|self.vault.host(id).is_none_or(|hop|hop.id==h.id ||
                        hop.settings.desktop.is_some() || hop.settings.gateway.is_some() ||
                        hop.settings.card.gateway_missing || !hop.settings.route.jumps.trim().is_empty())) {
                        return Err("Select a directly accessible SSH jump host.".into());
                    }
                    h.settings.gateway = gateway;
                    card.gateway_missing = false;
                }
            }
        }
        if let Some(command) = args["startupCommand"].as_str() {
            h.settings.set_startup_command(command.to_owned());
        }
        let theme_changed = if let Some(theme) = args["theme"].as_str() {
            h.settings.color_scheme = if theme.is_empty() {
                None
            } else {
                Some(json!(settings::theme_name(theme)?))
            };
            true
        } else {
            false
        };
        if let Some(destination) = destination {
            self.ticket = None;
            let live = self.parked.get_mut(&destination).map(|app| &mut app.vault);
            self.vaults.move_host(&mut self.vault, h, destination, live)?;
            return Ok(json!({"hosts":self.hosts(), "moved":true}));
        }

        let id = h.id.to_string();
        let mut vault = self.vault.clone();
        self.undo.change(&mut vault,crate::address_book::Node::Host(h.id),false,|v| v.save_host(h));
        self.save(vault)?;
        if theme_changed {
            self.apply_terminal_settings();
        }
        Ok(json!({"hosts": self.hosts(), "id": id}))
    }

    fn target(&self, id: u64) -> Result<SshTarget, String> {
        let host = self.vault.host(id).filter(|h| h.settings.desktop.is_none()).ok_or("Host not found.")?;
        let mut target = SshTarget::for_host(host, &self.vault);
        target.known_hosts = self.root.join("known_hosts");
        target.identity_files.clear();
        target.options.agent_forwarding = false;
        if let Some(Ok(hop)) = &mut target.options.gateway {
            hop.known_hosts = self.root.join("known_hosts");
            hop.identity_files.clear();
            hop.options.agent_forwarding = false;
        }
        let options = session::SshOptions::from_vault(&self.vault);
        target.options.term = options.term;
        target.options.keepalive = options.keepalive;
        target.options.pqc_kex = options.pqc_kex;
        Ok(target)
    }

    fn connect(&mut self, id: u64, startup: Option<String>) -> Result<Value, String> {
        self.connect_ssh(id,startup,None)
    }

    fn connect_ssh(&mut self, id:u64, startup:Option<String>, resume:Option<String>) -> Result<Value,String> {
        let mut target = self.target(id)?;
        let host = self.vault.host(id).ok_or("Host not found.")?;
        let (cols, rows) = self.size;
        target.options.import_history = self.vault.terminal.shell_history_import;
        target.options.detect_os = self.vault.terminal.detect_os && host.os.is_none();
        if resume.is_some() && target.options.tmux.is_some() {target.options.tmux=resume;}
        self.new_terminal(
            session::ssh(target.clone(), cols, rows),
            Archive::new(&self.store, self.vaults.selected(), Some(id), None),
            host.label.clone(),
            Some(id),
            host.settings.ctrl_h_backspace,
            false,
            host.settings.ssh_startup(&self.vault, startup),
        )?;
        if let Some(c)=self.sessions.get_mut(&self.next_tab) {
            c.ssh = Some(target);
        }
        Ok(self.tab_state())
    }

    fn quick_terminal(&mut self, target: SshTarget, startup: Option<String>) -> Result<Value, String> {
        let title = target.host.clone();
        let archive = Archive::new(&self.store, self.vaults.selected(), None,
            Some((&target.host, target.port, target.username.as_deref())));
        let result = self.new_terminal(
            session::ssh(target.clone(), self.size.0, self.size.1),
            archive,
            title,
            None,
            false,
            false,
            startup,
        )?;
        if let Some(c) = self.sessions.get_mut(&self.next_tab) {
            c.ssh = Some(target);
        }
        Ok(result)
    }

    fn tcp_terminal(&mut self, host:String, port:u16, telnet:bool) -> Result<Value, String> {
        let archive = Archive::new(&self.store,self.vaults.selected(),None,Some((&host,port,None)));
        let name = if telnet { "Telnet" } else { "TCP" };
        self.new_terminal(session::tcp(host.clone(),port,telnet,None),archive,
            format!("{name} · {host}:{port}"),None,false,false,None)?;
        if let Some(c) = self.sessions.get_mut(&self.next_tab) {
            c.tcp = Some((host,port,telnet));
            if let Some(row) = c.history.and_then(|id|self.vault.history_entry_mut(id)) {
                row.subtitle = name.to_owned();
                self.store.save(&self.vault)?;
            }
        }
        Ok(self.tab_state())
    }

    fn tabs(&self) -> Value {
        let mut tabs = self.sessions.iter().map(|(id,c)| (*id,json!({
                "host":match c.source { Some(crate::workspace_template::Target::Host(h)) => Some(h.to_string()), _ => None },
                "tcp":c.tcp.is_some(),"local":c.source == Some(crate::workspace_template::Target::Local),
                "log":c.archive.is_none(),
                "flag":match c.source {
                    Some(crate::workspace_template::Target::Host(id)) => self.vault.host(id).and_then(|h| h.settings.card.flag(||self.countries.get(&h.address))),
                    _ => c.ssh.as_ref().and_then(|target| self.countries.get(&target.host)),
                },
                "id": id.to_string(), "label": c.title, "ready": c.ready, "ssh": c.ready && c.tcp.is_none() && c.session.is_some() && c.source != Some(crate::workspace_template::Target::Local), "status": c.status,
            }))).collect::<BTreeMap<_,_>>();
        tabs.extend(self.desktops.iter().map(|(id,t)| (*id,t.remote.tab(*id))));
        Value::Array(self.order.iter().filter(|id|self.restore.is_none_or(|(closed,_)|closed!=**id))
            .filter_map(|id|tabs.remove(id).map(|mut tab|{
                tab["pinned"]=json!(self.pinned.contains(id));
                tab
            })).collect())
    }

    fn session_count(&self) -> usize {
        self.sessions.len() + self.desktops.len() + self.parked.values().map(|app| app.sessions.len() + app.desktops.len()).sum::<usize>()
    }

    fn new_terminal(
        &mut self,
        mut session: Session,
        archive: Archive,
        title: String,
        host: Option<u64>,
        backspace: bool,
        local: bool,
        startup: Option<String>,
    ) -> Result<Value, String> {
        if self.session_count() >= 12 {
            return Err("Close a terminal tab before opening another.".into());
        }
        let (cols, rows) = self.size;
        let key = crate::session_log::new_key();
        let name = crate::session_log::new_name();
        let log = if self.vault.logs_disabled {
            None
        } else {
            crate::session_log::SessionLog::start(&self.root.join("session-logs-v2"), &name, key)
                .ok()
        };
        let history = self.vault.record_connection(crate::vault::HistoryEntry {
            label: title.clone(),
            host,
            connected_at: chrono::Utc::now().timestamp(),
            connected: local,
            device: "Android".into(),
            subtitle: if local { "local" } else { "ssh" }.into(),
            log: log.as_ref().map(|_| crate::vault::LogRef {
                name,
                key: STANDARD.encode(key),
            }),
            ..Default::default()
        });
        self.store.save(&self.vault)?;
        let events = session.take_events().ok_or("Could not open terminal.")?;
        self.allocate_tab();
        self.selected = Some(self.next_tab);
        self.secondary = None;
        self.broadcast = false;
        let status = crate::language::text(if local { "Connected" } else { "Connecting…" }).to_owned();
        self.sessions.insert(
            self.next_tab,
            Connection {
                assistant: Default::default(),
                archive: Some(archive),
                session: Some(session),
                events,
                screen: Terminal::with_settings(cols.into(), rows.into(), &settings::for_host(&self.vault, host)),
                ready: local,
                backspace,
                startup,
                dirty: true,
                title,
                ssh: None,
                tcp: None,
                reconnect: None,
                source: if local {
                    Some(crate::workspace_template::Target::Local)
                } else {
                    host.map(crate::workspace_template::Target::Host)
                },
                history: Some(history),
                log,
                pending_log: None,
                notices: VecDeque::new(),
                status: status.clone(),
            },
        );
        Ok(json!({"tabs": self.tabs(), "selected":self.next_tab.to_string(), "status":status}))
    }

    fn end_history(&mut self, id: u64) {
        if let Some(row) = self.vault.history_entry_mut(id) {
            row.disconnected_at = Some(chrono::Utc::now().timestamp());
            let _ = self.store.save(&self.vault);
        }
    }

    fn redraw_panes(&mut self) {
        for id in [self.selected, self.secondary].into_iter().flatten() {
            if let Some(pane) = self.sessions.get_mut(&id) {
                pane.dirty = true;
            }
        }
    }

    fn tab_state(&self) -> Value {
        json!({"tabs":self.tabs(),"selected":self.selected.map(|id|id.to_string()),
            "secondary":self.secondary.map(|id|id.to_string()),"broadcast":self.broadcast})
    }

    fn select(&mut self, id: u64) -> Result<Value, String> {
        if self.restore.is_some_and(|(closed, _)| closed == id) {
            return Err("Terminal tab not found.".into());
        }
        if let Some(tab) = self.selected.and_then(|id|self.desktops.get_mut(&id)) {
            tab.remote.release();
        }
        if let Some(tab) = self.desktops.get_mut(&id) {
            self.broadcast = false;
            self.secondary = None;
            self.selected = Some(id);
            tab.remote.dirty = true;
            return Ok(self.tab_state());
        }
        let c = self
            .sessions
            .get_mut(&id)
            .ok_or("Terminal tab not found.")?;
        if self.secondary == Some(id) {
            self.secondary = self.selected;
        } else if self.selected != Some(id) {
            self.secondary = None;
            self.broadcast = false;
        }
        self.selected = Some(id);
        c.dirty = true;
        if let Some(other) = self
            .secondary
            .and_then(|other| self.sessions.get_mut(&other))
        {
            other.dirty = true;
        }
        Ok(self.tab_state())
    }

    fn close_tab(&mut self, id: u64) {
        self.order.retain(|v|*v!=id);
        self.pinned.remove(&id);
        if let Some(history) = self.desktops.remove(&id).and_then(|t|t.remote.history) {
            self.end_history(history);
        }
        if let Some(mut c) = self.sessions.remove(&id) {
            if let Some(log) = c.log.take() {
                log.finish();
            }
            if let Some(history) = c.history.take() {
                self.end_history(history);
            }
        }
        self.deselect(id);
    }

    fn deselect(&mut self,id:u64) {
        if self.secondary == Some(id) {
            self.secondary = None;
            self.broadcast = false;
        }
        if self.selected == Some(id) {
            self.selected = self
                .secondary
                .take()
                .or_else(|| self.order.iter().rev().copied().find(|v|*v!=id && self.restore.is_none_or(|(closed,_)|closed!=*v)));
            self.broadcast = false;
            if let Some(c) = self.selected.and_then(|id| self.sessions.get_mut(&id)) {
                c.dirty = true;
            }
        }
    }

    fn local(&mut self) -> Result<Value, String> {
        let (cols, rows) = self.size;
        let mut command = portable_pty::CommandBuilder::new("/system/bin/sh");
        command.cwd(&self.root);
        command.env("TERM", self.vault.terminal.emulation());
        let session = session::local_command(command, cols, rows)?;
        let archive = Archive::new(&self.store, self.vaults.selected(), None, None);
        self.new_terminal(session, archive, "Local Terminal".into(), None, false, true, None)
    }

    fn poll_sessions(&mut self, visible: bool) -> (Vec<Value>, Option<Value>, Option<Value>) {
        let vault = self.vaults.selected();
        if self.offline_assistant.receiving() {
            self.offline_assistant.poll(Some(&Archive::new(&self.store, vault, None, None)));
        }
        for files in self.files.iter_mut().chain(self.other_files.values_mut()) {
            if files.assistant.receiving() {
                let archive = files.archive(&self.store, vault);
                files.assistant.poll(Some(&archive));
            }
        }
        let mut events = Vec::new();
        let mut frame = None;
        let mut secondary_frame = None;
        let mut ended = Vec::new();
        let mut changed=false;
        for (id, c) in &mut self.sessions {
            let mut notices = Vec::new();
            let active = visible && self.selected == Some(*id);
            let secondary = visible && self.secondary == Some(*id);
            if c.assistant.receiving() {
                c.assistant.poll(c.archive.as_ref());
            }
            let retry = self.vault.terminal.autoreconnect
                && self.restore.is_none_or(|(closed,_)|closed!=*id);
            let next_frame = c.poll(&mut notices, active || secondary, retry);
            if active {
                frame = next_frame;
            } else if secondary {
                secondary_frame = next_frame;
            }
            let host=match c.source {Some(crate::workspace_template::Target::Host(h))=>Some(h),_=>None};
            for command in std::mem::take(&mut c.assistant.completed) {
                self.vault.record_command(&command,host,chrono::Utc::now().timestamp());
                changed=true;
            }
            if active && !c.screen.alt_screen() {
                if let Some(session)=&c.session { c.assistant.advance_macro(session); }
            } else {
                c.assistant.replay.clear();
            }
            for notice in notices {
                match text(&notice, "type") {
                    "closed" => {
                        if let Some(h) = c.history.take() {
                            ended.push(h);
                        }
                        c.status = text(&notice, "value").to_owned();
                        if let Some(log) = c.log.take() {
                            log.finish();
                        }
                    }
                    "os" => {
                        if let Some(h)=self.vault.hosts.iter_mut().find(|h|Some(h.id)==host && h.os.is_none()) {
                            h.os=Some(text(&notice,"value").to_owned());
                            changed=true;
                        }
                    }
                    "history" => {
                        if let Ok(commands)=serde_json::from_value::<Vec<String>>(notice["commands"].clone()) {
                            changed|=self.vault.merge_shell_history(&commands,host);
                        }
                    }
                    "status" => {
                        if c.ready {
                            if let Some(row)=c.history.and_then(|id|self.vault.history_entry_mut(id)) {
                                row.connected=true;
                                changed=true;
                            }
                        }
                        c.status = text(&notice, "value").to_owned();
                    }
                    _ => c.notices.push_back(notice),
                }
            }
            if active {
                events.extend(c.notices.drain(..));
            }
        }
        if changed {let _=self.store.save(&self.vault);}
        for id in ended {
            self.end_history(id);
        }
        (events, frame, secondary_frame)
    }

    fn poll(&mut self, desktop_visible: bool) -> Value {
        let desktop = self.poll_desktops(desktop_visible);
        for app in self.parked.values_mut() {
            app.poll_desktops(false);
            app.poll_sessions(false);
        }
        let (events, frame, secondary_frame) = self.poll_sessions(true);
        let files = self.files.as_mut().map(|files| {
            let cwd = files.tab.and_then(|id| self.sessions.get(&id)).and_then(|c| c.assistant.cwd.as_deref());
            files.poll(cwd)
        });
        let forwards = self.forward_poll();
        let sync = completed(&mut self.sync).map(|response| {
            match response.and_then(|(vaults, mut vault, result)| {
                self.vaults = vaults;
                let message = result?;
                AppSettings::from_vault(&self.vault).apply(&mut vault);
                for old in &self.vault.history {
                    if let Some(row) = vault.history_entry_mut(old.id).filter(|row| row.log == old.log) {
                        row.disconnected_at = old.disconnected_at;
                    }
                }
                self.save(vault).map(|()| message)
            }) {
                Ok(message) => json!({"message":message, "hosts":self.hosts()}),
                Err(message) => json!({"error":crate::language::text(&message)}),
            }
        });
        let preview = completed(&mut self.cloud_check).map(|result| match result {
            Ok((preview,ticket)) => {
                let empty = preview == crate::self_cloud::Preview::Empty;
                self.ticket = ticket.map(|ticket| (empty,ticket));
                use crate::language::text as tr;
                let summary = preview.groups().into_iter().map(|g| format!("{}: {} ({})", tr(g.direction), tr(g.action), g.total)).collect::<Vec<_>>();
                json!({"message":tr(preview.headline()), "changes":summary, "canUpload":self.ticket.is_some(),
                    "canDownload":self.ticket.is_some() && !empty})
            }
            Err(error) => json!({"error":crate::language::text(&error)}),
        });
        let log = completed(&mut self.log_download).map(|result| match result {
            Ok(id) => self
                .vault_call("openLog", &json!({"id":id}))
                .unwrap_or_else(|error| json!({"error":crate::language::text(&error)})),
            Err(error) => json!({"error":crate::language::text(&error)}),
        });
        json!({"offlineChat":self.offline_assistant.receiving(), "desktop":desktop, "events":events, "frame":frame, "secondaryFrame":secondary_frame, "sync":sync, "preview":preview, "log":log, "tabs":self.tabs(), "files":files, "forwards":forwards})
    }

    fn call(&mut self, args: &Value) -> Result<Value, String> {
        let op = text(args, "op");
        let id = || {
            text(args, "id")
                .parse::<u64>()
                .map_err(|_| "Некорректный хост.")
        };
        if (self.sync.is_some() || self.cloud_check.is_some() || self.log_download.is_some())
            && (op.starts_with("save")
                || op.starts_with("delete")
                || matches!(
                    op,
                    "configureCloud" | "setCloudEnabled"
                        | "sync"
                        | "cloudPreview"
                        | "forceUpload"
                        | "forceDownload"
                        | "clearLogs"
                        | "unbookmarkLog"
                        | "connect"
                        | "filesTerminal"
                        | "openWorkspace"
                        | "local"
                        | "duplicateHost" | "undo" | "moveItem" | "favorite" | "importSsh"
                        | "logsEnabled"
                        | "saveTerminal"
                ))
        {
            return Err("Дождитесь завершения синхронизации.".into());
        }
        match op {
            "aiProviders" => Ok(json!({"providers":crate::assistant::PROVIDERS.iter()
                .map(|(name, provider, base)| json!({"name":name, "base":base,
                    "key":provider.requires_key(), "configurable":provider.configurable(), "subscription":provider.subscription(), "loginField":provider.login_field()}))
                .collect::<Vec<_>>()})),
            "terminalSelection" => {
                use alacritty_terminal::index::Side;
                let id = id()?;
                if ![self.selected, self.secondary].contains(&Some(id)) {
                    return Err("Select a terminal.".into());
                }
                let c = self.sessions.get_mut(&id).ok_or("Disconnected")?;
                let row = args["row"].as_u64().unwrap_or_default() as usize;
                let col = args["column"].as_u64().unwrap_or_default() as usize;
                let side = if args["right"] == true { Side::Right } else { Side::Left };
                let mut selected = None;
                match text(args, "action") {
                    "start" => c.screen.start_selection(row, col, side, args["word"] == true),
                    "extend" => { c.screen.extend_selection(row, col, side); }
                    "all" => c.screen.select_all(),
                    "copy" => selected = c.screen.take_selection_text(),
                    "clear" => c.screen.clear_selection(),
                    _ => return Err("Invalid selection".into()),
                }
                c.dirty = true;
                Ok(json!({"text":selected}))
            }
            "assistant" if text(args, "id").starts_with("sftp:") => {
                let id = text(args,"id").trim_start_matches("sftp:");
                let files = self.files.as_mut().filter(|f| f.id == id && f.ready).ok_or("Disconnected")?;
                let vault = self.vaults.selected();
                let archive = files.archive(&self.store, vault);
                files.assistant.action(args,&self.store,vault,None,Some(&files.remote),true,Some(&archive))
            }
            "assistant" if text(args, "id").is_empty() => {
                let vault = self.vaults.selected();
                let archive = Archive::new(&self.store, vault, None, None);
                self.offline_assistant.action(args, &self.store, vault, None, None, true, Some(&archive))
            }
            "assistant" | "terminalFind" => {
                let target = id()?;
                if self.selected != Some(target) {
                    return Err("Select a terminal.".into());
                }
                if op == "assistant" {
                    if let Some(tab) = self.desktops.get_mut(&target).filter(|t|t.remote.ready()) {
                        return tab.assistant.action(args,&self.store,self.vaults.selected(),None,None,true,Some(&tab.archive));
                    }
                }
                let c = self.sessions.get_mut(&target).ok_or("Disconnected")?;
                if op == "terminalFind" {
                    let found = c.screen.find(text(args, "query"), args["previous"] == true, args["incremental"] == true);
                    if text(args, "query").is_empty() {
                        c.screen.clear_selection();
                    }
                    c.dirty = true;
                    Ok(json!({"found":found}))
                } else {
                    let session = c.session.as_ref().filter(|_| c.ready).ok_or("Disconnected")?;
                    if c.tcp.is_some() {
                        return c.assistant.action(args,&self.store,self.vaults.selected(),None,None,true,c.archive.as_ref());
                    }
                    let local = c.source == Some(crate::workspace_template::Target::Local);
                    c.assistant.action(args, &self.store, self.vaults.selected(), Some((session, &c.screen)), None, local, c.archive.as_ref())
                }
            }
            "settingsMenu" => Ok(settings::menus()),
            "settingsState" => Ok(json!({
                "vaultName":self.vaults.selected_name(),
                "logsEnabled":!self.vault.logs_disabled,
            })),
            "terminalSettings" => Ok(self.terminal_settings()),
            "terminalThemes" => Ok(settings::themes()),
            "saveTerminal" => self.save_terminal_setting(args),
            "vaultList" => Ok(self.list_vaults()),
            "vaultDiscover" => {
                self.cancel_picker();
                let config = self.vault.cloud.clone().ok_or(crate::self_cloud::NOT_CONFIGURED)?;
                self.start_picker_job(move || VaultSet::cloud_entries(&config).map(PickerUpdate::Entries))
            }
            "vaultPickerPoll" => self.poll_picker(),
            "vaultPickerClose" => { self.cancel_picker(); Ok(json!({})) }
            "vaultSelect" => self.select_vault(text(args, "id").parse().map_err(|_| "Vault not found.")?),
            "vaultCreate" => self.change_vault(Destination::New(text(args, "name"))),
            "hosts" => Ok(json!({"hosts": self.hosts()})),
            "hostPing" => {
                let Some(host) = self.vault.host(id()?).filter(|h| h.address == text(args, "address")
                    && text(args, "vault") == self.vaults.selected().to_string()) else { return Ok(json!({})); };
                if let Ok(ip) = text(args, "ip").parse() {
                    self.countries.resolved(&host.address, ip);
                    self.countries.save(&self.vault.hosts);
                }
                Ok(json!({"current":true}))
            }
            "saveHost" => self.edit_host(args),
            "deleteHost" => {
                let mut vault = self.vault.clone();
                let id=id()?;
                vault.host(id).ok_or("Хост не найден.")?;
                self.undo.remove(&mut vault,|v| { v.remove_host(id); });
                self.save(vault)?;
                Ok(json!({"hosts":self.hosts()}))
            }
            "connect" => {
                let id = id()?;
                if self.vault.host(id).is_some_and(|h|h.settings.desktop.is_some()) {
                    self.open_desktop(Some(id), args)
                } else {
                    self.connect(id, None)
                }
            }
            "importRdp" => desktop::import_rdp(args),
            "exportRdp" => desktop::export_rdp(args),
            "desktop" => {
                let target = id()?;
                let tab = self.desktops.get_mut(&target).filter(|_| self.selected == Some(target)).ok_or("Disconnected")?;
                tab.remote.action(args).map_err(|e|e.to_string())
            }
            "quickConnect" => {
                if self.sync.is_some() {
                    return Err("Wait for sync to finish.".into());
                }
                let protocol = text(args, "protocol");
                if matches!(protocol, "RDP" | "VNC") {
                    return self.open_desktop(None,args);
                }
                if matches!(protocol, "TCP" | "Telnet") {
                    let host = text(args, "address").trim().trim_matches(['[',']']).to_owned();
                    let port = text(args, "port").parse::<u16>().ok().filter(|n|*n>0).ok_or("Enter a host and port.")?;
                    if host.is_empty() || host.chars().any(|c| c.is_whitespace() || c.is_control()) {
                        return Err("Enter a host and port.".into());
                    }
                    return self.tcp_terminal(host,port,protocol=="Telnet");
                }
                let mut target = session::parse_destination(text(args, "value"))
                    .ok_or("Enter user@host:port.")?;
                target.known_hosts = self.root.join("known_hosts");
                target.identity_files.clear();
                let options = session::SshOptions::from_vault(&self.vault);
                target.options.term = options.term;
                target.options.keepalive = options.keepalive;
                target.options.pqc_kex = options.pqc_kex;
                target.options.import_history = options.import_history;
                self.quick_terminal(target, None)
            }
            "local" => self.local(),
            "selectTab" => self.select(id()?),
            "disconnect" => Ok(self.hide_tab(id()?)),
            "tabAction" => self.tab_action(id()?,args),
            "panel" => self.panel(id()?,args),
            "split" => {
                let other = vault::optional_id(args, "id")?;
                if self.selected.is_none_or(|id| !self.sessions.contains_key(&id)) || other
                    .is_some_and(|id| !self.sessions.contains_key(&id) || self.selected == Some(id)
                        || self.restore.is_some_and(|(closed, _)| closed == id))
                {
                    return Err("Select a different terminal.".into());
                }
                self.secondary = other;
                self.broadcast = false;
                self.redraw_panes();
                Ok(self.tab_state())
            }
            "broadcast" => {
                self.broadcast = self.secondary.is_some() && args["enabled"] == true;
                self.redraw_panes();
                Ok(self.tab_state())
            }
            "filesOpen" => {
                use crate::workspace_template::Target;
                let id = id()?;
                if self.other_files.len()>=11 {
                    return Err("Close an SFTP tab before opening another.".into());
                }
                let (remote, host, tab, target) = if args["terminal"] == true {
                    let c = self.sessions.get(&id).filter(|c| c.ready && c.tcp.is_none() && c.source != Some(Target::Local))
                        .ok_or("Select a connected SSH terminal.")?;
                    let host = match c.source { Some(Target::Host(id)) => Some(id), _ => None };
                    let target = c.ssh.as_ref().map(|t|(t.host.clone(),t.port)).ok_or("Disconnected")?;
                    (c.session.as_ref().ok_or("Disconnected")?.files(), host, Some(id), target)
                } else {
                    let target = self.target(id)?;
                    let endpoint=(target.host.clone(),target.port);
                    (crate::remote_fs::RemoteFs::connect(target), Some(id), None, endpoint)
                };
                let endpoint=crate::sftp_queue::Endpoint {host:target.0,port:target.1,username:String::new()};
                let browser=files::Browser::new(remote,self.root.clone(),args["showHidden"]==true,host,tab,endpoint)?;
                let result = json!({"tab":browser.id});
                if let Some(old)=self.files.replace(browser) { self.other_files.insert(old.id.clone(),old); }
                Ok(result)
            }
            "filesSelect" => {
                let browser = self.other_files.remove(text(args,"tab")).ok_or("Disconnected")?;
                if let Some(old)=self.files.replace(browser) { self.other_files.insert(old.id.clone(),old); }
                Ok(json!({}))
            }
            "filesDirect" => {
                let destination=self.other_files.get(text(args,"tab")).ok_or("Disconnected")?;
                self.files.as_mut().ok_or("Disconnected")?.direct(destination,args)
            }
            "filesTerminal" => {
                let browser = self.files.as_ref().ok_or("Disconnected")?;
                let path = browser.folder(args)?;
                if path.chars().any(char::is_control) { return Err("Invalid path.".into()); }
                let startup = Some(format!("cd '{}'", path.replace('\'', "'\\''")));
                if let Some(host) = browser.host {
                    self.connect(host, startup)
                } else {
                    let target = browser.tab.and_then(|id| self.sessions.get(&id))
                        .and_then(|c| c.ssh.clone()).ok_or("Disconnected")?;
                    self.quick_terminal(target, startup)
                }
            }
            "filesCwd" => {
                let browser = self.files.as_mut().ok_or("Disconnected")?;
                let path = browser.tab.and_then(|id| self.sessions.get(&id))
                    .and_then(|c| c.assistant.cwd.as_ref()).ok_or_else(|| crate::language::text("Enable shell integration").to_owned())?;
                browser.call("filesPath", &json!({"path":path}))
            }
            "filesFollow" => {
                let browser = self.files.as_mut().ok_or("Disconnected")?;
                let enabled = args["enabled"] == true;
                if enabled {
                    let c = browser.tab.and_then(|id| self.sessions.get_mut(&id))
                        .filter(|c| c.ready && !c.screen.alt_screen()).ok_or("Select a connected SSH terminal.")?;
                    c.assistant.follow_shell(c.session.as_ref().ok_or("Disconnected")?, c.screen.bracketed_paste());
                }
                browser.follow(enabled);
                Ok(json!({}))
            }
            "filesClose" => {
                self.files = self.other_files.pop_first().map(|(_, browser)|browser);
                Ok(json!({"tab":self.files.as_ref().map(|b|&b.id)}))
            }
            _ if op.starts_with("files") => self
                .files
                .as_mut()
                .ok_or("SFTP is not connected.")?
                .call(op, args),
            "poll" => Ok(self.poll(args["desktop"] == true)),
            "setCloudEnabled" => {
                let enabled = args["enabled"].as_bool().ok_or("Invalid setting")?;
                self.vaults.set_cloud_enabled(&mut self.vault, enabled)?;
                self.cancel_picker();
                self.ticket = None;
                Ok(json!({}))
            }
            "cloud" => Ok(json!({"disabled":self.vault.cloud.as_ref().is_some_and(|c| c.disabled),
                "configured":self.vault.cloud.as_ref().is_some_and(|c| c.validate().is_ok()),
                "url":self.vault.cloud.as_ref().map(|c| &c.url),
                "basicUser":self.vault.cloud.as_ref().map(|c| &c.basic_user)})),
            "configureCloud" => {
                let url = text(args, "url").trim();
                let current = self.vault.cloud.as_ref().filter(|c| crate::cloud::same_snapshot_endpoint(&c.url, url));
                let secret = |field, previous: Option<&str>| {
                    let value = text(args, field);
                    if value.is_empty() {
                        previous.unwrap_or_default().to_owned()
                    } else {
                        value.to_owned()
                    }
                };
                let basic_user = text(args, "basicUser").trim().to_owned();
                let config = CloudConfig {
                    url: current.map_or_else(|| url.to_owned(), |c| c.url.clone()),
                    token: secret("token", current.map(|c| c.token.as_str())),
                    passphrase: if args["emptyPassphrase"] == true {
                        String::new()
                    } else {
                        secret("passphrase", current.map(|c| c.passphrase.as_str()))
                    },
                    basic_password: if basic_user.is_empty() {
                        String::new()
                    } else {
                        secret(
                            "basicPassword",
                            current
                                .filter(|c| c.basic_user == basic_user)
                                .map(|c| c.basic_password.as_str()),
                        )
                    },
                    basic_user,
                    auto_sync: false,
                    disabled: false,
                    workspace: uuid::Uuid::nil(),
                };
                self.vaults.set_cloud(&mut self.vault, config)?;
                self.cancel_picker();
                self.ticket = None;
                Ok(json!({}))
            }
            "cloudPreview" => {
                self.ticket = None;
                let vault = self.vault.clone();
                let (tx, rx) = mpsc::sync_channel(1);
                std::thread::Builder::new()
                    .spawn(move || {
                        let _ = tx.send(crate::self_cloud::checked_preview(&vault));
                    })
                    .map_err(|e| e.to_string())?;
                self.cloud_check = Some(rx);
                Ok(json!({}))
            }
            "sync" | "forceUpload" | "forceDownload" => {
                let operation = op.to_owned();
                let ticket = if op == "sync" {
                    None
                } else {
                    let (empty, ticket) =
                        self.ticket.take().ok_or(crate::language::text("Check the cloud preview again."))?;
                    if empty && op == "forceDownload" {
                        return Err("The cloud snapshot is empty.".into());
                    }
                    Some(ticket)
                };
                let mut vault = self.vault.clone();
                let mut vaults = self.vaults.clone();
                let backups = self.store.cloud_backups();
                let (tx, rx) = mpsc::sync_channel(1);
                let logs = self.root.join("session-logs-v2");
                let active = self.sessions.values().filter_map(|c| c.history).collect();
                std::thread::Builder::new()
                    .spawn(move || {
                        let result = match (operation.as_str(), ticket) {
                            ("forceUpload", Some(ticket)) => vaults.sync_catalog().and_then(|()| {
                                let notice = crate::self_cloud::prepare_logs(&mut vault, &logs, &active);
                                crate::self_cloud::upload_checked(&mut vault, ticket)
                                    .map(|message| match notice { Some(notice) => format!("{message}. {notice}"), None => message })
                            }),
                            ("forceDownload", Some(ticket)) => {
                                crate::self_cloud::download_checked(&mut vault, &backups, ticket)
                            }
                            ("sync", _) => vaults.sync_all(&mut vault, &active),
                            _ => Err(crate::language::text("Check the cloud preview again.").into()),
                        };
                        let _ = tx.send(Ok((vaults, vault, result)));
                    })
                    .map_err(|e| e.to_string())?;
                self.sync = Some(rx);
                Ok(json!({}))
            }
            "size" => {
                let dimension =
                    |field, min, max| args[field].as_u64().unwrap_or(min).clamp(min, max) as u16;
                let size = (dimension("columns", 2, 256), dimension("rows", 2, 160));
                let target = vault::optional_id(args, "id")?.or(self.selected);
                if target == self.selected {
                    self.size = size;
                }
                if let Some(c) = target.and_then(|id| self.sessions.get_mut(&id)) {
                    if c.screen.size() != (size.0.into(), size.1.into()) {
                        c.screen.resize(size.0.into(), size.1.into());
                        if let Some(s) = &c.session {
                            s.resize(size.0, size.1);
                        }
                        c.dirty = true;
                    }
                }
                Ok(json!({}))
            }
            "mouse" => {
                let target = vault::optional_id(args, "id")?;
                let handled = target.and_then(|id| self.sessions.get_mut(&id)).is_some_and(|c| c.mouse(args));
                Ok(json!({"handled":handled}))
            }
            "text" | "paste" | "key" | "trust" | "answer" | "scroll" => {
                let target = vault::optional_id(args, "id")?.or(self.selected);
                if let Some(c) = target.and_then(|id| self.sessions.get_mut(&id)) {
                    c.input(op, args);
                }
                if self.broadcast && matches!(op, "text" | "paste" | "key") {
                    let other = if target == self.secondary { self.selected } else { self.secondary };
                    if let Some(c) = other.filter(|id| Some(*id) != target).and_then(|id| self.sessions.get_mut(&id)) {
                        c.input(op, args);
                    }
                }
                if matches!(op,"text"|"key"|"paste") {
                    return Ok(json!({"suggestions":self.suggestions()}));
                }
                Ok(json!({}))
            }
            _ => self.vault_call(op, args),
        }
    }
}

impl Connection {
    fn input(&mut self, op: &str, args: &Value) {
        let Some(s) = &self.session else {
            if op == "scroll" {
                self.scroll(args);
            }
            return;
        };
        if matches!(op, "text" | "paste" | "key") {
            self.assistant.user_input();
            match op {
                "text" | "paste" => self.assistant.line.insert(text(args,"value")),
                "key" => self.assistant.line.key(text(args,"value"),args["typed"].as_str(),args["ctrl"]==true),
                _ => {}
            }
        }
        match op {
            "trust" | "answer" => s.answer(login_answer(args)),
            "scroll" => self.scroll(args),
            "text" if self.ready => s.write(text(args, "value").as_bytes()),
            "paste" if self.ready => s.write(&terminal::paste_bytes(
                text(args, "value"),
                self.screen.bracketed_paste(),
            )),
            "key" if self.ready => {
                let key = text(args, "value");
                let mods = Modifiers {
                    control: args["ctrl"] == true,
                    alt: args["alt"] == true,
                    shift: args["shift"] == true,
                };
                if let Some(bytes) = self.screen.key_input(key, args["typed"].as_str(), mods, self.backspace) {
                    if bytes.is_ascii() {
                        s.write_raw(bytes);
                    } else {
                        s.write(&bytes);
                    }
                }
            }
            _ => {}
        }
    }

    fn mouse(&mut self, args: &Value) -> bool {
        use terminal::mouse::{Button, Event};

        let Some(session) = self.session.as_ref().filter(|_| self.ready) else { return false };
        let cell = |field: &str| args[field].as_u64().and_then(|n| usize::try_from(n).ok());
        let (Some(row), Some(column)) = (cell("row"), cell("column")) else { return false };
        let button = match args["button"].as_i64() {
            Some(0) => Some(Button::Left),
            Some(1) => Some(Button::Middle),
            Some(2) => Some(Button::Right),
            _ => None,
        };
        let kind = text(args, "kind");
        let delta = |field: &str| args[field].as_i64().unwrap_or(0).clamp(-64, 64) as i32;
        let event = match kind {
            "press" | "tap" => button.map(Event::Press),
            "release" => button.map(Event::Release),
            "move" => Some(Event::Move(button)),
            "scroll" => Some(Event::Scroll { columns: delta("dx"), rows: delta("dy") }),
            _ => None,
        };
        let Some(event) = event else { return false };
        let mods = Modifiers {
            control: args["ctrl"] == true,
            alt: args["alt"] == true,
            shift: args["shift"] == true,
        };
        let Some(mut bytes) = self.screen.mouse_input(event, (row, column), mods) else { return false };
        if kind == "tap" {
            if let Event::Press(button) = event {
                if let Some(release) = self.screen.mouse_input(Event::Release(button), (row, column), mods) {
                    bytes.extend_from_slice(&release);
                }
            }
        }
        self.assistant.user_input();
        session.write_raw(bytes);
        true
    }

    fn scroll(&mut self, args: &Value) {
        self.screen
            .scroll(args["lines"].as_i64().unwrap_or(0).clamp(-160, 160) as i32);
        self.dirty = true;
    }

    fn poll(&mut self, notices: &mut Vec<Value>, visible: bool, retry: bool) -> Option<Value> {
        if let (Some((_, due)), None, Some(target)) = (&self.reconnect, &self.session, &self.ssh) {
            if !retry {
                self.reconnect = None;
                notices.push(json!({"type":"closed","value":crate::language::text(session::CONNECTION_LOST)}));
            } else if std::time::Instant::now() >= *due {
                let (cols, rows) = self.screen.size();
                let mut session = session::ssh(target.clone(), cols as u16, rows as u16);
                self.events = session.take_events()?;
                self.session = Some(session);
            }
        }
        if self
            .pending_log
            .as_ref()
            .is_some_and(|rx| matches!(rx.try_recv(), Err(mpsc::TryRecvError::Empty)))
        {
            return None;
        }
        self.pending_log = None;
        for _ in 0..4 {
            let event = match self.events.try_recv() {
                Ok(event) => event,
                Err(e) if e.is_closed() && self.session.is_some() => SessionEvent::Closed(None),
                Err(_) => break,
            };
            match event {
                SessionEvent::Output(bytes) => {
                    let bytes = self.assistant.scan(bytes);
                    self.screen.feed(&bytes);
                    let replies = self.screen.take_replies();
                    if let Some(s) = self.session.as_ref().filter(|_| !replies.is_empty()) {
                        s.write(&replies);
                    }
                    self.dirty = true;
                    if let Some(write) = self.log.as_ref().and_then(|log| log.queue(bytes)) {
                        let (tx, rx) = mpsc::channel();
                        std::thread::spawn(move || {
                            write();
                            let _ = tx.send(());
                        });
                        self.pending_log = Some(rx);
                        break;
                    }
                }
                SessionEvent::Login(LoginEvent::Stage(stage)) => {
                    self.ready = stage == Stage::Ready;
                    if !self.ready {
                        self.assistant = Default::default();
                    }
                    if self.ready {
                        self.reconnect = None;
                        if let (Some(session), Some(script)) = (&self.session, self.startup.take()) {
                            session.run_command(&script);
                        }
                    }
                    notices.push(json!({"type":"status","ready":self.ready,"value":crate::language::text(match stage {
                        Stage::Connecting => "Connecting…", Stage::Verifying => "Verifying host key…",
                        Stage::Authenticating => "Authenticating…", Stage::Ready => "Connected",
                    })}));
                }
                SessionEvent::Login(event) => {
                    if matches!(&event, LoginEvent::Prompt{..} | LoginEvent::HostKey(_) | LoginEvent::HostKeyChanged(_)) {
                        self.reconnect = None;
                    }
                    if let Some(v) = login_notice(event) {
                        notices.push(v);
                    }
                }
                SessionEvent::Closed(reason) => {
                    let lost = self.ready && reason.as_deref().is_some_and(|s|s.starts_with(session::CONNECTION_LOST));
                    self.ready = false;
                    self.startup = None;
                    self.session = None;
                    self.assistant = Default::default();
                    if retry && self.ssh.is_some() && (lost || self.reconnect.is_some()) {
                        let now = std::time::Instant::now();
                        let (backoff, due) = self.reconnect.get_or_insert_with(||(session::Backoff::default(),now));
                        *due = now + backoff.next_delay();
                        notices.push(json!({"type":"status","ready":false,"value":crate::language::text("Reconnecting…")}));
                    } else {
                        self.reconnect = None;
                        notices.push(json!({"type":"closed","value":crate::language::text(reason.as_deref().unwrap_or("Session closed"))}));
                    }
                    break;
                }
                SessionEvent::Os(value)=>notices.push(json!({"type":"os","value":value})),
                SessionEvent::History(commands)=>notices.push(json!({"type":"history","commands":commands})),
            }
        }
        let bell = self.screen.take_bell();
        if !visible || !std::mem::take(&mut self.dirty) {
            return None;
        }
        let frame = self.screen.snapshot();
        let lines: Vec<_> = frame
            .lines
            .into_iter()
            .map(|line| {
                line.into_iter()
                    .map(|r| json!([r.text, r.columns, r.fg, r.bg, r.bold]))
                    .collect::<Vec<_>>()
            })
            .collect();
        Some(
            json!({"lines":lines, "cursor":frame.cursor, "bg":self.screen.look().background,
            "bar":crate::theme::Chrome::from_terminal(self.screen.look().background).bar,
            "cursorColor":self.screen.look().cursor, "bell":bell, "mouseTracking":self.ready && self.screen.mouse_tracking()}),
        )
    }
}

fn login_answer(args: &Value) -> Answer {
    match text(args, "mode") {
        "trust" => Answer::HostKey(match text(args, "value") {
            "save" => HostKeyDecision::Save,
            "once" => HostKeyDecision::Once,
            _ => HostKeyDecision::Reject,
        }),
        _ => Answer::Text(args["value"].as_str().map(str::to_owned)),
    }
}

fn login_notice(event: LoginEvent) -> Option<Value> {
    let (kind, info) = match event {
        LoginEvent::HostKey(info) => ("trust", info),
        LoginEvent::HostKeyChanged(info) => ("changed", info),
        LoginEvent::Prompt { text, echo } => {
            let prompt = if text == "Username" { crate::language::text("Username") } else { &text };
            return Some(json!({"type":"prompt","value":prompt,"echo":echo}))
        }
        _ => return None,
    };
    Some(
        json!({"type":kind,"host":info.host,"port":info.port,"algorithm":info.algorithm,"fingerprint":info.fingerprint}),
    )
}

#[no_mangle]
pub extern "system" fn Java_app_termian_mobile_MainActivity_nativeCall(
    mut env: JNIEnv,
    _: JClass,
    request: JString,
    key: JByteArray,
) -> jstring {
    let reply = (|| -> Result<Value, String> {
        let request = Zeroizing::new(String::from(
            env.get_string(&request).map_err(|e| e.to_string())?,
        ));
        let args: Value = serde_json::from_str(&request).map_err(|_| "Некорректная команда.")?;
        let mut app = APP.lock().map_err(|_| "Перезапустите приложение.")?;
        match text(&args, "op") {
            "open" => {
                let raw = Zeroizing::new(env.convert_byte_array(&key).map_err(|e| e.to_string())?);
                let bytes: [u8; 32] = raw
                    .as_slice()
                    .try_into()
                    .map_err(|_| "Некорректный ключ Vault.")?;
                let opened = App::new(PathBuf::from(text(&args, "root")), bytes)?;
                let reply = json!({"hosts": opened.hosts(), "vaultName": opened.vaults.selected_name()});
                *app = Some(opened);
                Ok(reply)
            }
            "close" => {
                if let Some(open) = app.as_mut() {
                    for app in std::mem::take(&mut open.parked).values_mut().chain(std::iter::once(open)) {
                        for id in app.sessions.keys().chain(app.desktops.keys()).copied().collect::<Vec<_>>() {
                            app.close_tab(id);
                        }
                    }
                }
                *app = None;
                Ok(json!({}))
            }
            _ => app
                .as_mut()
                .ok_or_else(|| "Vault не открыт.".to_owned())?
                .call(&args),
        }
    })()
    .unwrap_or_else(|error| json!({"error":crate::language::text(&error)}));
    env.new_string(reply.to_string())
        .map(JString::into_raw)
        .unwrap_or(std::ptr::null_mut())
}
