#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use eframe::egui;
mod certificate;
mod tls;
mod clipboard;
#[path = "../../src/language.rs"]
mod language;
#[path = "../../src/desktop_host.rs"]
mod desktop_host;
#[path = "../../src/desktop_style.rs"]
mod desktop_style;
mod entra;
mod gateway_credentials;
mod monitors;
mod profile;
mod rdp;
#[cfg(windows)]
mod smartcard;
#[path = "../../src/theme/palette.rs"]
mod theme;
mod viewer;
mod vnc_session;

use profile::{DesktopRequest, WindowInput};

fn read<T: serde::de::DeserializeOwned>() -> Result<T, Box<dyn std::error::Error>> {
    let mut line = zeroize::Zeroizing::new(String::new());
    std::io::stdin().read_line(&mut line)?;
    Ok(serde_json::from_str(&line)?)
}

fn check_relay(request: &DesktopRequest) -> Result<(), Box<dyn std::error::Error>> {
    if !request.profile.vpn_relay.as_ref().is_some_and(|(port, token)| *port != 0 && token.len() == 32) {
        return Err("Missing VPN relay".into());
    }
    Ok(())
}

fn read_window(isolated: bool) -> Result<WindowInput, Box<dyn std::error::Error>> {
    if isolated {
        let input = read()?;
        if let WindowInput::Connect(_, request) = &input {
            check_relay(request)?;
        }
        Ok(input)
    } else {
        let (id, request) = read()?;
        Ok(WindowInput::Connect(id, request))
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mode = std::env::args().nth(1);
    let isolated = matches!(mode.as_deref(), Some("--vpn-tab-stdin" | "--vpn-host-stdin"));
    match mode.as_deref() {
        Some("--monitors") => {
            let displays = monitors::displays()
                .map(|list| {
                    list.into_iter()
                        .map(|d| {
                            (
                                d.id.to_string(),
                                format!("{} ({} × {}, {}, {})", d.id, d.width, d.height, d.left, d.top),
                            )
                        })
                        .collect::<Vec<_>>()
                })
                .map_err(|error| error.to_string());
            println!("{}", serde_json::to_string(&displays).unwrap());
            return Ok(());
        }
        Some("--tab-stdin" | "--vpn-tab-stdin") => {
            let (_, request): (u64, DesktopRequest) = read()?;
            if isolated {
                check_relay(&request)?;
            }
            crate::language::set(request.language);
            if let Err(e) = viewer::in_tab(request) {
                println!("{}", serde_json::to_string(&profile::TabOutput::Closed(e.to_string()))?);
            }
            return Ok(())
        }
        Some("--host-stdin" | "--vpn-host-stdin") => {}
        _ => return Ok(()),
    }
    let (send, requests) = std::sync::mpsc::channel();
    let mut options = eframe::NativeOptions::default();
    if isolated {
        let (language, protocol) = read::<(language::Language, profile::Protocol)>()?;
        language::set(language);
        options.viewport = options.viewport.with_fullscreen(protocol == profile::Protocol::Rdp);
    } else {
        let (id, request) = read::<(u64, Box<DesktopRequest>)>()?;
        language::set(request.language);
        if request.profile.protocol == profile::Protocol::Rdp {
            options.viewport = options.viewport
                .with_title(format!("Termian RDP: {}", request.profile.host))
                .with_fullscreen(true);
        }
        send.send(WindowInput::Connect(id, request)).unwrap();
    }
    eframe::run_native(
        "Termian Remote Desktop",
        options,
        Box::new(move |cc| {
            desktop_style::apply(&cc.egui_ctx);
            let ctx = cc.egui_ctx.clone();
            std::thread::spawn(move || {
                while let Ok(request) = read_window(isolated) {
                    if send.send(request).is_err() {
                        return;
                    }
                    ctx.request_repaint_of(eframe::egui::ViewportId::ROOT);
                }
                std::process::exit(0);
            });
            Ok(Box::new(viewer::Viewer::new(requests, isolated)))
        }),
    )?;
    Ok(())
}
