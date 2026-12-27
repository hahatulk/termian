use super::{format, send, Message};
use eframe::egui::{
    self,
    text::{CCursor, CCursorRange, LayoutJob},
    Color32, Context, FontId, Id, Key, Modifiers, TextEdit, TextFormat,
};
use regex::RegexBuilder;
use std::{ops::Range, path::Path, sync::mpsc::Receiver};
use termian_native::editor_file::{digest, Access, Request, LIMIT};
use two_face::{
    re_exports::syntect::{
        easy::HighlightLines, highlighting::Theme, parsing::SyntaxSet, util::LinesWithEndings,
    },
    syntax, theme,
};

#[derive(Clone, Copy)]
enum Operation {
    Read(Access),
    Save(Access),
}

const REMOTE_ACCESS: [(Access, &str); 3] = [
    (Access::User, "SSH user"),
    (Access::Sudo, "sudo"),
    (Access::Doas, "doas"),
];

pub struct Editor {
    path: String,
    remote: Option<String>,
    replies: Receiver<Message>,
    text: String,
    saved: Option<String>,
    hash: String,
    crlf: bool,
    bom: bool,
    access: Access,
    pending: Option<Operation>,
    reload: Option<Access>,
    locked: bool,
    status: String,
    find_open: bool,
    query: String,
    replacement: String,
    regex: bool,
    case: bool,
    word: bool,
    position: usize,
    selection: Option<Range<usize>>,
    jump: Option<Range<usize>>,
    closing: bool,
    discard: bool,
    syntax: SyntaxSet,
    theme: Theme,
    layout: Option<LayoutJob>,
}

impl Editor {
    pub fn new(path: String, remote: Option<String>, replies: Receiver<Message>) -> Self {
        let mut editor = Self {
            path,
            remote,
            replies,
            text: String::new(),
            saved: None,
            hash: String::new(),
            crlf: false,
            bom: false,
            access: Access::User,
            pending: None,
            reload: None,
            locked: false,
            status: String::new(),
            find_open: false,
            query: String::new(),
            replacement: String::new(),
            regex: false,
            case: false,
            word: false,
            position: 0,
            selection: None,
            jump: None,
            closing: false,
            discard: false,
            syntax: syntax::extra_newlines(),
            theme: theme::extra()
                .get(theme::EmbeddedThemeName::TwoDark)
                .clone(),
            layout: None,
        };
        editor.request(Operation::Read(Access::User));
        editor
    }

    fn encoded(&self) -> String {
        let mut text = if self.crlf {
            self.text.replace('\n', "\r\n")
        } else {
            self.text.clone()
        };
        if self.bom {
            text.insert(0, '\u{feff}');
        }
        text
    }

    fn can_edit(&self) -> bool {
        self.pending.is_none() && self.reload.is_none() && !self.closing
    }

    fn dirty(&self) -> bool {
        self.saved.as_ref().is_some_and(|text| text != &self.text)
    }

    fn reload(&mut self, access: Access) {
        if self.dirty() {
            self.reload = Some(access);
        } else {
            self.request(Operation::Read(access));
        }
    }

    fn request(&mut self, operation: Operation) {
        if self.pending.is_some() || self.locked {
            return;
        }
        let (access, save, status) = match operation {
            Operation::Read(access) => (access, None, "Reading file…"),
            Operation::Save(access) if self.saved.is_some() => {
                let text = self.encoded();
                if text.len() > LIMIT {
                    self.status = "File exceeds 1 MiB.".into();
                    return;
                }
                (access, Some((self.hash.clone(), text)), "Saving file…")
            }
            Operation::Save(_) => return,
        };
        match send(&mut std::io::stdout().lock(), &Request { access, save }) {
            Ok(()) => {
                self.pending = Some(operation);
                self.status = status.into();
            }
            Err(e) => self.status = e.to_string(),
        }
    }

    fn replies(&mut self, ctx: &Context) {
        while let Ok(msg) = self.replies.try_recv() {
            match msg {
                Message::Lock(value) => self.locked = value,
                Message::Reply(result) => match (self.pending.take(), result) {
                    (_, Err(e)) => self.status = e,
                    (Some(Operation::Read(access)), Ok(Some(raw))) => {
                        self.hash = digest(&raw);
                        self.bom = raw.starts_with('\u{feff}');
                        let raw = raw.strip_prefix('\u{feff}').unwrap_or(&raw);
                        self.crlf = raw.contains("\r\n")
                            && raw.matches('\n').count() == raw.matches("\r\n").count();
                        self.text = if self.crlf {
                            raw.replace("\r\n", "\n")
                        } else {
                            raw.into()
                        };
                        self.saved = Some(self.text.clone());
                        self.access = access;
                        self.position = 0;
                        self.selection = None;
                        self.jump = None;
                        self.layout = None;
                        TextEdit::store_state(ctx, Id::new("document"), Default::default());
                        self.status.clear();
                    }
                    (Some(Operation::Save(access)), Ok(None)) => {
                        self.hash = digest(&self.encoded());
                        self.saved = Some(self.text.clone());
                        self.access = access;
                        self.status = "Saved".into();
                    }
                    _ => self.status = "Unexpected file response.".into(),
                },
            }
        }
    }

    fn record(&self, ctx: &Context) {
        let id = Id::new("document");
        let mut state = TextEdit::load_state(ctx, id).unwrap_or_default();
        let mut history = state.undoer();
        history.add_undo(&(
            state.cursor.char_range().unwrap_or_default(),
            self.text.clone(),
        ));
        state.set_undoer(history);
        state.store(ctx, id);
    }

    fn history(&mut self, ctx: &Context, undo: bool) {
        let id = Id::new("document");
        let Some(mut state) = TextEdit::load_state(ctx, id) else {
            return;
        };
        let current = (
            state.cursor.char_range().unwrap_or_default(),
            self.text.clone(),
        );
        let mut history = state.undoer();
        if let Some((cursor, text)) = if undo {
            history.undo(&current)
        } else {
            history.redo(&current)
        } {
            self.text = text.clone();
            state.cursor.set_char_range(Some(*cursor));
            self.selection = None;
            self.position = 0;
            self.jump = None;
        }
        state.set_undoer(history);
        state.store(ctx, id);
    }

    fn replace_text(&mut self, ctx: &Context, text: String) -> Result<(), String> {
        if text.len() > LIMIT {
            return Err("Result exceeds 1 MiB.".into());
        }
        self.record(ctx);
        self.text = text;
        self.record(ctx);
        self.selection = None;
        self.status.clear();
        Ok(())
    }

    fn search(&mut self, ctx: &Context, replace: bool, all: bool) -> Result<(), String> {
        if self.query.is_empty() {
            return Err("Enter a search term.".into());
        }
        let mut pat = if self.regex {
            self.query.clone()
        } else {
            regex::escape(&self.query)
        };
        if self.word {
            pat = format!(r"\b(?:{pat})\b");
        }
        let re = RegexBuilder::new(&pat)
            .case_insensitive(!self.case)
            .multi_line(true)
            .build()
            .map_err(|e| e.to_string())?;
        let mut out = String::new();
        let mut previous = 0;
        let mut count = 0;
        if replace {
            for caps in re.captures_iter(&self.text) {
                let m = caps.get(0).unwrap();
                if !all && self.selection.as_ref() != Some(&m.range()) {
                    continue;
                }
                out.push_str(&self.text[previous..m.start()]);
                if self.regex {
                    let references = self.replacement.bytes().filter(|b| *b == b'$').count();
                    if out.len() + self.replacement.len() + references.saturating_mul(m.len())
                        > LIMIT
                    {
                        return Err("Replacement exceeds 1 MiB.".into());
                    }
                    caps.expand(&self.replacement, &mut out);
                } else {
                    out.push_str(&self.replacement);
                }
                if out.len() > LIMIT {
                    return Err("Result exceeds 1 MiB.".into());
                }
                previous = m.end();
                count += 1;
                if !all {
                    self.position = out.len()
                        + if m.is_empty() {
                            self.text[m.end()..]
                                .chars()
                                .next()
                                .map_or(1, char::len_utf8)
                        } else {
                            0
                        };
                    break;
                }
            }
            if count != 0 {
                out.push_str(&self.text[previous..]);
                self.replace_text(ctx, out)?;
                if all {
                    self.status = format!("Replaced {count} matches.");
                    self.position = 0;
                    return Ok(());
                }
            }
        }
        let m = re
            .find_iter(&self.text)
            .find(|m| m.start() >= self.position)
            .or_else(|| re.find(&self.text));
        let Some(m) = m else {
            self.selection = None;
            self.status = if count == 0 {
                "No matches.".into()
            } else {
                "Replaced.".into()
            };
            return Ok(());
        };
        self.position = if m.is_empty() {
            m.end()
                + self.text[m.end()..]
                    .chars()
                    .next()
                    .map_or(1, char::len_utf8)
        } else {
            m.end()
        };
        self.selection = Some(m.range());
        self.jump = Some(m.range());
        self.status.clear();
        Ok(())
    }

    fn find(&mut self, ctx: &Context) {
        let mut open = self.find_open;
        egui::Window::new("Find & Replace")
            .open(&mut open)
            .resizable(false)
            .show(ctx, |ui| {
                let mut changed = ui
                    .add(
                        TextEdit::singleline(&mut self.query)
                            .hint_text("Find")
                            .char_limit(1024),
                    )
                    .changed();
                ui.add(
                    TextEdit::singleline(&mut self.replacement)
                        .hint_text("Replace with")
                        .char_limit(1024),
                );
                ui.horizontal(|ui| {
                    changed |= ui.checkbox(&mut self.regex, "Regex").changed();
                    changed |= ui.checkbox(&mut self.case, "Match case").changed();
                    changed |= ui.checkbox(&mut self.word, "Whole word").changed();
                });
                if changed {
                    self.selection = None;
                    self.position = 0;
                }
                ui.horizontal(|ui| {
                    for (label, replace, all) in [
                        ("Find next", false, false),
                        ("Replace", true, false),
                        ("Replace all", true, true),
                    ] {
                        if ui.button(label).clicked() {
                            if let Err(e) = self.search(ctx, replace, all) {
                                self.status = e;
                            }
                        }
                    }
                });
            });
        self.find_open = open;
    }
}

impl eframe::App for Editor {
    fn update(&mut self, ctx: &Context, _: &mut eframe::Frame) {
        self.replies(ctx);
        let dirty = self.dirty();
        if !self.discard
            && (dirty || self.pending.is_some())
            && ctx.input(|i| i.viewport().close_requested())
        {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.reload = None;
            self.closing = true;
        }
        if self.locked {
            egui::CentralPanel::default().show(ctx, |ui| ui.label("Unlock Termian to continue."));
            return;
        }
        let loaded = self.saved.is_some();
        if loaded && self.can_edit() && ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::F))
        {
            self.find_open = true;
        }
        if loaded && self.can_edit() && ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::S))
        {
            self.request(Operation::Save(self.access));
        }
        egui::TopBottomPanel::top("tools").show(ctx, |ui| {
            if let Some(host) = &self.remote {
                ui.label(host);
            }
            ui.label(&self.path);
            ui.horizontal_wrapped(|ui| {
                if loaded || self.remote.is_none() {
                    let label = match (loaded, self.access) {
                        (false, _) => "Read",
                        (true, Access::User) => "Save",
                        (true, Access::Sudo) => "Save with sudo",
                        (true, Access::Doas) => "Save with doas",
                    };
                    if ui
                        .add_enabled(self.can_edit(), egui::Button::new(label))
                        .clicked()
                    {
                        self.request(if loaded {
                            Operation::Save(self.access)
                        } else {
                            Operation::Read(Access::User)
                        });
                    }
                }
                if self.remote.is_some() {
                    ui.add_enabled_ui(self.can_edit(), |ui| {
                        ui.menu_button(if loaded { "Reload using" } else { "Read using" }, |ui| {
                            for (access, label) in REMOTE_ACCESS {
                                if ui.button(label).clicked() {
                                    ui.close_menu();
                                    self.reload(access);
                                }
                            }
                            ui.label("sudo and doas use the host's absolute path.");
                        });
                        if loaded {
                            ui.menu_button("Save using", |ui| {
                                for (access, label) in REMOTE_ACCESS {
                                    if access != self.access && ui.button(label).clicked() {
                                        ui.close_menu();
                                        self.request(Operation::Save(access));
                                    }
                                }
                                ui.label("sudo and doas use the host's absolute path.");
                            });
                        }
                    });
                }
                let active = loaded && self.can_edit();
                if ui.add_enabled(active, egui::Button::new("Undo")).clicked() {
                    self.history(ctx, true);
                }
                if ui.add_enabled(active, egui::Button::new("Redo")).clicked() {
                    self.history(ctx, false);
                }
                if ui
                    .add_enabled(active, egui::Button::new("Find & Replace"))
                    .clicked()
                {
                    self.find_open = true;
                }
                for (name, json) in [("Format JSON", true), ("Format XML", false)] {
                    if ui.add_enabled(active, egui::Button::new(name)).clicked() {
                        let formatted = if json {
                            format::json(&self.text)
                        } else {
                            format::xml(&self.text)
                        };
                        match formatted.and_then(|mut s| {
                            if json && self.text.ends_with('\n') {
                                s.push('\n');
                            }
                            self.replace_text(ctx, s)
                        }) {
                            Ok(()) => {}
                            Err(e) => self.status = e,
                        }
                    }
                }
            });
            if dirty {
                ui.label("Unsaved changes");
            }
            ui.label(&self.status);
        });
        if self.find_open && loaded && self.can_edit() {
            self.find(ctx);
        }
        let interactive = self.can_edit();
        egui::CentralPanel::default().show(ctx, |ui| {
            if !loaded {
                return;
            }
            let path = Path::new(&self.path);
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            let ext = path.extension().and_then(|n| n.to_str()).unwrap_or("");
            let mut layouter = |ui: &egui::Ui, text: &str, width: f32| {
                if self.layout.as_ref().is_none_or(|job| job.text != text) {
                    let syntax = self
                        .syntax
                        .find_syntax_by_extension(name)
                        .or_else(|| self.syntax.find_syntax_by_extension(ext))
                        .or_else(|| {
                            text.lines()
                                .next()
                                .and_then(|line| self.syntax.find_syntax_by_first_line(line))
                        })
                        .unwrap_or_else(|| self.syntax.find_syntax_plain_text());
                    let mut high = HighlightLines::new(syntax, &self.theme);
                    let mut job = LayoutJob::default();
                    for line in LinesWithEndings::from(text) {
                        let style = |color| TextFormat {
                            font_id: FontId::monospace(14.),
                            color,
                            ..Default::default()
                        };
                        match high.highlight_line(line, &self.syntax) {
                            Ok(spans) => {
                                for (s, part) in spans {
                                    let c = s.foreground;
                                    job.append(part, 0., style(Color32::from_rgb(c.r, c.g, c.b)));
                                }
                            }
                            Err(_) => job.append(line, 0., style(ui.visuals().text_color())),
                        }
                    }
                    self.layout = Some(job);
                }
                let mut job = self.layout.as_ref().unwrap().clone();
                job.wrap.max_width = width;
                ui.fonts(|fonts| fonts.layout_job(job))
            };
            egui::ScrollArea::vertical().show(ui, |ui| {
                let id = Id::new("document");
                let jump = self.jump.take().map(|r| {
                    CCursorRange::two(
                        CCursor::new(self.text[..r.start].chars().count()),
                        CCursor::new(self.text[..r.end].chars().count()),
                    )
                });
                if let Some(range) = jump {
                    let mut state = TextEdit::load_state(ctx, id).unwrap_or_default();
                    state.cursor.set_char_range(Some(range));
                    state.store(ctx, id);
                    ui.memory_mut(|m| m.request_focus(id));
                }
                let output = TextEdit::multiline(&mut self.text)
                    .code_editor()
                    .id(id)
                    .interactive(interactive)
                    .desired_width(f32::INFINITY)
                    .char_limit(LIMIT)
                    .layouter(&mut layouter)
                    .show(ui);
                if let Some(range) = jump {
                    let cursor = output.galley.from_ccursor(range.primary);
                    ui.scroll_to_rect(
                        output
                            .galley
                            .pos_from_cursor(&cursor)
                            .translate(output.galley_pos.to_vec2()),
                        Some(egui::Align::Center),
                    );
                }
                if output.response.changed() {
                    self.selection = None;
                    self.position = 0;
                }
            });
        });
        if let Some(access) = self.reload {
            egui::Window::new("Reload file?")
                .collapsible(false)
                .resizable(false)
                .show(ctx, |ui| {
                    ui.label("Reloading the file will discard unsaved changes.");
                    ui.horizontal(|ui| {
                        if ui.button("Reload").clicked() {
                            self.reload = None;
                            self.request(Operation::Read(access));
                        }
                        if ui.button("Keep editing").clicked() {
                            self.reload = None;
                        }
                    });
                });
        }
        if self.closing {
            egui::Window::new("Close editor?")
                .collapsible(false)
                .show(ctx, |ui| {
                    if self.pending.is_some() {
                        ui.label("Wait for the file operation to finish.");
                    } else if ui.button("Discard changes and close").clicked() {
                        self.discard = true;
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                    if ui.button("Keep editing").clicked() {
                        self.closing = false;
                    }
                });
        }
    }
}
