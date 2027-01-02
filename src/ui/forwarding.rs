//! Port Forwarding screen, as in the legacy client: rule cards (click starts
//! or stops a rule), the New / Edit Port Forwarding slider with the
//! Local / Remote / Dynamic diagram and fields, and the connection screen
//! when a rule's login asks something.

use termian_native::language::text as tr;
use std::collections::HashMap;

use futures::StreamExt;
use crate::ui::appearance::rgb;
use gpui::{div, img, prelude::*, px, svg, AnyElement, Context, Div, FontWeight, KeyDownEvent, MouseButton, SharedString, Stateful, Window};
use termian_native::forwarding::{ForwardEvent, Forwarding, Spec};
use termian_native::forwarding_wizard::{self as wizard, Step};
use termian_native::login::{Answer, HostKeyDecision, LoginEvent, LoginState};
use termian_native::theme;
use termian_native::vault::{ForwardingRule, Host, HostId, RuleKind, Vault};

use super::pointer::PointerFeedback;
use super::assets::icon;
use super::dialog::{self, Key, Kind};
use super::host_editor::{card, field_box, menu_panel, menu_row};
use super::hosts::{card as entity_card, tile, tool_button};
use super::login_view::{self, LoginActions, LoginTarget};
use super::sections::{empty_state, page};
use super::text_input::{self, Mode};
use crate::Shell;

const WIDTH: f32 = 420.;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Field {
    Label,
    Port,
    Bind,
    Destination,
    DestinationPort,
}

pub struct RuleEditor {
    rule: ForwardingRule,
    created_here: bool,
    field: Field,
    host_query: Option<String>,
    confirm_remove: bool,
    /// The Port Forwarding Wizard step; `None` shows the form.
    wizard: Option<Step>,
}

pub enum RuleStatus {
    Connecting(LoginState),
    Active { port: u16 },
    Failed(String),
}

/// Running rules and what the screen shows about them.
#[derive(Default)]
pub struct Rules {
    pub editor: Option<RuleEditor>,
    running: HashMap<u64, (Forwarding, u64)>,
    status: HashMap<u64, RuleStatus>,
    /// The rule whose connection screen is open.
    login: Option<u64>,
    menu: Option<(u64, gpui::Point<gpui::Pixels>, bool)>,
    generation: u64,
}

impl Rules {
    pub(crate) fn is_running(&self) -> bool { !self.running.is_empty() }
}

fn rule_hosts<'a>(vault: &'a Vault, query: &str) -> impl Iterator<Item = &'a Host> {
    vault.search(query).into_iter().filter(|host| host.settings.desktop.is_none())
}

fn kind_name(kind: RuleKind) -> &'static str {
    match kind {
        RuleKind::Local => tr("Local"),
        RuleKind::Remote => tr("Remote"),
        RuleKind::Dynamic => tr("Dynamic"),
    }
}

impl Shell {
    /// The NEW FORWARDING button: a Local rule in the wizard, as in legacy.
    pub fn new_rule(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        text_input::reset(cx);
        self.new_rule_of(RuleKind::Local, window, cx);
        if let Some(editor) = &mut self.rules.editor {
            editor.wizard = Some(Step::Kind);
        }
    }

    /// The New Forwarding menu: a rule of the chosen kind.
    pub fn new_rule_of(&mut self, kind: RuleKind, window: &mut Window, cx: &mut Context<Self>) {
        text_input::reset(cx);
        let rule = ForwardingRule::new(self.vault.next_id(), kind);
        self.rules.editor = Some(RuleEditor { rule, created_here: true, field: Field::Label, host_query: None, confirm_remove: false, wizard: None });
        window.focus(&self.editor_focus);
        cx.notify();
    }

    fn edit_rule(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        text_input::reset(cx);
        let Some(rule) = self.vault.rule(id).cloned() else { return };
        self.rules.menu = None;
        self.rules.editor = Some(RuleEditor { rule, created_here: false, field: Field::Label, host_query: None, confirm_remove: false, wizard: None });
        window.focus(&self.editor_focus);
        cx.notify();
    }

    /// The form saves as you type; the wizard only on Done.
    fn save_rule_draft(&mut self) {
        let Some(editor) = &self.rules.editor else { return };
        if editor.wizard.is_some() {
            return;
        }
        self.vault.save_rule(editor.rule.clone());
        self.save_vault();
    }

    fn set_rule_kind(&mut self, kind: RuleKind, cx: &mut Context<Self>) {
        if let Some(editor) = &mut self.rules.editor {
            let default_label = ForwardingRule::new(0, editor.rule.kind).label;
            if editor.rule.label == default_label {
                editor.rule.label = ForwardingRule::new(0, kind).label;
            }
            editor.rule.kind = kind;
        }
        self.save_rule_draft();
        cx.notify();
    }

    /// Continue / Done in the wizard; Done saves the rule and shows its form.
    fn wizard_continue(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = &mut self.rules.editor else { return };
        let Some(step) = editor.wizard else { return };
        if !wizard::can_continue(step, &editor.rule) {
            return;
        }
        editor.host_query = None;
        editor.wizard = wizard::next(editor.rule.kind, step);
        editor.field = match editor.wizard {
            Some(Step::Destination) => Field::Destination,
            Some(Step::LocalPort | Step::RemotePort) => Field::Port,
            _ => Field::Label,
        };
        if editor.wizard.is_none() {
            self.save_rule_draft();
        }
        window.focus(&self.editor_focus);
        cx.notify();
    }

    fn remove_rule(&mut self, id: u64, cx: &mut Context<Self>) {
        self.stop_rule(id);
        self.vault.remove_rule(id);
        self.save_vault();
        self.rules.editor = None;
        self.rules.menu = None;
        cx.notify();
    }

    fn stop_rule(&mut self, id: u64) {
        self.rules.running.remove(&id); // dropping it stops the rule
        self.rules.status.remove(&id);
        if self.rules.login == Some(id) {
            self.rules.login = None;
        }
    }

    /// A click on a rule card: start it, or stop it when it runs.
    fn toggle_rule(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        if self.rules.running.contains_key(&id) {
            self.stop_rule(id);
            cx.notify();
            return;
        }
        let Some(rule) = self.vault.rule(id).cloned() else { return };
        let Some(host) = rule.host.and_then(|h| self.vault.host(h)).filter(|h| h.settings.desktop.is_none()) else {
            self.rules.status.insert(id, RuleStatus::Failed(tr("Choose a host for this rule.").into()));
            cx.notify();
            return;
        };
        if !rule.is_valid() {
            self.rules.status.insert(id, RuleStatus::Failed(tr("Fill in the ports and the destination.").into()));
            cx.notify();
            return;
        }
        self.choose_route(&[host.id], window, cx, move |sh, route, w, cx| sh.forward_via(rule, route, w, cx));
    }

    fn forward_via(&mut self, rule: ForwardingRule, route: super::vpn::Route, window: &mut Window, cx: &mut Context<Self>) {
        let id = rule.id;
        let Some(host) = rule.host.and_then(|id| self.vault.host(id)) else { return };
        let mut target = route.ssh(host, &self.vault);
        target.known_hosts = self.store.known_hosts_path();
        target.options = termian_native::session::SshOptions {
            vpn: target.options.vpn,
            gateway: target.options.gateway,
            route: target.options.route,
            ..termian_native::session::SshOptions::from_vault(&self.vault)
        };
        let spec = Spec {
            kind: rule.kind,
            bind_address: if rule.bind_address.trim().is_empty() { "127.0.0.1".into() } else { rule.bind_address.clone() },
            port: rule.port.unwrap_or(0),
            destination: rule.destination.clone(),
            destination_port: rule.destination_port.unwrap_or(0),
        };
        let attached=self.workspaces.values().flat_map(|w|w.panes.values()).find_map(|p|{
            if !matches!(p.origin,super::workspace::Origin::Host(id) if id==host.id){return None}
            p.view.read(cx).channels_for(&target)
        }).or_else(||std::iter::once(&self.sftp).chain(self.transfer_tabs.values()).find_map(|t|t.channels_for(host,&target)));
        let mut forwarding = match attached{
            Some(channels)=>Forwarding::attached(&channels,spec),
            None=>Forwarding::start(target,spec),
        };
        self.rules.generation += 1;
        let generation = self.rules.generation;
        if let Some(mut events) = forwarding.take_events() {
            cx.spawn_in(window, async move |this, cx| {
                while let Some(event) = events.next().await {
                    let alive = this.update_in(cx, |shell, window, cx| {
                        if shell.rules.running.get(&id).map(|(_, g)| *g) != Some(generation) {
                            return; // stopped or restarted
                        }
                        shell.on_forward_event(id, event, window);
                        cx.notify();
                    });
                    if alive.is_err() {
                        break;
                    }
                }
                let _ = this.update_in(cx, |shell, window, cx| {
                    if shell.rules.running.get(&id).map(|(_, g)| *g) == Some(generation)
                        && matches!(shell.rules.status.get(&id), Some(RuleStatus::Active { .. } | RuleStatus::Connecting(_)))
                    {
                        shell.on_forward_event(id, ForwardEvent::Closed(None), window);
                        cx.notify();
                    }
                });
            })
            .detach();
        }
        self.rules.running.insert(id, (forwarding, generation));
        self.rules.status.insert(id, RuleStatus::Connecting(LoginState::default()));
        cx.notify();
    }

    fn on_forward_event(&mut self, id: u64, event: ForwardEvent, window: &mut Window) {
        match event {
            ForwardEvent::Login(event) => {
                let asks = matches!(event, LoginEvent::HostKey(_) | LoginEvent::Prompt { .. } | LoginEvent::HostKeyChanged(_));
                if let Some(RuleStatus::Connecting(login)) = self.rules.status.get_mut(&id) {
                    login.apply(event);
                }
                // A question opens the connection screen, as for any login.
                if asks {
                    self.rules.login = Some(id);
                    window.focus(&self.forward_focus);
                }
            }
            ForwardEvent::Active { port } => {
                self.rules.status.insert(id, RuleStatus::Active { port });
                if self.rules.login == Some(id) {
                    self.rules.login = None;
                }
            }
            ForwardEvent::Closed(reason) => {
                let reason = reason.unwrap_or_else(|| tr("The connection was closed.").into());
                self.rules.running.remove(&id);
                match self.rules.status.get_mut(&id) {
                    // The open connection screen shows why, with Retry.
                    Some(RuleStatus::Connecting(login)) if self.rules.login == Some(id) => login.fail(reason),
                    _ => {
                        self.rules.status.insert(id, RuleStatus::Failed(reason));
                    }
                }
            }
        }
    }

    fn forward_answer(&mut self, answer: Answer) {
        let Some(id) = self.rules.login else { return };
        let cancels = matches!(answer, Answer::Text(None) | Answer::HostKey(HostKeyDecision::Reject));
        if let (Some((forwarding, _)), Some(RuleStatus::Connecting(login))) = (self.rules.running.get(&id), self.rules.status.get_mut(&id)) {
            if let Some(answer) = login.answer(answer) {
                forwarding.answer(answer);
            }
        }
        if cancels {
            self.stop_rule(id);
        }
    }

    fn on_rule_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = &mut self.rules.editor else { return };
        if editor.confirm_remove {
            if event.keystroke.key == "escape" {
                editor.confirm_remove = false;
                cx.notify();
            }
            return;
        }
        if let Some(query) = &mut editor.host_query {
            match text_input::edit("rule-host-search", Some(query), &event.keystroke, Mode::Line, cx) {
                Key::Escape => editor.host_query = None,
                Key::Enter => {
                    let first = rule_hosts(&self.vault, query).next().map(|host| host.id);
                    if let Some(id) = first {
                        self.select_rule_host(id, window, cx);
                    }
                }
                Key::Ignored if event.keystroke.key == "tab" => editor.host_query = None,
                Key::Edited | Key::Ignored => return,
            }
            cx.stop_propagation();
            cx.notify();
            return;
        }
        let port_text = |value: Option<u16>| value.map(|p| p.to_string()).unwrap_or_default();
        let (mut text, numeric) = match editor.field {
            Field::Label => (editor.rule.label.clone(), false),
            Field::Bind => (editor.rule.bind_address.clone(), false),
            Field::Destination => (editor.rule.destination.clone(), false),
            Field::Port => (port_text(editor.rule.port), true),
            Field::DestinationPort => (port_text(editor.rule.destination_port), true),
        };
        match text_input::edit(("rule", editor.field), Some(&mut text), &event.keystroke, Mode::Line, cx) {
            Key::Edited => {
                if numeric {
                    text.retain(|c| c.is_ascii_digit());
                }
                let port = text.parse::<u16>().ok();
                match editor.field {
                    Field::Label => editor.rule.label = text,
                    Field::Bind => editor.rule.bind_address = text,
                    Field::Destination => editor.rule.destination = text,
                    Field::Port => editor.rule.port = port,
                    Field::DestinationPort => editor.rule.destination_port = port,
                }
                self.save_rule_draft();
            }
            Key::Escape => self.rules.editor = None,
            Key::Enter if editor.wizard.is_some() => {
                cx.stop_propagation();
                return self.wizard_continue(window, cx);
            }
            Key::Enter | Key::Ignored => {
                if event.keystroke.key != "tab" {
                    return;
                }
                let order: &[Field] = match editor.wizard {
                    None => &[Field::Label, Field::Port, Field::Bind, Field::Destination, Field::DestinationPort],
                    Some(Step::LocalPort | Step::RemotePort) => &[Field::Port, Field::Bind],
                    Some(Step::Destination) => &[Field::Destination, Field::DestinationPort],
                    Some(_) => &[Field::Label],
                };
                let at = order.iter().position(|f| *f == editor.field).unwrap_or(0);
                editor.field = order[(at + 1) % order.len()];
            }
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn rule_input(&self, field: Field, label: &str, value: String, window: &Window, cx: &mut Context<Self>) -> Div {
        let focused = self.rules.editor.as_ref().is_some_and(|e| e.host_query.is_none() && e.field == field) && self.editor_focus.is_focused(window);
        let key = ("rule", field);
        let input = field_box(focused)
            .id(SharedString::from(format!("rule-{label}")))
            .child(text_input::text(key, &value, "", focused, Mode::Line, cx));
        let input = text_input::field(input, key, Mode::Line, move |shell, window, _| {
            if let Some(editor) = &mut shell.rules.editor {
                editor.field = field;
                editor.host_query = None;
            }
            window.focus(&shell.editor_focus);
        }, cx);
        div().flex().flex_col().gap_1()
            .child(div().text_xs().text_color(rgb(theme::TEXT_MUTED)).child(label.to_owned()))
            .child(input)
    }

    fn toggle_rule_hosts(&mut self, _: &gpui::ClickEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = &mut self.rules.editor else { return };
        editor.host_query = editor.host_query.is_none().then(String::new);
        text_input::reset(cx);
        window.focus(&self.editor_focus);
        cx.notify();
    }

    fn select_rule_host(&mut self, id: HostId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = &mut self.rules.editor else { return };
        editor.rule.host = Some(id);
        editor.host_query = None;
        text_input::reset(cx);
        if editor.wizard.is_some() {
            self.wizard_continue(window, cx);
        } else {
            self.save_rule_draft();
            cx.notify();
        }
    }

    fn rule_host_list(&self, query: &str, window: &Window, cx: &mut Context<Self>) -> Stateful<Div> {
        let focused = self.editor_focus.is_focused(window);
        let search = field_box(focused)
            .id("rule-host-search")
            .child(svg().path(icon("search")).size(px(14.)).text_color(rgb(theme::TEXT_MUTED)))
            .child(text_input::text("rule-host-search", query, tr("Search"), focused, Mode::Line, cx));
        let search = text_input::field(search, "rule-host-search", Mode::Line, |shell, window, _| window.focus(&shell.editor_focus), cx);
        let mut hosts = rule_hosts(&self.vault, query).peekable();
        let mut list = div().id(SharedString::from(format!("rule-host-list-{query}"))).max_h(px(192.)).overflow_y_scroll();
        if hosts.peek().is_none() {
            list = list.child(div().px_3().py_2().text_sm().text_color(rgb(theme::TEXT_MUTED)).child(tr("No hosts found")));
        }
        for host in hosts {
            let id = host.id;
            list = list.child(menu_row(format!("rule-host-{id}"), host.display_label(), false, false).child(self.host_tile_sized(host, 24., 14.))
                .on_click(cx.listener(move |shell, _, window, cx| shell.select_rule_host(id, window, cx))));
        }
        div().id("rule-host-popup").p_1().rounded(px(12.)).bg(rgb(theme::INPUT)).shadow_lg().child(search).child(list)
    }

    fn rule_host_picker(&self, picker: Stateful<Div>, editor: &RuleEditor, window: &Window, cx: &mut Context<Self>) -> Div {
        let list = editor.host_query.as_deref().map(|query| self.rule_host_list(query, window, cx));
        dialog::dropdown(picker, list, cx, |shell, _| {
            if let Some(editor) = &mut shell.rules.editor {
                editor.host_query = None;
            }
        })
    }

    fn host_field(&self, label: &str, window: &Window, cx: &mut Context<Self>) -> Div {
        let Some(editor) = self.rules.editor.as_ref().filter(|editor| editor.wizard.is_none()) else { return div() };
        let chosen = editor.rule.host.and_then(|h| self.vault.host(h)).filter(|h| h.settings.desktop.is_none()).map(|h| h.display_label().to_owned());
        let picker = field_box(editor.host_query.is_some())
            .id("rule-host")
            .surface_feedback(theme::INPUT)
            .border_dashed()
            .child(div().flex_1().text_color(rgb(if chosen.is_some() { theme::TEXT } else { theme::TEXT_MUTED })).child(chosen.unwrap_or_else(|| tr("Hosts").into())))
            .child(svg().path(icon("caret_down")).size(px(10.)).text_color(rgb(theme::TEXT_MUTED)))
            .on_click(cx.listener(Self::toggle_rule_hosts));
        let picker = self.rule_host_picker(picker, editor, window, cx);
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(div().text_xs().text_color(rgb(theme::TEXT_MUTED)).child(format!("{label} *")))
            .child(picker)
    }

    /// One Port Forwarding Wizard step: Back, the question, the diagram,
    /// the explanation and fields, and Continue (Done on the label).
    fn render_wizard_step(&self, step: Step, window: &Window, cx: &mut Context<Self>) -> Div {
        let Some(editor) = &self.rules.editor else { return div() };
        let rule = &editor.rule;
        let kind = rule.kind;
        let port = |p: Option<u16>| p.map(|p| p.to_string()).unwrap_or_default();
        let enabled = wizard::can_continue(step, rule);
        let continue_button = |label: &str, cx: &mut Context<Self>| {
            dialog::button("wizard-continue", label, Kind::Accent, !enabled).w_full().when(enabled, |b| b.on_click(cx.listener(|shell, _, window, cx| shell.wizard_continue(window, cx))))
        };
        let question = match step {
            Step::Kind => tr("Select the port forwarding type:"),
            Step::LocalPort => tr("Set the local port and binding address:"),
            Step::RemotePort => tr("Set the port and binding address:"),
            Step::Host if kind == RuleKind::Remote => tr("Select the remote host:"),
            Step::Host => tr("Select the intermediate host:"),
            Step::Destination => tr("Select the destination host:"),
            Step::Label => tr("Select the label:"),
        };
        let explanation = match (step, kind) {
            (Step::Kind, RuleKind::Local) => tr("Local forwarding lets you access a remote server's listening port as though it were local."),
            (Step::Kind, RuleKind::Remote) => tr("Remote forwarding opens a port on the remote machine and forwards connections to the local (current) host."),
            (Step::Kind, RuleKind::Dynamic) => tr("Dynamic port forwarding turns Termius into a SOCKS proxy server. SOCKS proxy server is a protocol to request any connection via a remote host."),
            (Step::LocalPort, RuleKind::Dynamic) => tr("This port will be open on the local (current) device, and it will receive the traffic."),
            (Step::LocalPort, _) => tr("This port will be open on the local (current) machine to forward traffic to the remote host."),
            (Step::RemotePort, _) => tr("We will forward traffic from specified port and interface address of the selected host."),
            (Step::Host, RuleKind::Local) => tr("This device is used as an intermediate host to access the remote host."),
            (Step::Host, RuleKind::Remote) => tr("Select a host where the port will be open. The traffic from this port will be forwarded to the destination host."),
            (Step::Host, RuleKind::Dynamic) => tr("The intermediate host will receive the traffic that will be forwarded to the local (current) host."),
            (Step::Destination, RuleKind::Local) => tr("IP address/hostname and the port number of the remote host where the intermediate host will direct the traffic."),
            (Step::Destination, _) => tr("The destination address and port where the traffic will be forwarded."),
            (Step::Label, _) => "",
        };
        let mut header = div().flex().flex_col().gap(px(12.)).child(div().font_weight(FontWeight::SEMIBOLD).child(question));
        if step == Step::Kind {
            header = header.child(div().flex().p_1().gap_1().rounded_full().bg(rgb(theme::INPUT)).children([RuleKind::Local, RuleKind::Remote, RuleKind::Dynamic].map(|k| {
                div()
                    .id(SharedString::from(format!("wizard-kind-{}", kind_name(k))))
                    .flex_1()
                    .h(px(30.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_sm()
                    .text_sm()
                    .when(k == kind, |d| d.bg(rgb(theme::SURFACE_ACTIVE)))
                    .surface_feedback(if k == kind { theme::SURFACE_ACTIVE } else { theme::INPUT })
                    .child(kind_name(k))
                    .on_click(cx.listener(move |shell, _, _, cx| shell.set_rule_kind(k, cx)))
            })));
        }
        let diagram = match kind {
            RuleKind::Local => "pf_local",
            RuleKind::Remote => "pf_remote",
            RuleKind::Dynamic => "pf_dynamic",
        };
        let mut content = div().flex().flex_col().gap(px(12.)).when(!explanation.is_empty(), |d| d.child(div().text_sm().child(explanation)));
        content = match step {
            Step::Kind => content.child(continue_button(tr("Continue"), cx)).child(dialog::button("wizard-skip", tr("Skip wizard"), Kind::Regular, false).w_full().on_click(cx.listener(|shell, _, window, cx| {
                if let Some(editor) = &mut shell.rules.editor {
                    editor.wizard = None;
                }
                shell.save_rule_draft();
                window.focus(&shell.editor_focus);
                cx.notify();
            }))),
            Step::LocalPort | Step::RemotePort => {
                let label = if step == Step::LocalPort { tr("Local port number *") } else { tr("Remote port number *") };
                content.child(self.rule_input(Field::Port, label, port(rule.port), window, cx)).child(self.rule_input(Field::Bind, tr("Bind address"), rule.bind_address.clone(), window, cx)).child(continue_button(tr("Continue"), cx))
            }
            Step::Destination => content
                .child(self.rule_input(Field::Destination, tr("Destination address *"), rule.destination.clone(), window, cx))
                .child(self.rule_input(Field::DestinationPort, tr("Destination port number *"), port(rule.destination_port), window, cx))
                .child(continue_button(tr("Continue"), cx)),
            Step::Label => content.child(self.rule_input(Field::Label, tr("Label"), rule.label.clone(), window, cx)).child(continue_button(tr("Done"), cx)),
            Step::Host => {
                let picker = dialog::button("wizard-select-host", tr("Select a host"), Kind::Accent, false).w_full().on_click(cx.listener(Self::toggle_rule_hosts));
                content.child(self.rule_host_picker(picker, editor, window, cx))
            }
        };
        let back = (step != Step::Kind).then(|| {
            div().id("wizard-back").flex().items_center().gap_1().rounded_sm().icon_feedback().text_sm().text_color(rgb(theme::TEXT_MUTED))
                .child(super::assets::glyph("arrow_left", 16., theme::TEXT_MUTED))
                .child(tr("Back"))
                .on_click(cx.listener(|shell, _, window, cx| {
                    if let Some(editor) = &mut shell.rules.editor {
                        if let Some(step) = editor.wizard {
                            editor.wizard = Some(wizard::back(editor.rule.kind, step));
                            editor.host_query = None;
                        }
                    }
                    window.focus(&shell.editor_focus);
                    cx.notify();
                }))
        });
        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .text_color(rgb(theme::TEXT))
            .children(back)
            .child(header)
            .child(div().flex().justify_center().child(img(icon(diagram)).w(px(250.)).h(px(150.))))
            .child(content)
    }

    fn render_rule_editor(&self, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let editor = self.rules.editor.as_ref()?;
        let rule = &editor.rule;
        let port = |p: Option<u16>| p.map(|p| p.to_string()).unwrap_or_default();
        let header = div()
            .h(px(64.))
            .flex_none()
            .px(px(15.))
            .flex()
            .items_center()
            .gap_2()
            .border_b_1()
            .border_color(rgb(theme::TITLE_BAR))
            .child(div().flex_1().text_lg().font_weight(FontWeight::SEMIBOLD).text_color(rgb(theme::TEXT)).child(match editor.wizard {
                Some(step) => tr(wizard::title(step, rule.kind)),
                None if editor.created_here => tr("New Port Forwarding"),
                None => tr("Edit Port Forwarding"),
            }))
            .child(dialog::collapse_button("rule-close").on_click(cx.listener(|shell, _, _, cx| {
                shell.rules.editor = None;
                cx.notify();
            })));

        // Local / Remote / Dynamic, only while adding a rule, as in the legacy form.
        let kinds = editor.created_here.then(|| {
            div().flex().p_1().gap_1().rounded_full().bg(rgb(theme::INPUT)).children([RuleKind::Local, RuleKind::Remote, RuleKind::Dynamic].map(|kind| {
                let selected = rule.kind == kind;
                div()
                    .id(SharedString::from(format!("rule-kind-{}", kind_name(kind))))
                    .flex_1()
                    .h(px(30.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_sm()
                    .text_sm()
                    .text_color(rgb(theme::TEXT))
                    .when(selected, |d| d.bg(rgb(theme::SURFACE_ACTIVE)))
                    .surface_feedback(if selected { theme::SURFACE_ACTIVE } else { theme::INPUT })
                    .child(kind_name(kind))
                    .on_click(cx.listener(move |shell, _, _, cx| shell.set_rule_kind(kind, cx)))
            }))
        });
        let diagram = match rule.kind {
            RuleKind::Local => "pf_local",
            RuleKind::Remote => "pf_remote",
            RuleKind::Dynamic => "pf_dynamic",
        };
        let mut form = card(tr(wizard::kind_title(rule.kind)))
            .children(kinds)
            .child(div().py(px(12.)).flex().justify_center().child(img(icon(diagram)).w(px(250.)).h(px(150.))))
            .child(self.rule_input(Field::Label, tr("Label"), rule.label.clone(), window, cx));
        let destination = |form: Div, cx: &mut Context<Self>| {
            form.child(self.rule_input(Field::Destination, tr("Destination address *"), rule.destination.clone(), window, cx))
                .child(self.rule_input(Field::DestinationPort, tr("Destination port number *"), port(rule.destination_port), window, cx))
        };
        form = match rule.kind {
            RuleKind::Local => {
                let form = form
                    .child(self.rule_input(Field::Port, tr("Local port number *"), port(rule.port), window, cx))
                    .child(self.rule_input(Field::Bind, tr("Bind address"), rule.bind_address.clone(), window, cx))
                    .child(self.host_field(tr("Intermediate host"), window, cx));
                destination(form, cx)
            }
            RuleKind::Remote => {
                let form = form
                    .child(self.host_field(tr("Remote host"), window, cx))
                    .child(self.rule_input(Field::Port, tr("Remote port number *"), port(rule.port), window, cx))
                    .child(self.rule_input(Field::Bind, tr("Bind address"), rule.bind_address.clone(), window, cx));
                destination(form, cx)
            }
            RuleKind::Dynamic => form
                .child(self.rule_input(Field::Port, tr("Local port number *"), port(rule.port), window, cx))
                .child(self.rule_input(Field::Bind, tr("Bind address"), rule.bind_address.clone(), window, cx))
                .child(self.host_field(tr("Intermediate host"), window, cx)),
        };

        // "Need help…" while adding a rule, as in the legacy form.
        let form = if editor.created_here {
            form.child(
                div()
                    .mt(px(12.))
                    .flex()
                    .flex_col()
                    .items_center()
                    .text_sm()
                    .text_color(rgb(theme::TEXT_MUTED))
                    .child(tr("Need help configuring the port forwarding rule?"))
                    .child(div().id("rule-open-wizard").rounded_sm().icon_feedback().text_color(rgb(theme::ACCENT)).child(tr("Open Port Forwarding Wizard")).on_click(cx.listener(|shell, _, window, cx| {
                        if let Some(editor) = &mut shell.rules.editor {
                            editor.wizard = Some(Step::Kind);
                            editor.host_query = None;
                        }
                        window.focus(&shell.editor_focus);
                        cx.notify();
                    }))),
            )
        } else {
            form
        };
        let id = rule.id;
        let footer = (editor.wizard.is_none() && (!editor.created_here || self.vault.rule(id).is_some())).then(|| {
            div().flex_none().p(px(12.)).border_t_1().border_color(rgb(theme::TITLE_BAR)).flex().justify_end().child(
                dialog::button("rule-remove", tr("Remove"), Kind::Error, false).on_click(cx.listener(|shell, _, _, cx| {
                    if let Some(editor) = &mut shell.rules.editor {
                        editor.confirm_remove = true;
                    }
                    cx.notify();
                })),
            )
        });
        let slider = div()
            .id("rule-editor")
            .track_focus(&self.editor_focus)
            .on_key_down(cx.listener(Self::on_rule_key))
            .absolute()
            .top_0()
            .right(self.editor_inset())
            .bottom_0()
            .w(px(WIDTH))
            .occlude()
            .flex()
            .flex_col()
            .rounded_l(px(24.)).overflow_hidden()
            .bg(rgb(theme::SIDEBAR))
            .border_l_1()
            .border_color(rgb(theme::TITLE_BAR))
            .shadow_lg()
            .child(header)
            .child(div().id("rule-body").flex_1().overflow_y_scroll().p(px(12.)).child(match editor.wizard {
                Some(step) => self.render_wizard_step(step, window, cx),
                None => form,
            }))
            .children(footer);
        let confirm = editor.confirm_remove.then(|| self.remove_rule_dialog(id, cx));
        Some(div().absolute().inset_0().child(slider).children(confirm).into_any_element())
    }

    /// "Remove Port Forwarding rule", as in the legacy confirmation.
    fn remove_rule_dialog(&self, id: u64, cx: &mut Context<Self>) -> Stateful<Div> {
        let close = dialog::close_button("rule-remove-close").on_click(cx.listener(|shell, _, _, cx| {
            if let Some(editor) = &mut shell.rules.editor {
                editor.confirm_remove = false;
            }
            shell.rules.menu = None;
            cx.notify();
        }));
        dialog::backdrop(dialog::card(tr("Remove Port Forwarding rule"), false, close, dialog::text(tr("Are you sure you want to delete this rule?")), vec![
            dialog::button("rule-remove-confirm", tr("Remove"), Kind::Error, false)
                .on_click(cx.listener(move |shell, _, _, cx| shell.remove_rule(id, cx)))
                .into_any_element(),
        ]))
    }

    fn render_rule_card(&self, rule: &ForwardingRule, cx: &mut Context<Self>) -> Stateful<Div> {
        let id = rule.id;
        let status = self.rules.status.get(&id);
        // The tile turns green while the rule runs; the subtitle says what is going on.
        let (tile_color, subtitle) = match status {
            Some(RuleStatus::Active { port }) => (0x207869, termian_native::ui_format!("Active on {address}:{port}", "Активно на {address}:{port}", address = rule.bind_address, port = port)),
            Some(RuleStatus::Connecting(_)) => (theme::TILE_BLUE, tr("Connecting…").to_owned()),
            Some(RuleStatus::Failed(reason)) => (0x994541, reason.clone()),
            None => (theme::TILE_BLUE, if rule.is_valid() { rule.rule_text(&self.vault) } else { String::new() }),
        };
        let group = SharedString::from(format!("rule-card-{id}"));
        let edit = div()
            .id(SharedString::from(format!("rule-edit-{id}")))
            .size(px(28.))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(12.))
            .invisible()
            .group_hover(group.clone(), |s| s.visible())
            .hover(super::pointer::hover)
            .child(super::hosts::colored_icon("edit", 12.))
            .on_click(cx.listener(move |shell, _, window, cx| {
                cx.stop_propagation();
                shell.edit_rule(id, window, cx);
            }));
        let flag = rule.host.and_then(|id| self.vault.host(id)).and_then(|h| self.countries.get(&h.address));
        entity_card(format!("rule-{id}").into(), super::hosts::flag_tile(tile("port_forwarding", tile_color), flag, 40.), rule.title(&self.vault), subtitle)
            .group(group)
            .child(edit)
            .on_click(cx.listener(move |shell, _, window, cx| shell.toggle_rule(id, window, cx)))
            .on_mouse_down(MouseButton::Right, cx.listener(move |shell, event: &gpui::MouseDownEvent, _, cx| {
                shell.rules.menu = Some((id, event.position, false));
                cx.notify();
            }))
    }

    pub fn render_port_forwarding(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        // A split button, as legacy: the arrow chooses Local, Remote or Dynamic.
        let main = tool_button("new-forwarding", "port_forwarding", tr("NEW FORWARDING"))
            .rounded_r_none()
            .on_click(cx.listener(|shell, _, window, cx| shell.new_rule(window, cx)));
        let split = self.list_menu_button(
            super::listing::MenuKind::NewForwarding,
            Some(main),
            super::hosts::split_arrow("new-forwarding-menu"),
            cx,
        ).id("new-forwarding-split");
        let toolbar = vec![split];
        let controls = self.listing_controls("portForwarding", true, false, window, cx);
        if self.vault.rules.is_empty() {
            return page(
                "forwarding-scroll",
                toolbar,
                controls,
                empty_state("port_forwarding", tr("Set up port forwarding"), tr("Save port forwarding to access databases, web apps, and other services.")),
            );
        }
        let body = div()
            .child(super::hosts::section_title(tr("Port Forwarding")))
            .child(self.cards("portForwarding").children(self.listed("portForwarding", &self.vault.rules, |r| r.label.as_str(), |r| r.id).into_iter().map(|rule| self.render_rule_card(rule, cx))));
        page("forwarding-scroll", toolbar, controls, body)
    }

    /// The slider, the rule menu and a rule's connection screen.
    pub fn render_forwarding_overlay(&self, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        if let Some(id) = self.rules.login {
            if let (Some(RuleStatus::Connecting(login)), Some(rule)) = (self.rules.status.get(&id), self.vault.rule(id)) {
                let host = rule.host.and_then(|h| self.vault.host(h)).filter(|h| h.settings.desktop.is_none());
                let target = LoginTarget {
                    label: host.map(|h| h.display_label()).unwrap_or(""),
                    subtitle: format!("SSH {}", host.map(|h| h.destination()).unwrap_or_default()),
                    os: host.and_then(|h| h.os.as_deref()),
                    flag: host.and_then(|h| self.countries.get(&h.address)),
                    identities: &[],
                };
                let actions = LoginActions {
                    answer: |shell: &mut Shell, answer, _, cx| {
                        shell.forward_answer(answer);
                        cx.notify();
                    },
                    close: |shell: &mut Shell, _, cx| {
                        if let Some(id) = shell.rules.login {
                            shell.stop_rule(id);
                        }
                        cx.notify();
                    },
                    retry: |shell: &mut Shell, window, cx| {
                        if let Some(id) = shell.rules.login.take() {
                            shell.stop_rule(id);
                            shell.toggle_rule(id, window, cx);
                        }
                    },
                    toggle_logs: |shell: &mut Shell, cx| {
                        if let Some(Some(RuleStatus::Connecting(login))) = shell.rules.login.map(|id| shell.rules.status.get_mut(&id)) {
                            login.show_logs = !login.show_logs;
                        }
                        cx.notify();
                    },
                    key: |shell: &mut Shell, event, _, cx| {
                        let Some(id) = shell.rules.login else { return };
                        let Some(RuleStatus::Connecting(login)) = shell.rules.status.get_mut(&id) else { return };
                        if let Some(answer) = login_view::edit(login, event, cx) {
                            if let Some(answer) = answer {
                                shell.forward_answer(answer);
                            }
                            cx.stop_propagation();
                            cx.notify();
                        }
                    },
                    submit: |shell: &mut Shell, _, cx| {
                        let Some(id) = shell.rules.login else { return };
                        if let Some(RuleStatus::Connecting(login)) = shell.rules.status.get_mut(&id) {
                            if let Some(answer) = login.take_text_answer() {
                                shell.forward_answer(answer);
                            }
                        }
                        cx.notify();
                    },
                    edit_host: None,
                    verbose: None,
                    openssh: None,
                    continue_save: None,
                    ui: None,
                };
                let screen = login_view::render(target, login, &self.forward_focus, window, &actions, cx);
                return Some(div().id("forward-login").absolute().inset_0().occlude().child(screen).into_any_element());
            }
        }
        if let Some((id, position, confirm)) = self.rules.menu {
            if confirm {
                return Some(self.remove_rule_dialog(id, cx).into_any_element());
            }
            let running = self.rules.running.contains_key(&id);
            let items = menu_panel("rule-menu")
                .child(menu_row("rule-menu-toggle".into(), if running { tr("Stop") } else { tr("Start") }, false, false).on_click(cx.listener(move |shell, _, window, cx| {
                    shell.rules.menu = None;
                    shell.toggle_rule(id, window, cx);
                })))
                .child(menu_row("rule-menu-edit".into(), tr("Edit"), false, false).on_click(cx.listener(move |shell, _, window, cx| shell.edit_rule(id, window, cx))))
                .child(menu_row("rule-menu-remove".into(), tr("Remove"), true, false).on_click(cx.listener(|shell, _, _, cx| {
                    if let Some(menu) = &mut shell.rules.menu {
                        menu.2 = true;
                    }
                    cx.notify();
                })));
            return Some(
                div()
                    .id("rule-menu-dismiss")
                    .absolute()
                    .inset_0()
                    .occlude()
                    .on_mouse_down(MouseButton::Left, cx.listener(|shell, _, _, cx| {
                        shell.rules.menu = None;
                        cx.notify();
                    }))
                    .child(div().absolute().left(position.x).top(position.y).child(items))
                    .into_any_element(),
            );
        }
        self.render_rule_editor(window, cx)
    }
}
