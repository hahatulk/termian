use base64::{engine::general_purpose::STANDARD, Engine as _};
use std::{
    collections::{BTreeMap, HashSet, VecDeque},
    path::PathBuf,
};

mod assistant;
mod files;
mod settings;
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
    quick: Option<SshTarget>,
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
    sessions: BTreeMap<u64, Connection>,
    countries: crate::country::Countries,
    offline_assistant: assistant::Assistant,
    selected: Option<u64>,
    secondary: Option<u64>,
    broadcast: bool,
    next_tab: u64,
    files: Option<files::Browser>,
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
            sessions: BTreeMap::new(),
            offline_assistant: Default::default(),
            selected: None,
            secondary: None,
            broadcast: false,
            next_tab: 0,
            files: None,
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
        if !previous.sessions.is_empty() || previous.files.is_some() || !previous.forwards.is_empty() {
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
        let mut hosts: Vec<_> = self.vault.hosts.iter().collect();
        hosts.sort_by_cached_key(|h| h.label.to_lowercase());
        json!(hosts.iter().map(|h| json!({
            "id": h.id.to_string(), "label": h.label, "address": h.address,
            "flag":self.countries.get(&h.address), "vault":self.vaults.selected(),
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
        vault.save_host(h);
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
        target.options.term = self.vault.terminal.emulation().to_owned();
        Ok(target)
    }

    fn connect(&mut self, id: u64, startup: Option<String>) -> Result<Value, String> {
        let target = self.target(id)?;
        let host = self.vault.host(id).ok_or("Host not found.")?;
        let (cols, rows) = self.size;
        self.new_terminal(
            session::ssh(target, cols, rows),
            Archive::new(&self.store, self.vaults.selected(), Some(id), None),
            host.label.clone(),
            Some(id),
            host.settings.ctrl_h_backspace,
            false,
            host.settings.ssh_startup(&self.vault, startup),
        )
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
            c.quick = Some(target);
        }
        Ok(result)
    }

    fn tabs(&self) -> Value {
        json!(self
            .sessions
            .iter()
            .map(|(id, c)| json!({
                "flag":match c.source {
                    Some(crate::workspace_template::Target::Host(id)) => self.vault.host(id).and_then(|h| self.countries.get(&h.address)),
                    _ => c.quick.as_ref().and_then(|target| self.countries.get(&target.host)),
                },
                "id": id.to_string(), "label": c.title, "ready": c.ready, "ssh": c.ready && c.session.is_some() && c.source != Some(crate::workspace_template::Target::Local), "status": c.status,
            }))
            .collect::<Vec<_>>())
    }

    fn session_count(&self) -> usize {
        self.sessions.len() + self.parked.values().map(|app| app.sessions.len()).sum::<usize>()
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
        self.next_tab += 1;
        self.selected = Some(self.next_tab);
        self.secondary = None;
        self.broadcast = false;
        let status = (if local { "Connected" } else { "Connecting…" }).to_owned();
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
                quick: None,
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
        if let Some(mut c) = self.sessions.remove(&id) {
            if let Some(log) = c.log.take() {
                log.finish();
            }
            if let Some(history) = c.history.take() {
                self.end_history(history);
            }
        }
        if self.secondary == Some(id) {
            self.secondary = None;
            self.broadcast = false;
        }
        if self.selected == Some(id) {
            self.selected = self
                .secondary
                .take()
                .or_else(|| self.sessions.keys().next_back().copied());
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
        let mut events = Vec::new();
        let mut frame = None;
        let mut secondary_frame = None;
        let mut ended = Vec::new();
        for (id, c) in &mut self.sessions {
            let mut notices = Vec::new();
            let active = visible && self.selected == Some(*id);
            let secondary = visible && self.secondary == Some(*id);
            let next_frame = c.poll(&mut notices, active || secondary);
            if active {
                frame = next_frame;
            } else if secondary {
                secondary_frame = next_frame;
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
                    "status" => {
                        c.status = text(&notice, "value").to_owned();
                    }
                    _ => c.notices.push_back(notice),
                }
            }
            if active {
                events.extend(c.notices.drain(..));
            }
        }
        for id in ended {
            self.end_history(id);
        }
        (events, frame, secondary_frame)
    }

    fn poll(&mut self) -> Value {
        for app in self.parked.values_mut() {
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
                .unwrap_or_else(|error| json!({"error":error})),
            Err(error) => json!({"error":error}),
        });
        json!({"events":events, "frame":frame, "secondaryFrame":secondary_frame, "sync":sync, "preview":preview, "log":log, "tabs":self.tabs(), "files":files, "forwards":forwards})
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
                        | "duplicateHost"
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
            "assistant" if text(args, "id").is_empty() => {
                let vault = self.vaults.selected();
                let archive = Archive::new(&self.store, vault, None, None);
                self.offline_assistant.action(args, &self.store, vault, None, true, Some(&archive))
            }
            "assistant" | "terminalFind" => {
                let target = id()?;
                if self.selected != Some(target) {
                    return Err("Select a terminal.".into());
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
                    let local = c.source == Some(crate::workspace_template::Target::Local);
                    c.assistant.action(args, &self.store, self.vaults.selected(), Some((session, &c.screen)), local, c.archive.as_ref())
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
                vault.remove_host(id()?).ok_or("Хост не найден.")?;
                self.save(vault)?;
                Ok(json!({"hosts":self.hosts()}))
            }
            "connect" => self.connect(id()?, None),
            "quickConnect" => {
                if self.sync.is_some() {
                    return Err("Wait for synchronization.".into());
                }
                let mut target = session::parse_destination(text(args, "value"))
                    .ok_or("Enter user@host:port.")?;
                target.known_hosts = self.root.join("known_hosts");
                target.identity_files.clear();
                let options = session::SshOptions::from_vault(&self.vault);
                target.options.term = options.term;
                target.options.keepalive = options.keepalive;
                target.options.pqc_kex = options.pqc_kex;
                self.quick_terminal(target, None)
            }
            "local" => self.local(),
            "selectTab" => self.select(id()?),
            "disconnect" => {
                self.close_tab(id()?);
                self.redraw_panes();
                Ok(self.tab_state())
            }
            "split" => {
                let other = vault::optional_id(args, "id")?;
                if other
                    .is_some_and(|id| !self.sessions.contains_key(&id) || self.selected == Some(id))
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
                let (remote, host, tab) = if args["terminal"] == true {
                    let c = self.sessions.get(&id).filter(|c| c.ready && c.source != Some(Target::Local))
                        .ok_or("Select a connected SSH terminal.")?;
                    let host = match c.source { Some(Target::Host(id)) => Some(id), _ => None };
                    (c.session.as_ref().ok_or("Disconnected")?.files(), host, Some(id))
                } else {
                    (crate::remote_fs::RemoteFs::connect(self.target(id)?), Some(id), None)
                };
                self.files = Some(files::Browser::new(remote, self.root.clone(), args["showHidden"] == true, host, tab)?);
                Ok(json!({}))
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
                        .and_then(|c| c.quick.clone()).ok_or("Disconnected")?;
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
                self.files = None;
                Ok(json!({}))
            }
            _ if op.starts_with("files") => self
                .files
                .as_mut()
                .ok_or("SFTP is not connected.")?
                .call(op, args),
            "poll" => Ok(self.poll()),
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

    fn poll(&mut self, notices: &mut Vec<Value>, visible: bool) -> Option<Value> {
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
                        if let (Some(session), Some(script)) = (&self.session, self.startup.take()) {
                            session.run_command(&script);
                        }
                    }
                    notices.push(json!({"type":"status","ready":self.ready,"value":match stage {
                        Stage::Connecting => "Подключение…", Stage::Verifying => "Проверка ключа…",
                        Stage::Authenticating => "Вход…", Stage::Ready => "Подключено",
                    }}));
                }
                SessionEvent::Login(event) => {
                    if let Some(v) = login_notice(event) {
                        notices.push(v);
                    }
                }
                SessionEvent::Closed(reason) => {
                    self.ready = false;
                    self.startup = None;
                    self.session = None;
                    self.assistant = Default::default();
                    notices.push(json!({"type":"closed","value":reason.unwrap_or_else(|| "Сессия завершена".to_owned())}));
                    break;
                }
                _ => {}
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
            return Some(json!({"type":"prompt","value":text,"echo":echo}))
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
                        for id in app.sessions.keys().copied().collect::<Vec<_>>() {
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
    .unwrap_or_else(|error| json!({"error":error}));
    env.new_string(reply.to_string())
        .map(JString::into_raw)
        .unwrap_or(std::ptr::null_mut())
}
