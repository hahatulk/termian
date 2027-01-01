use super::*;
use crate::{terminal_macro, workspace_template::Target};

impl App {
    pub(super) fn allocate_tab(&mut self) {
        if let Some(tab) = self.selected.and_then(|id| self.desktops.get_mut(&id)) {
            tab.remote.release();
        }
        self.next_tab += 1;
        self.order.push(self.next_tab);
    }

    pub(super) fn finish_restore(&mut self) {
        if let Some((id, _)) = self.restore.take() {
            self.close_tab(id);
        }
    }

    pub(super) fn hide_tab(&mut self, id: u64) -> Value {
        self.finish_restore();
        let live = self.sessions.get(&id).is_some_and(|c| {
            c.ready && c.tcp.is_none() && c.session.is_some() && c.source != Some(Target::Local)
        });
        if live {
            self.restore = Some((id, std::time::Instant::now()));
            self.deselect(id);
        } else {
            self.close_tab(id);
        }
        self.redraw_panes();
        let mut result = self.tab_state();
        if live {
            result["restore"] = json!(id.to_string());
        }
        result
    }

    pub(super) fn tab_action(&mut self, id: u64, args: &Value) -> Result<Value, String> {
        if !self.order.contains(&id) {
            return Err("Terminal tab not found.".into());
        }
        match text(args, "action") {
            "restore" => {
                if self
                    .restore
                    .is_some_and(|(closed, at)| closed == id && at.elapsed().as_secs() < 3)
                {
                    self.restore = None;
                    return self.select(id);
                }
                return Err("Nothing to undo.".into());
            }
            "expire" => {
                if self.restore.is_some_and(|(closed, _)| closed == id) {
                    self.finish_restore();
                }
                return Ok(json!({}));
            }
            "pin" => {
                if !self.pinned.remove(&id) {
                    self.pinned.insert(id);
                }
                self.order.sort_by_key(|id| !self.pinned.contains(id));
            }
            "left" | "right" => {
                let i = self
                    .order
                    .iter()
                    .position(|v| *v == id)
                    .ok_or("Disconnected")?;
                let j = if text(args, "action") == "left" {
                    i.saturating_sub(1)
                } else {
                    (i + 1).min(self.order.len() - 1)
                };
                if self.pinned.contains(&id) == self.pinned.contains(&self.order[j]) {
                    self.order.swap(i, j);
                }
            }
            "rename" => {
                let title = text(args, "title").trim();
                if title.is_empty() {
                    return Err("Enter a name.".into());
                }
                if let Some(c) = self.sessions.get_mut(&id) {
                    c.title = title.into();
                }
                if let Some(d) = self.desktops.get_mut(&id) {
                    d.remote.title = title.into();
                }
            }
            "duplicate" | "reconnect" => {
                if let Some(tab) = self.desktops.get(&id) {
                    let host = tab.remote.host.ok_or("Host not found.")?;
                    let result = self.open_desktop(Some(host), args)?;
                    if text(args, "action") != "reconnect" || result.get("credentials").is_some() {
                        return Ok(result);
                    }
                    self.close_tab(id);
                    return Ok(self.tab_state());
                }
                let c = self.sessions.get(&id).ok_or("Disconnected")?;
                let reconnect = text(args, "action") == "reconnect";
                let tmux = c.ssh.as_ref().and_then(|t| t.options.tmux.clone());
                if let Some((host, port, telnet)) = c.tcp.clone() {
                    self.tcp_terminal(host, port, telnet)?;
                } else if let Some(quick) = c.ssh.clone().filter(|_| c.source.is_none()) {
                    self.quick_terminal(quick, None)?;
                } else {
                    match c.source {
                        Some(Target::Local) => self.local()?,
                        Some(Target::Host(host)) => {
                            self.connect_ssh(host, None, tmux.filter(|_| reconnect))?
                        }
                        None => return Err("Disconnected".into()),
                    };
                }
                if reconnect {
                    self.close_tab(id);
                }
            }
            "others" => {
                for other in self.order.clone() {
                    if other != id && !self.pinned.contains(&other) {
                        self.close_tab(other);
                    }
                }
                return self.select(id);
            }
            _ => return Err("Unknown tab action.".into()),
        }
        self.redraw_panes();
        Ok(self.tab_state())
    }

    pub(super) fn panel(&mut self, id: u64, args: &Value) -> Result<Value, String> {
        if self.selected != Some(id) {
            return Err("Select a terminal.".into());
        }
        let c = self.sessions.get_mut(&id).ok_or("Disconnected")?;
        let host = match c.source {
            Some(Target::Host(id)) => Some(id),
            _ => None,
        };
        let session = c
            .session
            .as_ref()
            .filter(|_| c.ready)
            .ok_or("Disconnected")?;
        let action = text(args, "action");
        match action {
            "integrate" if c.tcp.is_none() && !c.screen.alt_screen() => {
                c.assistant.integrate(
                    session,
                    c.screen.bracketed_paste(),
                    c.source == Some(Target::Local),
                );
            }
            "quick" => {
                let index = args["slot"].as_u64().ok_or("Invalid slot.")? as usize;
                let snippet = vault::optional_id(args, "snippet")?;
                if snippet.is_some_and(|id| self.vault.snippet(id).is_none()) {
                    return Err("Snippet not found.".into());
                }
                let mut v = self.vault.clone();
                *v.quick_actions.get_mut(index).ok_or("Invalid slot.")? = snippet;
                self.save(v)?;
                return Ok(json!({}));
            }
            "copy" => {
                let n = args["count"].as_u64().unwrap_or(1).min(10) as usize;
                return Ok(
                    json!({"text":c.assistant.outputs.iter().rev().take(n).rev().cloned().collect::<Vec<_>>().join("\n")}),
                );
            }
            "record" | "stop" | "load" | "play" => {
                let endpoint = c
                    .ssh
                    .as_ref()
                    .filter(|_| c.source.is_none())
                    .map(|t| (t.host.as_str(), t.port, t.username.as_deref()));
                let archive = terminal_macro::Archive::new(
                    &self.store,
                    self.vaults.selected(),
                    host,
                    endpoint,
                );
                match action {
                    "record" if c.assistant.integrated => c.assistant.recording = Some(Vec::new()),
                    "stop" => {
                        if let Some(commands) = &c.assistant.recording {
                            if !commands.is_empty() {
                                archive.save(commands)?;
                            }
                        }
                        c.assistant.recording = None;
                    }
                    "load" => return Ok(json!({"commands":archive.load()?})),
                    "play" if c.assistant.prompt && !c.screen.alt_screen() => {
                        let commands = archive.load()?;
                        if json!(commands) != args["commands"] || commands.is_empty() {
                            return Err("Invalid terminal macro.".into());
                        }
                        c.assistant.replay = commands.into();
                        c.assistant.advance_macro(session);
                    }
                    _ => return Err("Press Enter at an empty shell prompt.".into()),
                }
            }
            "cancel" => c.assistant.replay.clear(),
            "complete" => {
                let typed = c.assistant.line.text().ok_or("Select a terminal.")?;
                let candidates = crate::autocomplete::Candidates::for_host(&self.vault, host);
                let choices = candidates.matching(typed, c.screen.bracketed_paste());
                if !c.screen.alt_screen() && self.vault.terminal.autocomplete {
                    if let Some(item) = choices.iter().find(|s| s.text == text(args, "value")) {
                        let rest = item.rest(typed);
                        session.write(&terminal::paste_bytes(rest, c.screen.bracketed_paste()));
                        c.assistant.line.insert(rest);
                    }
                }
            }
            "output" => {
                let (sent, received) = session.traffic();
                return Ok(
                    json!({"sent":sent,"received":received,"outputs":c.assistant.outputs.len(),
                        "integration":c.assistant.integrated,"recording":c.assistant.recording.is_some(),
                        "replaying":!c.assistant.replay.is_empty(),"tcp":c.tcp.is_some(),
                        "quick":self.vault.quick_actions.map(|id|id.map(|v|v.to_string())),
                        "snippets":self.vault.snippets.iter().map(|s|json!({"id":s.id.to_string(),"label":s.display_label(),"script":s.script})).collect::<Vec<_>>(),
                        "commands":self.vault.shell_history.iter().filter(|s|s.host==host).map(|s|&s.script).collect::<Vec<_>>()
                    }),
                );
            }
            _ => return Err("Disconnected".into()),
        }
        Ok(json!({}))
    }

    pub(super) fn suggestions(&self) -> Value {
        if !self.vault.terminal.autocomplete {
            return json!([]);
        }
        let Some(c) = self
            .selected
            .and_then(|id| self.sessions.get(&id))
            .filter(|c| c.ready && !c.screen.alt_screen())
        else {
            return json!([]);
        };
        let Some(typed) = c.assistant.line.text().filter(|t| !t.trim().is_empty()) else {
            return json!([]);
        };
        let host = match c.source {
            Some(Target::Host(id)) => Some(id),
            _ => None,
        };
        let items = crate::autocomplete::Candidates::for_host(&self.vault, host)
            .matching(typed, c.screen.bracketed_paste());
        json!(items.iter().map(|s| &s.text).collect::<Vec<_>>())
    }
}
