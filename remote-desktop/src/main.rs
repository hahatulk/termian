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

fn read_request() -> Result<(u64, profile::DesktopRequest), Box<dyn std::error::Error>> {
    let mut line = zeroize::Zeroizing::new(String::new());
    std::io::stdin().read_line(&mut line)?;
    Ok(serde_json::from_str(&line)?)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    match std::env::args().nth(1).as_deref() {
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
        Some("--tab-stdin") => {
            let (_, request) = read_request()?;
            crate::language::set(request.language);
            if let Err(e) = viewer::in_tab(request) {
                println!("{}", serde_json::to_string(&profile::TabOutput::Closed(e.to_string()))?);
            }
            return Ok(())
        }
        Some("--host-stdin") => {}
        _ => return Ok(()),
    }
    let (id, request) = read_request()?;
    crate::language::set(request.language);
    let mut options = eframe::NativeOptions::default();
    if request.profile.protocol == profile::Protocol::Rdp {
        options.viewport = options.viewport
            .with_title(format!("Termian RDP: {}", request.profile.host))
            .with_fullscreen(true);
    }
    eframe::run_native(
        "Termian Remote Desktop",
        options,
        Box::new(move |cc| {
            desktop_style::apply(&cc.egui_ctx);
            let (send, requests) = std::sync::mpsc::channel();
            send.send((id, request)).unwrap();
            let ctx = cc.egui_ctx.clone();
            std::thread::spawn(move || {
                while let Ok(request) = read_request() {
                    if send.send(request).is_err() {
                        return;
                    }
                    ctx.request_repaint_of(eframe::egui::ViewportId::ROOT);
                }
                std::process::exit(0);
            });
            Ok(Box::new(viewer::Viewer::new(requests)))
        }),
    )?;
    Ok(())
}
