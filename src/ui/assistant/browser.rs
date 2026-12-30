use super::{dialog, masked_question, tr, Field, Kind, Shell};
use crate::ui::{pointer::PointerFeedback, sftp::entry_icon};
use gpui::{div, prelude::*, px, rgb, Context, Div};
use termian_native::{
    files::{self, Entry},
    theme,
};
use uuid::Uuid;

const PAGE: usize = 12;

pub(super) struct Folder {
    id: Uuid,
    path: String,
    entries: Vec<Entry>,
    page: usize,
}

enum Action {
    Open(String),
    Attach(String),
    Page(usize),
    AddNames,
}

impl Folder {
    fn visible(&self) -> &[Entry] {
        &self.entries[self.page * PAGE..self.entries.len().min((self.page + 1) * PAGE)]
    }

    fn names(&self) -> String {
        let pages = self.entries.len().div_ceil(PAGE).max(1);
        let mut text = format!(
            "{}: {} ({}/{})",
            tr("Server folder"),
            self.path,
            self.page + 1,
            pages
        );
        for entry in self.visible() {
            text.push('\n');
            text.push_str(&entry.name);
            if entry.is_dir {
                text.push('/');
            }
        }
        text
    }

    pub(super) fn render(&self, chrome: theme::Chrome, cx: &Context<Shell>) -> Div {
        let id = self.id;
        let button =
            |key: &str, label: &'static str, action: Action| {
                dialog::button(key, tr(label), Kind::Regular, false).on_click(cx.listener(
                    move |shell, _, window, cx| shell.folder_action(id, &action, window, cx),
                ))
            };
        let mut nav = div().flex().flex_wrap().gap_1();
        if let Some(parent) = files::parent(&self.path) {
            nav = nav.child(button("folder-up", "Parent folder", Action::Open(parent)));
        }
        nav = nav.child(button(
            "folder-refresh",
            "Refresh",
            Action::Open(self.path.clone()),
        ));
        let mut rows = div()
            .id(gpui::SharedString::from(format!(
                "server-folder-{}",
                self.id
            )))
            .flex()
            .flex_col()
            .max_h(px(210.))
            .p(px(2.)).overflow_y_scroll();
        if self.entries.is_empty() {
            rows = rows.child(div().p_2().text_xs().child(tr("Folder is empty")));
        }
        for (i, entry) in self.visible().iter().enumerate() {
            let path = files::join(&self.path, &entry.name);
            let action = if entry.is_dir {
                Action::Open(path)
            } else {
                Action::Attach(path)
            };
            rows = rows.child(
                div()
                    .id(("server-entry", i))
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap_2()
                    .p_1()
                    .rounded_md()
                    .surface_feedback(chrome.input)
                    .child(entry_icon(entry))
                    .child(div().flex_1().min_w_0().child(entry.name.clone()))
                    .when(!entry.is_dir, |d| {
                        d.child(
                            div()
                                .text_xs()
                                .text_color(rgb(theme::TEXT_MUTED))
                                .child(entry.size_label()),
                        )
                    })
                    .on_click(cx.listener(move |shell, _, window, cx| {
                        shell.folder_action(id, &action, window, cx)
                    })),
            );
        }
        let mut pages = div().flex().flex_wrap().gap_1();
        if self.page > 0 {
            pages = pages.child(button(
                "folder-prev",
                "Previous page",
                Action::Page(self.page - 1),
            ));
        }
        if (self.page + 1) * PAGE < self.entries.len() {
            pages = pages.child(button(
                "folder-next",
                "Next page",
                Action::Page(self.page + 1),
            ));
        }
        div()
            .flex_none()
            .flex()
            .flex_col()
            .gap_1()
            .rounded_md()
            .p_2()
            .bg(rgb(chrome.input))
            .child(div().text_xs().child(format!(
                "{}  ({}/{})",
                self.path,
                self.page + 1,
                self.entries.len().div_ceil(PAGE).max(1)
            )))
            .child(nav)
            .child(rows)
            .child(pages)
            .child(button(
                "folder-names",
                "Add this page to message",
                Action::AddNames,
            ))
    }
}

impl Shell {
    pub(super) fn browse_server(&mut self, path: Option<String>, cx: &mut Context<Self>) {
        let Some(view) = self.active_terminal() else {
            return;
        };
        let v = view.read(cx);
        let a = &v.assistant;
        if !a.enabled || a.reading.is_some() || a.request.is_some() {
            return;
        }
        let Some(session) = v.assistant_ssh() else {
            return;
        };
        let result = session.browse(path);
        let id = Uuid::new_v4();
        view.update(cx, |v, _| {
            v.assistant.chat.files_open = true;
            v.assistant.reading = Some(id);
            v.assistant.chat.error = None;
        });
        let view = view.downgrade();
        cx.spawn(async move |this, cx| {
            let result = result
                .await
                .unwrap_or_else(|_| Err(tr("SFTP is not connected.").into()));
            let _ = this.update(cx, |_, cx| {
                let _ = view.update(cx, |v, _| {
                    let a = &mut v.assistant;
                    if a.reading != Some(id) {
                        return;
                    }
                    a.reading = None;
                    match result {
                        Ok((path, entries)) => {
                            a.chat.folder = Some(Folder {
                                id,
                                path,
                                entries,
                                page: 0,
                            });
                            a.chat.scroll.scroll_to_bottom();
                        }
                        Err(e) => a.chat.error = Some(e),
                    }
                });
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn folder_action(
        &mut self,
        id: Uuid,
        action: &Action,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) {
        let Some(view) = self.active_terminal() else {
            return;
        };
        let a = &view.read(cx).assistant;
        if !a.chat.files_open
            || a.reading.is_some()
            || a.request.is_some()
            || !a.chat.folder.as_ref().is_some_and(|f| f.id == id)
        {
            return;
        }
        match action {
            Action::Open(path) => self.browse_server(Some(path.clone()), cx),
            Action::Attach(path) => {
                view.update(cx, |v, _| v.assistant.chat.remote_path = path.clone());
                self.attach_file(true, cx);
            }
            Action::Page(page) => view.update(cx, |v, _| {
                let folder = v.assistant.chat.folder.as_mut().unwrap();
                folder.page = *page;
                folder.id = Uuid::new_v4();
            }),
            Action::AddNames => {
                view.update(cx, |v, _| {
                    let a = &mut v.assistant;
                    let names = a.chat.folder.as_ref().unwrap().names();
                    if !a.chat.question.is_empty() {
                        a.chat.question.push('\n');
                    }
                    a.chat.question.push_str(&masked_question(&names, &a.token));
                    a.field = Field::Question;
                    a.chat.files_open = false;
                    a.chat.preview = true;
                    a.chat.scroll.scroll_to_bottom();
                });
                window.focus(&self.panel_focus);
            }
        }
        cx.notify();
    }
}
