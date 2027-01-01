use super::*;
use crate::{
    ui::{assets::icon, cloud::Tooltip},
    Shell,
};
use gpui::{svg, ClickEvent, Stateful};

const MODE_WIDTH: f32 = 420.;

fn tool(id: &'static str, image: &'static str, label: &'static str, text: bool, selected: bool) -> Stateful<Div> {
    let bg = if selected { theme::SURFACE_ACTIVE } else { theme::INPUT };
    div()
        .id(id)
        .h(px(32.))
        .flex_none()
        .flex()
        .gap_2()
        .items_center()
        .justify_center()
        .rounded_full()
        .bg(rgb(bg))
        .surface_feedback(bg)
        .text_size(px(13.))
        .when(text, |d| d.px_3())
        .when(!text, |d| d.w(px(32.)))
        .child(
            svg()
                .path(icon(image))
                .size(px(16.))
                .text_color(rgb(if id == "desktop-disconnect" {
                    theme::ERROR
                } else {
                    theme::ACCENT
                })),
        )
        .when(text, |d| d.child(tr(label)))
        .tooltip(move |_, cx| cx.new(|_| Tooltip(tr(label).into())).into())
}

fn action(id: &str, text: &str, selected: bool) -> Stateful<Div> {
    button(id, text, if selected { Kind::Accent } else { Kind::Regular }, false)
        .flex_none()
        .min_h(px(32.))
        .text_size(px(13.))
        .line_height(px(18.))
        .py_1()
        .text_center()
}

fn press(
    tab: TabId,
    cx: &Context<Shell>,
    change: impl Fn(&mut DesktopTab) + 'static,
) -> Box<dyn Fn(&ClickEvent, &mut Window, &mut App)> {
    Box::new(cx.listener(move |sh, _, window, cx| {
        if sh.tabs.active().id != tab {
            return;
        }
        if let Some(d) = sh.desktops.get_mut(&tab).filter(|d| d.frame.is_some()) {
            window.focus(&d.focus);
            change(d);
            cx.notify();
        }
    }))
}

impl DesktopTab {
    pub(super) fn toolbar(&self, tab: TabId, width: f32, fullscreen: bool, cx: &Context<Shell>) -> Div {
        let wide = width >= if self.rdp { 1160. } else { 1000. };
        let menu = |id, image, label, kind| {
            tool(
                id,
                image,
                label,
                wide || width >= 920. && kind != Menu::Keyboard,
                self.menu == Some(kind),
            )
            .on_click(press(tab, cx, move |d| {
                d.set_menu((d.menu != Some(kind)).then_some(kind));
            }))
        };
        div()
            .w_full()
            .h(px(TOOLBAR))
            .flex_none()
            .flex()
            .items_center()
            .gap_2()
            .px_3()
            .bg(rgb(theme::SIDEBAR))
            .occlude()
            .child(
                tool("desktop-disconnect", "stop", "Disconnect", wide, false).on_click(cx.listener(
                    move |sh, _, window, cx| {
                        if fullscreen {
                            window.toggle_fullscreen();
                        }
                        sh.close_terminal_tab(tab, cx);
                        window.focus(&sh.root_focus);
                    },
                )),
            )
            .when(self.rdp, |bar| {
                bar.child(menu("desktop-files", "upload", "File transfer", Menu::Files))
                    .child(menu("desktop-usb", "link", "USB devices", Menu::Usb))
            })
            .child(
                tool("desktop-paste-text", "paste", "Paste text", width >= if self.rdp { 640. } else { 580. }, false)
                    .on_click(press(tab, cx, |d| {
                        if d.menu != Some(Menu::Keyboard) {
                            d.set_menu(None);
                        }
                        d.send(TabInput::PasteText);
                    })),
            )
            .child(menu("desktop-keyboard", "charset", "Keyboard", Menu::Keyboard))
            .when(width >= MODE_WIDTH, |bar| bar.child(self.input_modes(tab, cx)))
            .when(width >= 520., |bar| {
                bar.child(
                    action("desktop-alt-tab", "Alt+Tab", false)
                        .on_click(press(tab, cx, |d| d.send(TabInput::Shortcut(DesktopShortcut::AltTab)))),
                )
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_xs()
                    .text_color(rgb(theme::ERROR))
                    .when(self.controls.clipboard_failed, |d| d.child(tr("Clipboard unavailable"))),
            )
            .child(
                tool(
                    "desktop-fullscreen",
                    if fullscreen { "collapse" } else { "expand" },
                    if fullscreen { "Exit full screen" } else { "Full screen" },
                    false,
                    fullscreen,
                )
                .on_click(cx.listener(move |sh, _, window, cx| {
                    if let Some(d) = sh.desktops.get_mut(&tab) {
                        d.fullscreen(window);
                        cx.notify();
                    }
                })),
            )
    }

    pub(super) fn menu_layer(
        &self,
        tab: TabId,
        menu: Menu,
        width: f32,
        height: f32,
        cx: &Context<Shell>,
    ) -> Div {
        let (title, body) = match menu {
            Menu::Files => ("File transfer", self.files(tab, cx)),
            Menu::Usb => ("USB devices", self.devices(tab, cx)),
            Menu::Keyboard => ("On-screen keyboard", self.keyboard(tab, width, cx)),
        };
        let panel = div()
            .relative()
            .flex()
            .flex_col()
            .min_h_0()
            .w_full()
            .when(menu != Menu::Keyboard, |d| d.max_w(px(400.)))
            .rounded(px(16.))
            .bg(rgb(theme::SURFACE))
            .border_1()
            .border_color(rgb(theme::INPUT))
            .shadow_lg()
            .occlude()
            .p_3()
            .gap_2()
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .font_weight(gpui::FontWeight::BOLD)
                            .child(tr(title)),
                    )
                    .child(
                        tool("desktop-close-menu", "chat_close", "Close", false, false).on_click(press(
                            tab,
                            cx,
                            |d| d.set_menu(None),
                        )),
                    ),
            )
            .child(
                div()
                    .id(("desktop-actions", menu as usize))
                    .flex()
                    .flex_col()
                    .w_full()
                    .min_w_0()
                    .min_h_0()
                    .overflow_y_scroll()
                    .p(px(2.))
                    .child(body.w_full().min_w_0().flex_none()),
            );
        if menu == Menu::Keyboard {
            return panel.flex_none().max_h(px(height * 0.6)).overflow_hidden();
        }
        div()
            .absolute()
            .left_0()
            .right_0()
            .top(px(TOOLBAR))
            .bottom_0()
            .flex()
            .flex_col()
            .items_start()
            .p_2()
            .child(div().absolute().inset_0().occlude().on_mouse_down(
                MouseButton::Left,
                cx.listener(move |sh, _, w, cx| {
                    if let Some(d) = sh.desktops.get_mut(&tab) {
                        d.set_menu(None);
                        w.focus(&d.focus);
                        cx.notify();
                    }
                    cx.stop_propagation();
                }),
            ))
            .child(panel)
    }

    fn files(&self, tab: TabId, cx: &Context<Shell>) -> Div {
        let state = &self.controls;
        let mut body = div().flex().flex_col().gap_2();
        match state.transfer {
            Transfer::Idle | Transfer::Failed | Transfer::Unavailable => {
                body = body.child(
                    action("desktop-upload", tr("Upload file"), true)
                        .on_click(cx.listener(move |sh, _, _, cx| sh.pick_desktop_path(tab, false, cx))),
                );
                if state.transfer != Transfer::Idle {
                    let msg = if state.transfer == Transfer::Failed {
                        "Upload failed"
                    } else {
                        "File transfer is unavailable on this RDP server."
                    };
                    body = body.child(div().text_color(rgb(theme::ERROR)).child(tr(msg)));
                }
            }
            Transfer::Waiting | Transfer::Ready => {
                if state.transfer == Transfer::Ready {
                    body = body.child(tr("Open the destination folder in Windows.")).child(
                        action("desktop-paste-file", tr("Paste file"), true)
                            .on_click(press(tab, cx, |d| d.send(TabInput::PasteFile))),
                    );
                } else {
                    body = body.child(tr("Loading…"));
                }
                body = body.child(action("desktop-stop-file", tr("Stop sharing"), false).on_click(press(
                    tab,
                    cx,
                    |d| d.send(TabInput::Upload(None)),
                )));
            }
        }
        body = body.child(div().h(px(1.)).bg(rgb(theme::INPUT)).my_1());
        if let Some(name) = &state.folder {
            body = body.child(format!("{}: {name}", tr("Shared folder")));
        }
        if state.folder_pending {
            body = body.child(tr("Loading…"));
        } else {
            let label = if state.folder.is_some() {
                "Change folder"
            } else {
                "Share folder (read/write)"
            };
            body = body.child(
                action("desktop-folder", tr(label), false)
                    .on_click(cx.listener(move |sh, _, _, cx| sh.pick_desktop_path(tab, true, cx))),
            );
            if state.folder.is_some() {
                body = body.child(
                    action("desktop-stop-folder", tr("Stop sharing folder"), false)
                        .on_click(press(tab, cx, |d| d.send(TabInput::ShareFolder(None)))),
                );
            }
        }
        body.when(state.folder_failed, |d| {
            d.child(
                div()
                    .text_color(rgb(theme::ERROR))
                    .child(tr("Could not change folder sharing.")),
            )
        })
    }

    fn devices(&self, tab: TabId, cx: &Context<Shell>) -> Div {
        let mut body = div().flex().flex_col().gap_2();
        let Some(list) = &self.usb else {
            return body.child(tr("Loading…"));
        };
        if let Some(error) = &list.error {
            body = body.child(div().text_color(rgb(theme::ERROR)).child(tr(error).to_owned()));
        } else if list.items.is_empty() {
            body = body.child(tr("No USB devices available."));
        }
        if list.can_attach && !list.items.is_empty() {
            body = body.child(div().text_size(px(13.)).text_color(rgb(theme::TEXT_MUTED)).child(tr(
                "The remote computer will control the device. Unmount USB drives before connecting them.",
            )));
        }
        for (i, device) in list.items.iter().enumerate() {
            let (label, request) = if device.redirected {
                ("Disconnect", UsbRequest::Detach(device.id))
            } else {
                ("Connect", UsbRequest::Attach(device.id))
            };
            let enabled = device.redirected || list.can_attach;
            body = body.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .py_1()
                    .child(div().flex_1().min_w_0().child(device.label.clone()))
                    .child(
                        button(&format!("usb-{i}"), tr(label), Kind::Regular, !enabled)
                            .flex_none()
                            .min_h(px(32.))
                            .text_size(px(13.))
                            .when(enabled, |d| d.on_click(press(tab, cx, move |d| d.request_usb(request)))),
                    ),
            );
        }
        body.child(
            action("desktop-usb-refresh", tr("Refresh"), false)
                .on_click(press(tab, cx, |d| d.request_usb(UsbRequest::Refresh))),
        )
    }

    fn input_modes(&self, tab: TabId, cx: &Context<Shell>) -> Div {
        let local = if cfg!(target_os = "macos") { "Mac" } else { tr("Local") };
        let mut modes = div().flex().flex_none().gap_1();
        for (label, direct, hint) in [
            (local, false, "Type characters using the local keyboard layout."),
            ("Direct", true, "Send key presses including Shift using the remote keyboard layout."),
        ] {
            modes = modes.child(
                action(label, label, self.direct == direct)
                    .px_2()
                    .tooltip(move |_, cx| cx.new(|_| Tooltip(tr(hint).into())).into())
                    .on_click(press(tab, cx, move |d| {
                        if d.direct != direct {
                            d.direct = direct;
                            d.send(TabInput::Direct(direct));
                        }
                    })),
            );
        }
        modes
    }

    fn keyboard(&self, tab: TabId, width: f32, cx: &Context<Shell>) -> Div {
        let mut actions = div()
            .flex()
            .flex_wrap()
            .gap_2()
            .when(width < MODE_WIDTH, |d| d.child(self.input_modes(tab, cx)))
            .child(
                action("keyboard-paste-text", tr("Paste text"), false)
                    .on_click(press(tab, cx, |d| d.send(TabInput::PasteText))),
            );
        for (label, shortcut) in [
            ("Ctrl+C", DesktopShortcut::Copy),
            ("Ctrl+X", DesktopShortcut::Cut),
            ("Ctrl+V", DesktopShortcut::Paste),
            ("Alt+Tab", DesktopShortcut::AltTab),
            ("Ctrl+Alt+Del", DesktopShortcut::CtrlAltDel),
        ] {
            actions = actions.child(
                action(label, label, false).on_click(press(tab, cx, move |d| d.send(TabInput::Shortcut(shortcut)))),
            );
        }
        let unit = ((width - 48.) / 23.).clamp(38., 55.);
        let keys = self.keys.iter().map(|key| {
            let scan = key.scan;
            let bg = if key.pressed {
                theme::SURFACE_ACTIVE
            } else {
                theme::INPUT
            };
            div()
                .id(("desktop-key", scan as usize))
                .absolute()
                .left(px(key.left * unit))
                .top(px(key.row as f32 * 36.))
                .w(px(key.width * unit - 3.))
                .h(px(if key.tall { 69. } else { 33. }))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(12.))
                .rounded(px(7.))
                .bg(rgb(bg))
                .surface_feedback(bg)
                .child(key.label.clone())
                .when(key.lit, |d| {
                    d.child(
                        div()
                            .absolute()
                            .top_1()
                            .right_1()
                            .size(px(5.))
                            .rounded_full()
                            .bg(rgb(0x73d9af)),
                    )
                })
                .on_click(press(tab, cx, move |d| d.send(TabInput::Tap(scan))))
        });
        div().flex().flex_col().gap_3().child(actions).child(
            div()
                .id("desktop-keyboard-scroll")
                .overflow_x_scroll()
                .child(div().relative().h(px(216.)).w(px(23. * unit)).children(keys)),
        )
    }
}

impl Shell {
    fn pick_desktop_path(&mut self, tab: TabId, folder: bool, cx: &mut Context<Self>) {
        let picker = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: !folder,
            directories: folder,
            multiple: false,
            prompt: Some(
                tr(if folder {
                    "Share folder (read/write)"
                } else {
                    "Upload file"
                })
                .into(),
            ),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(mut paths))) = picker.await else {
                return;
            };
            let Some(path) = paths.pop() else {
                return;
            };
            let _ = this.update(cx, |sh, cx| {
                if sh.tabs.active().id != tab || sh.privacy_locked() {
                    return;
                }
                if let Some(d) = sh.desktops.get_mut(&tab).filter(|d| d.rdp && d.frame.is_some()) {
                    d.send(if folder {
                        TabInput::ShareFolder(Some(path))
                    } else {
                        TabInput::Upload(Some(path))
                    });
                    cx.notify();
                }
            });
        })
        .detach();
    }
}
