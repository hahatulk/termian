//! Termian native client. Pure models live here so they are testable without a window.

include!(concat!(env!("OUT_DIR"), "/ui_format.rs"));
pub mod autocomplete;
pub mod assistant;
pub mod cloud;
pub mod country;
pub mod edits;
pub mod draft;
pub mod editor_file;
pub mod file_access;
#[cfg(not(target_os = "android"))]
pub mod file_clients;
pub mod files;
pub mod forwarding;
pub mod forwarding_wizard;
pub mod key_export;
pub mod keys;
pub mod known_hosts;
pub mod legacy;
pub mod listing;
pub mod address_book;
pub mod log_backup;
pub mod log_comment;
pub mod language;
pub mod login;
#[cfg(not(target_os = "android"))]
pub mod local_servers;
pub mod motion;
#[cfg(target_os = "android")]
mod mobile;
pub mod palette;
#[cfg(not(target_os = "android"))]
pub mod ping;
pub mod desktop_host;
#[path = "../remote-desktop/src/profile.rs"]
pub mod profile;
pub mod rdp_trust;
#[cfg(target_os = "android")]
use egui;
#[cfg(target_os = "android")]
#[path = "../remote-desktop/src/certificate.rs"]
mod certificate;
#[cfg(target_os = "android")]
#[path = "../remote-desktop/src/clipboard.rs"]
mod clipboard;
#[cfg(target_os = "android")]
#[path = "../remote-desktop/src/entra.rs"]
mod entra;
#[cfg(target_os = "android")]
#[path = "../remote-desktop/src/monitors.rs"]
mod monitors;
#[cfg(target_os = "android")]
#[path = "../remote-desktop/src/rdp.rs"]
mod rdp;
#[cfg(target_os = "android")]
#[path = "../remote-desktop/src/tls.rs"]
mod tls;
#[cfg(target_os = "android")]
#[path = "../remote-desktop/src/viewer.rs"]
mod viewer;
#[cfg(target_os = "android")]
#[path = "../remote-desktop/src/vnc_session.rs"]
mod vnc_session;

#[cfg(not(target_os = "android"))]
#[path = "../remote-desktop/src/gateway_credentials.rs"]
pub mod gateway_credentials;
#[cfg(not(target_os = "android"))]
pub mod diagnostics;
pub mod portable;
pub mod privacy_password;
pub mod remote_fs;
pub mod session;
pub mod serial;
pub mod session_log;
pub mod settings_menu;
pub mod sftp_queue;
pub mod shell_history;
pub mod shell_integration;
pub mod ssh_config;
pub mod shortcuts;
pub mod snippets;
pub mod split_tree;
pub mod store;
pub mod self_cloud;
pub mod sync;
pub mod tabs;
pub mod terminal;
pub mod terminal_macro;
pub mod terminal_settings;
pub mod theme;
pub mod transfer;
pub mod updater;
pub mod vault;
pub mod vault_set;
#[cfg(not(target_os = "android"))]
pub mod vpn;
pub mod workspace_template;
