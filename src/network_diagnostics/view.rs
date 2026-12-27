use super::{
    map::{self, Map},
    Entry,
};
use eframe::egui::{self, Color32, Context, FontId, Pos2, RichText, Sense, Stroke, Vec2};
use std::{
    collections::{BTreeMap, VecDeque},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
    time::{Duration, Instant},
};
use termian_native::{
    diagnostics::{self as net, Hop, Node, Result},
    ping,
};

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Tool {
    Topology,
    Trace,
    Ping,
    Ports,
    Wake,
    Logs,
}
impl Tool {
    fn label(self) -> &'static str {
        match self {
            Self::Topology => "Topology",
            Self::Trace => "Traceroute",
            Self::Ping => "Ping monitor",
            Self::Ports => "TCP ports",
            Self::Wake => "Wake-on-LAN",
            Self::Logs => "Error logs",
        }
    }
}
struct Sample {
    time: String,
    address: String,
    ms: Option<f64>,
    status: &'static str,
}
enum Event {
    Name(String, String),
    Topology(Vec<Node>, Vec<String>),
    Leases(Vec<Node>),
    Trace(Vec<Hop>),
    Map(Vec<map::Point>),
    Sample(String, Sample),
    Port(String, String, u16, String),
    Wake,
    Done(Tool, Result<()>),
}
struct Output {
    tx: mpsc::Sender<Event>,
    ctx: Context,
}
impl Output {
    fn send(&self, event: Event) {
        let _ = self.tx.send(event);
        self.ctx.request_repaint();
    }
}

pub struct Diagnostics {
    tab: Tool,
    jobs: BTreeMap<Tool, (Arc<AtomicBool>, std::thread::JoinHandle<()>)>,
    tx: mpsc::Sender<Event>,
    rx: mpsc::Receiver<Event>,
    journal: mpsc::Receiver<Entry>,
    logs: VecDeque<Entry>,
    filter: String,
    sort: usize,
    descending: bool,
    selected: Option<Entry>,
    font: f32,
    nodes: Vec<Node>,
    warnings: Vec<String>,
    yaw: f32,
    pitch: f32,
    zoom: f32,
    node_filter: String,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    local_leases: bool,
    trace_host: String,
    family: net::Family,
    hops: Vec<Hop>,
    map: Map,
    hosts: String,
    samples: BTreeMap<String, VecDeque<Sample>>,
    scan_host: String,
    port_list: String,
    ports: Vec<(String, u16, String)>,
    mac: String,
    destination: String,
    udp: u16,
    status: BTreeMap<Tool, String>,
}
impl Diagnostics {
    pub fn new(journal: mpsc::Receiver<Entry>) -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            tab: Tool::Topology,
            jobs: Default::default(),
            tx,
            rx,
            journal,
            logs: Default::default(),
            filter: String::new(),
            sort: 0,
            descending: true,
            selected: None,
            font: 15.,
            nodes: Vec::new(),
            warnings: Vec::new(),
            yaw: 0.3,
            pitch: 0.35,
            zoom: 1.,
            node_filter: String::new(),
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            local_leases: false,
            trace_host: String::new(),
            family: net::Family::Auto,
            hops: Vec::new(),
            map: Map::default(),
            hosts: String::new(),
            samples: Default::default(),
            scan_host: String::new(),
            port_list: "22,80,443".into(),
            ports: Vec::new(),
            mac: String::new(),
            destination: String::new(),
            udp: 9,
            status: Default::default(),
        }
    }
    fn job(
        &mut self,
        ctx: &Context,
        tool: Tool,
        f: impl FnOnce(&AtomicBool, &Output) -> Result<()> + Send + 'static,
    ) {
        if self.jobs.contains_key(&tool) {
            return;
        }
        let stop = Arc::new(AtomicBool::new(false));
        let cancel = stop.clone();
        self.status.insert(tool, "Running…".into());
        let out = Output {
            tx: self.tx.clone(),
            ctx: ctx.clone(),
        };
        let worker = std::thread::spawn(move || {
            let result = f(&stop, &out);
            out.send(Event::Done(tool, result));
        });
        self.jobs.insert(tool, (cancel, worker));
    }
    fn log(&mut self, entry: Entry) {
        if self.logs.len() == 512 {
            self.logs.pop_front();
        }
        self.logs.push_back(entry);
    }
    fn error(&mut self, e: String) {
        self.log(Entry::new(self.tab.label(), &e));
        self.status.insert(self.tab, e);
    }
    fn drain(&mut self) {
        while let Ok(entry) = self.journal.try_recv() {
            self.log(entry);
        }
        while let Ok(event) = self.rx.try_recv() {
            match event {
                Event::Name(ip, name) => {
                    for node in self.nodes.iter_mut().filter(|n| n.ip == ip) {
                        node.name = name.clone();
                    }
                }
                Event::Leases(leases) => {
                    self.nodes.retain(|n| n.layer != "DHCP");
                    let known: std::collections::BTreeSet<_> =
                        self.nodes.iter().map(|n| n.ip.clone()).collect();
                    self.nodes
                        .extend(leases.into_iter().filter(|n| !known.contains(&n.ip)));
                }
                Event::Topology(nodes, warnings) => {
                    self.nodes = nodes;
                    self.warnings = warnings;
                }
                Event::Trace(h) => self.hops = h,
                Event::Map(points) => self.map.reset(points),
                Event::Sample(host, s) => {
                    let buf = self.samples.entry(host).or_default();
                    if buf.len() == 600 {
                        buf.pop_front();
                    }
                    buf.push_back(s);
                }
                Event::Port(ip, addr, port, state) => {
                    if state == "Open" {
                        for n in self.nodes.iter_mut().filter(|n| n.ip == ip) {
                            n.severity = n.severity.max(if matches!(port, 23 | 445 | 3389) {
                                2
                            } else {
                                1
                            });
                            if !n.state.contains(&format!("TCP {port} open;")) {
                                n.state.push_str(&format!(" TCP {port} open;"));
                            }
                        }
                    }
                    self.ports.push((addr, port, state));
                }
                Event::Wake => {
                    self.status.insert(
                        Tool::Wake,
                        "Magic packet sent. Device power state is unknown.".into(),
                    );
                }
                Event::Done(tool, result) => {
                    let stopped = self
                        .jobs
                        .remove(&tool)
                        .is_some_and(|(s, _)| s.load(Ordering::Relaxed));
                    if stopped {
                        self.status.insert(tool, "Stopped.".into());
                    } else if let Err(e) = result {
                        self.log(Entry::new(tool.label(), &e));
                        self.status.insert(tool, e);
                    } else if self.status.get(&tool).is_some_and(|s| s == "Running…") {
                        self.status.insert(tool, "Finished.".into());
                    }
                }
            }
        }
    }
    fn busy(&mut self, ui: &mut egui::Ui) -> bool {
        if let Some((stop, _)) = self.jobs.get(&self.tab) {
            if ui.button("Stop").clicked() {
                stop.store(true, Ordering::Relaxed);
            }
            true
        } else {
            false
        }
    }
    fn matches_node(n: &Node, filter: &str) -> bool {
        filter.is_empty()
            || [n.iface.as_str(), &n.ip, &n.name, &n.state, n.layer]
                .iter()
                .any(|s| s.to_lowercase().contains(filter))
    }

    fn topology(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            if !self.busy(ui) && ui.button("Discover").clicked() {
                #[cfg(any(target_os = "linux", target_os = "macos"))]
                let local_leases = self.local_leases;
                self.job(ui.ctx(), Tool::Topology, move |stop, out| {
                    let (n, w) = net::topology(stop)?;
                    out.send(Event::Topology(n, w));
                    #[cfg(any(target_os = "linux", target_os = "macos"))]
                    if local_leases {
                        out.send(Event::Leases(net::local_leases()?));
                    }
                    Ok(())
                });
            }
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            ui.checkbox(&mut self.local_leases, "Include local DHCP leases");
            if ui
                .add_enabled(
                    !self.jobs.contains_key(&Tool::Topology),
                    egui::Button::new("Import DHCP leases"),
                )
                .clicked()
            {
                if let Some(path) = rfd::FileDialog::new().pick_file() {
                    self.job(ui.ctx(), Tool::Topology, move |_, out| {
                        out.send(Event::Leases(net::read_leases(&path)?));
                        Ok(())
                    });
                }
            }
            if ui.button("Reset view").clicked() {
                self.yaw = 0.3;
                self.pitch = 0.35;
                self.zoom = 1.;
            }
            if ui
                .add_enabled(
                    !self.jobs.contains_key(&Tool::Topology) && !self.nodes.is_empty(),
                    egui::Button::new("Resolve names"),
                )
                .clicked()
            {
                let filter = self.node_filter.trim().to_lowercase();
                let ips = self
                    .nodes
                    .iter()
                    .filter(|n| n.layer != "Interface" && Self::matches_node(n, &filter))
                    .map(|n| n.ip.clone())
                    .take(256)
                    .collect::<Vec<_>>();
                self.job(ui.ctx(), Tool::Topology, move |stop, out| {
                    let mut found = 0;
                    for ip in ips {
                        if stop.load(Ordering::Relaxed) {
                            break;
                        }
                        if let Ok(addrs) = net::resolve(&ip, 0) {
                            if let Ok((name, _)) = dns_lookup::getnameinfo(&addrs[0], 0) {
                                if net::validate_host(&name).is_ok()
                                    && name != ip
                                    && name.parse::<std::net::IpAddr>().is_err()
                                {
                                    out.send(Event::Name(ip, name));
                                    found += 1;
                                }
                            }
                        }
                    }
                    if found == 0 && !stop.load(Ordering::Relaxed) {
                        return Err("No hostnames found by the system resolver.".into());
                    }
                    Ok(())
                });
            }
            if ui
                .add_enabled(!self.nodes.is_empty(), egui::Button::new("Export XLSX"))
                .clicked()
            {
                if let Some(path) = rfd::FileDialog::new()
                    .add_filter("Excel", &["xlsx"])
                    .set_file_name("topology.xlsx")
                    .save_file()
                {
                    if let Err(e) = net::save_xlsx(&self.nodes, &path) {
                        self.error(e);
                    }
                }
            }
            ui.label("Filter by interface, IP, name or state");
            ui.text_edit_singleline(&mut self.node_filter);
        });
        for w in &self.warnings {
            ui.colored_label(Color32::YELLOW, w);
        }
        ui.label("Drag to rotate. Scroll to zoom. Orange: pending neighbour or open port. Red: failed neighbour or exposed Telnet, SMB or RDP port.");
        let filter = self.node_filter.trim().to_lowercase();
        let nodes: Vec<_> = self
            .nodes
            .iter()
            .filter(|n| Self::matches_node(n, &filter))
            .collect();
        let (r, response) = ui.allocate_exact_size(
            Vec2::new(
                ui.available_width(),
                (ui.available_height() * 0.57).max(100.),
            ),
            Sense::drag(),
        );
        if response.dragged() {
            let d = response.drag_delta();
            self.yaw += d.x * 0.01;
            self.pitch = (self.pitch + d.y * 0.01).clamp(-1.45, 1.45);
        }
        if response.hovered() {
            let delta = ui.input(|i| i.smooth_scroll_delta.y);
            self.zoom = (self.zoom * (delta * 0.003).exp()).clamp(0.35, 5.);
        }
        let paint = ui.painter_at(r);
        paint.rect_filled(r, 3., Color32::from_rgb(18, 23, 33));
        let project = |x: f32, y: f32, z: f32| {
            let (s, c) = self.yaw.sin_cos();
            let (sp, cp) = self.pitch.sin_cos();
            let a = x * c - z * s;
            let b = x * s + z * c;
            let depth = b * cp + y * sp;
            let scale = r.width().min(r.height() * 1.7) * 0.34 * self.zoom / (1.6 - depth * 0.26);
            (
                r.center() + egui::vec2(a * scale, (y * cp - b * sp) * scale),
                depth,
            )
        };
        let mut groups = BTreeMap::<&str, Vec<&Node>>::new();
        for n in &nodes {
            groups.entry(&n.iface).or_default().push(*n);
        }
        let count = groups.len();
        if count != 0 {
            paint.text(
                r.left_top() + egui::vec2(8., 8.),
                egui::Align2::LEFT_TOP,
                format!("{} addresses", nodes.len()),
                FontId::proportional(12.),
                Color32::WHITE,
            );
        }
        let mut dots = Vec::new();
        for (i, (name, group)) in groups.into_iter().enumerate() {
            let angle = i as f32 * std::f32::consts::TAU / count as f32;
            let (x, z) = (angle.cos() * 0.85, angle.sin() * 0.85);
            let hub = project(x, -0.5, z).0;
            paint.line_segment(
                [project(0., -0.8, 0.).0, hub],
                Stroke::new(1.0_f32, Color32::DARK_GRAY),
            );
            paint.text(
                hub,
                egui::Align2::CENTER_BOTTOM,
                name,
                FontId::proportional(13.),
                Color32::LIGHT_BLUE,
            );
            for (j, n) in group.iter().enumerate() {
                let a = j as f32 * 2.39996;
                let radius = 0.25 + (j as f32).sqrt() * 0.09;
                let (p, d) = project(
                    x + a.cos() * radius,
                    if n.layer == "Interface" {
                        -0.5
                    } else if n.layer == "Gateway" {
                        0.
                    } else {
                        0.65
                    },
                    z + a.sin() * radius,
                );
                paint.line_segment([hub, p], Stroke::new(1.0_f32, Color32::GRAY));
                dots.push((d, p, *n));
            }
        }
        dots.sort_by(|a, b| a.0.total_cmp(&b.0));
        for (_, p, n) in dots {
            let color = match n.severity {
                0 => Color32::LIGHT_GREEN,
                1 => Color32::from_rgb(255, 169, 72),
                _ => Color32::LIGHT_RED,
            };
            let hovered = response
                .hover_pos()
                .is_some_and(|point| point.distance(p) <= 7.);
            paint.circle_filled(p, if hovered { 7. } else { 5. }, color);
            if hovered {
                response.clone().on_hover_text(format!(
                    "{}: {}\n{} · {} · {}",
                    n.name, n.ip, n.iface, n.layer, n.state
                ));
            }
            if nodes.len() > 40 && !hovered && !matches!(n.layer, "Interface" | "Gateway") {
                continue;
            }
            paint.text(
                p + egui::vec2(6., -7.),
                egui::Align2::LEFT_CENTER,
                format!("{}\n{}", n.name, n.ip),
                FontId::proportional(11.),
                color,
            );
        }
        egui::ScrollArea::vertical().show(ui, |ui| {
            for n in nodes {
                ui.monospace(format!(
                    "{}   {}   {}   {}   {}",
                    n.iface, n.layer, n.name, n.ip, n.state
                ));
            }
        });
    }
    fn family(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label("Address family");
            for (family, label) in [
                (net::Family::Auto, "Auto"),
                (net::Family::V4, "IPv4"),
                (net::Family::V6, "IPv6"),
            ] {
                ui.selectable_value(&mut self.family, family, label);
            }
        });
    }
    fn trace(&mut self, ui: &mut egui::Ui, frame: &eframe::Frame) {
        self.family(ui);
        ui.horizontal_wrapped(|ui| {
            ui.label("Host");
            ui.text_edit_singleline(&mut self.trace_host);
            if !self.busy(ui) && ui.button("Trace").clicked() {
                self.map = Map::default();
                self.hops.clear();
                let host = self.trace_host.clone();
                let family = self.family;
                self.job(ui.ctx(), Tool::Trace, move |s, o| {
                    o.send(Event::Trace(net::trace(&host, family, s)?));
                    Ok(())
                });
            }
        });
        egui::ScrollArea::vertical()
            .max_height(180.)
            .show(ui, |ui| {
                for h in &self.hops {
                    ui.monospace(&h.line);
                }
            });
        ui.label("Loading the map sends public hop IPs to ipwho.is and requests map tiles from OpenStreetMap. Locations are approximate.");
        if ui
            .add_enabled(
                !self.hops.is_empty() && !self.jobs.contains_key(&Tool::Trace),
                egui::Button::new("Send public IPs and load map"),
            )
            .clicked()
        {
            let hops = self.hops.clone();
            self.job(ui.ctx(), Tool::Trace, move |s, o| {
                o.send(Event::Map(map::locate(&hops, s)?));
                Ok(())
            });
        }
        if let Err(e) = self.map.show(ui, frame) {
            self.map = Map::default();
            self.error(e);
        }
    }
    fn ping(&mut self, ui: &mut egui::Ui) {
        self.family(ui);
        ui.label("Hosts separated by spaces or commas (up to 8).");
        ui.text_edit_singleline(&mut self.hosts);
        ui.horizontal(|ui| {
            if !self.busy(ui) && ui.button("Start monitor").clicked() {
                let mut hosts = Vec::new();
                for host in self
                    .hosts
                    .split(|c: char| c == ',' || c.is_whitespace())
                    .filter(|s| !s.is_empty())
                {
                    if net::validate_host(host).is_err() {
                        self.error("Invalid host.".into());
                        return;
                    }
                    if !hosts.iter().any(|h| h == host) {
                        hosts.push(host.to_owned());
                    }
                }
                if hosts.is_empty() || hosts.len() > 8 {
                    self.error("Enter one to eight hosts.".into());
                    return;
                }
                let family = self.family;
                self.samples.clear();
                self.job(ui.ctx(), Tool::Ping, move |stop, out| {
                    std::thread::scope(|scope| {
                        for host in hosts {
                            scope.spawn(move || {
                                while !stop.load(Ordering::Relaxed) {
                                    let start = Instant::now();
                                    let addrs = net::resolve(&host, 0);
                                    let mut address = String::new();
                                    let (mut ms, mut status) = (None, "DNS error");
                                    if let Ok(addrs) = addrs {
                                        status = "No address for this family";
                                        for addr in
                                            addrs.into_iter().filter(|a| family.accepts(*a)).take(4)
                                        {
                                            if stop.load(Ordering::Relaxed) {
                                                return;
                                            }
                                            address = net::numeric(addr);
                                            match ping::echo_addr(addr) {
                                                ping::Reply::Echo(t) => {
                                                    ms = t;
                                                    status = "Echo";
                                                    break;
                                                }
                                                ping::Reply::Unavailable => status = "Unavailable",
                                                _ => status = "No reply",
                                            }
                                        }
                                    }
                                    out.send(Event::Sample(
                                        host.clone(),
                                        Sample {
                                            time: chrono::Utc::now().to_rfc3339(),
                                            address,
                                            ms,
                                            status,
                                        },
                                    ));
                                    while start.elapsed() < Duration::from_secs(2)
                                        && !stop.load(Ordering::Relaxed)
                                    {
                                        std::thread::sleep(Duration::from_millis(100));
                                    }
                                }
                            });
                        }
                    });
                    Ok(())
                });
            }
            if ui
                .add_enabled(!self.samples.is_empty(), egui::Button::new("Export CSV"))
                .clicked()
            {
                if let Some(path) = rfd::FileDialog::new()
                    .add_filter("CSV", &["csv"])
                    .set_file_name("ping.csv")
                    .save_file()
                {
                    let mut csv = String::from("time_utc,host,address,rtt_ms,status\r\n");
                    for (h, series) in &self.samples {
                        for s in series {
                            csv.push_str(&format!(
                                "{},{},{},{},{}\r\n",
                                s.time,
                                h,
                                s.address,
                                s.ms.map(|n| format!("{n:.3}")).unwrap_or_default(),
                                s.status
                            ));
                        }
                    }
                    if let Err(e) = net::export(&path, csv.as_bytes()) {
                        self.error(e);
                    }
                }
            }
        });
        egui::ScrollArea::vertical().show(ui, |ui| {
            for (host, series) in &self.samples {
                if let Some(s) = series.back() {
                    ui.label(format!(
                        "{host}   {}   {}   {}",
                        s.address,
                        s.status,
                        s.ms.map(|n| format!("{n:.2} ms")).unwrap_or_default()
                    ));
                }
                let (r, _) =
                    ui.allocate_exact_size(Vec2::new(ui.available_width(), 64.), Sense::hover());
                let p = ui.painter_at(r);
                let peak = series.iter().filter_map(|s| s.ms).fold(1., f64::max);
                p.rect_stroke(r, 0., Stroke::new(1.0_f32, Color32::DARK_GRAY));
                let mut last = None;
                for (i, s) in series.iter().enumerate() {
                    let x = r.left()
                        + r.width() * i as f32 / (series.len().saturating_sub(1).max(1) as f32);
                    if let Some(ms) = s.ms {
                        let point = Pos2::new(x, r.bottom() - r.height() * (ms / peak) as f32);
                        if let Some(prev) = last {
                            p.line_segment(
                                [prev, point],
                                Stroke::new(1.5_f32, Color32::LIGHT_GREEN),
                            );
                        }
                        p.circle_filled(point, 1.5, Color32::LIGHT_GREEN);
                        last = Some(point);
                    } else {
                        last = None;
                        p.circle_filled(Pos2::new(x, r.bottom() - 2.), 2., Color32::LIGHT_RED);
                    }
                }
            }
        });
    }
    fn ports(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label("Host");
            ui.text_edit_singleline(&mut self.scan_host);
        });
        ui.horizontal(|ui| {
            ui.label("Ports or ranges");
            ui.text_edit_singleline(&mut self.port_list);
        });
        if !self.busy(ui) && ui.button("Check TCP ports").clicked() {
            match net::ports(&self.port_list) {
                Ok(ports) => {
                    self.ports.clear();
                    let host = self.scan_host.clone();
                    self.job(ui.ctx(), Tool::Ports, move |s, o| {
                        net::tcp(&host, ports, s, |addr, state| {
                            o.send(Event::Port(
                                net::numeric(addr),
                                addr.to_string(),
                                addr.port(),
                                state,
                            ))
                        })
                    });
                }
                Err(e) => self.error(e),
            }
        }
        egui::ScrollArea::vertical().show(ui, |ui| {
            for (addr, _, state) in &self.ports {
                ui.monospace(format!("{addr}    {state}"));
            }
        });
    }
    fn wake(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label("Device MAC");
            ui.text_edit_singleline(&mut self.mac);
        });
        ui.horizontal(|ui| {
            ui.label("UDP destination");
            ui.text_edit_singleline(&mut self.destination);
        });
        ui.horizontal(|ui| {
            ui.label("Port");
            ui.add(egui::DragValue::new(&mut self.udp).range(1..=65535));
        });
        ui.label("Use a LAN broadcast or a destination that can deliver the magic packet to the sleeping device. IPv6 has no broadcast.");
        if ui
            .add_enabled(
                !self.jobs.contains_key(&Tool::Wake),
                egui::Button::new("Send magic packet"),
            )
            .clicked()
        {
            let (m, d, p) = (self.mac.clone(), self.destination.clone(), self.udp);
            self.job(ui.ctx(), Tool::Wake, move |_, o| {
                net::wake(&m, &d, p)?;
                o.send(Event::Wake);
                Ok(())
            });
        }
    }
    fn logs(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            ui.label("Search");
            ui.text_edit_singleline(&mut self.filter);
            for (i, label) in ["Time", "Source", "Details"].into_iter().enumerate() {
                if ui.selectable_label(self.sort == i, label).clicked() {
                    if self.sort == i {
                        self.descending = !self.descending;
                    } else {
                        self.sort = i;
                        self.descending = false;
                    }
                }
            }
        });
        let filter = self.filter.to_lowercase();
        let mut rows: Vec<_> = self
            .logs
            .iter()
            .filter(|r| {
                [&r.time, &r.source, &r.text]
                    .iter()
                    .any(|s| s.to_lowercase().contains(&filter))
            })
            .collect();
        rows.sort_by(|a, b| {
            let cmp = match self.sort {
                0 => a.time.cmp(&b.time),
                1 => a.source.cmp(&b.source),
                _ => a.text.cmp(&b.text),
            };
            if self.descending {
                cmp.reverse()
            } else {
                cmp
            }
        });
        egui::ScrollArea::vertical()
            .id_salt("error-list")
            .max_height(ui.available_height() * 0.5)
            .show(ui, |ui| {
                for r in rows {
                    if ui
                        .selectable_label(
                            self.selected
                                .as_ref()
                                .is_some_and(|e| e.time == r.time && e.text == r.text),
                            format!(
                                "{}  {}  {}",
                                r.time,
                                r.source,
                                r.text
                                    .lines()
                                    .next()
                                    .unwrap_or("")
                                    .chars()
                                    .take(96)
                                    .collect::<String>()
                            ),
                        )
                        .clicked()
                    {
                        self.selected = Some(r.clone());
                    }
                }
            });
        if let Some(entry) = &self.selected {
            ui.add(egui::Slider::new(&mut self.font, 10.0..=32.0).text("Detail text size"));
            egui::ScrollArea::vertical()
                .id_salt("detail")
                .show(ui, |ui| {
                    let mut text = entry.text.as_str();
                    let response = egui::TextEdit::multiline(&mut text)
                        .font(FontId::monospace(self.font))
                        .desired_width(f32::INFINITY)
                        .show(ui);
                    if ui.input(|i| i.pointer.primary_released())
                        && response.response.contains_pointer()
                    {
                        if let Some(range) = response.cursor_range {
                            let [a, b] = range.sorted_cursors();
                            let selected: String = text
                                .chars()
                                .skip(a.ccursor.index)
                                .take(b.ccursor.index - a.ccursor.index)
                                .collect();
                            if !selected.is_empty() {
                                ui.ctx().copy_text(selected);
                            }
                        }
                    }
                });
        }
    }
}
impl eframe::App for Diagnostics {
    fn update(&mut self, ctx: &Context, frame: &mut eframe::Frame) {
        self.drain();
        egui::TopBottomPanel::top("tools").show(ctx, |ui| {
            ui.horizontal_wrapped(|ui| {
                for tool in [
                    Tool::Topology,
                    Tool::Trace,
                    Tool::Ping,
                    Tool::Ports,
                    Tool::Wake,
                    Tool::Logs,
                ] {
                    ui.selectable_value(&mut self.tab, tool, tool.label());
                }
            });
        });
        if self.tab != Tool::Trace {
            self.map.hide();
        }
        egui::TopBottomPanel::bottom("status").show(ctx, |ui| {
            if let Some(status) = self.status.get(&self.tab) {
                ui.label(RichText::new(status).small());
            }
        });
        egui::CentralPanel::default().show(ctx, |ui| match self.tab {
            Tool::Topology => self.topology(ui),
            Tool::Trace => self.trace(ui, frame),
            Tool::Ping => self.ping(ui),
            Tool::Ports => self.ports(ui),
            Tool::Wake => self.wake(ui),
            Tool::Logs => self.logs(ui),
        });
    }
}
impl Drop for Diagnostics {
    fn drop(&mut self) {
        for (s, _) in self.jobs.values() {
            s.store(true, Ordering::Relaxed);
        }
        for (_, (_, worker)) in std::mem::take(&mut self.jobs) {
            let _ = worker.join();
        }
    }
}
