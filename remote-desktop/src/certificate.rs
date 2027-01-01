#[cfg(not(target_os = "android"))]
use crate::{desktop_style::color, language::text as tr, theme};
#[cfg(not(target_os = "android"))]
use eframe::egui;
use sha2::{Digest, Sha256};
use std::time::SystemTime;
use tokio_rustls::rustls::{self, CertificateError};
use x509_cert::{
    der::{Any, Decode, Encode},
    Certificate,
};

pub struct Prompt {
    pub fingerprint: [u8; 32],
    #[cfg(not(target_os = "android"))]
    pub remember: bool,
    endpoint: String,
    subject: String,
    self_signed: bool,
    valid_from: String,
    valid_until: String,
    previous: Option<[u8; 32]>,
}

fn self_signed(cert: &Certificate) -> Option<()> {
    let tbs = cert.tbs_certificate();
    if tbs.subject() != tbs.issuer() || tbs.signature() != cert.signature_algorithm() {
        return None;
    }
    let key = tbs.subject_public_key_info();
    let key_algorithm = Any::encode_from(&key.algorithm).ok()?;
    let signature_algorithm = Any::encode_from(cert.signature_algorithm()).ok()?;
    let public_key = key.subject_public_key.as_bytes()?;
    let signature = cert.signature().as_bytes()?;
    let message = tbs.to_der().ok()?;
    let provider = crate::tls::provider();
    provider
        .signature_verification_algorithms
        .all
        .iter()
        .any(|algorithm| {
            algorithm.public_key_alg_id().as_ref() == key_algorithm.value()
                && algorithm.signature_alg_id().as_ref() == signature_algorithm.value()
                && algorithm
                    .verify_signature(public_key, &message, signature)
                    .is_ok()
        })
        .then_some(())
}

fn hex(fingerprint: &[u8; 32]) -> String {
    fingerprint
        .chunks(16)
        .map(|line| {
            line.iter()
                .map(|b| format!("{b:02X}"))
                .collect::<Vec<_>>()
                .join(":")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

impl Prompt {
    pub fn new(
        der: &[u8],
        endpoint: &str,
        reason: &str,
        previous: Option<[u8; 32]>,
    ) -> Option<Self> {
        if reason != rustls::Error::InvalidCertificate(CertificateError::UnknownIssuer).to_string()
        {
            return None;
        }
        let cert = Certificate::from_der(der).ok()?;
        let tbs = cert.tbs_certificate();
        let is_self_signed = tbs.subject() == tbs.issuer();
        if is_self_signed {
            self_signed(&cert)?;
        }
        let dates = tbs.validity();
        let now = SystemTime::now();
        if now < dates.not_before.to_system_time() || now > dates.not_after.to_system_time() {
            return None;
        }
        Some(Self {
            endpoint: endpoint.to_owned(),
            subject: tbs.subject().to_string(),
            valid_from: dates.not_before.to_string(),
            valid_until: dates.not_after.to_string(),
            fingerprint: Sha256::digest(der).into(),
            previous,
            self_signed: is_self_signed,
            #[cfg(not(target_os = "android"))]
            remember: false,
        })
    }

    pub fn remembered(&self) -> bool {
        self.self_signed && self.previous == Some(self.fingerprint)
    }

    #[cfg(target_os = "android")]
    pub fn details(&self) -> serde_json::Value {
        serde_json::json!({"endpoint": self.endpoint, "subject": self.subject,
            "from": self.valid_from, "until": self.valid_until, "fingerprint":hex(&self.fingerprint),
            "previous":self.previous.as_ref().map(hex), "selfSigned": self.self_signed})
    }

    #[cfg(target_os = "android")]
    pub fn can_remember(&self) -> bool {
        self.self_signed
    }

    #[cfg(not(target_os = "android"))]
    pub fn show(&mut self, ui: &mut egui::Ui) -> Option<bool> {
        if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            return Some(false);
        }
        let bounds = ui.available_rect_before_wrap().shrink(16.0);
        let size = bounds.size().min(egui::vec2(480.0, 460.0));
        let rect = egui::Rect::from_center_size(bounds.center(), size);
        ui.allocate_new_ui(egui::UiBuilder::new().max_rect(rect), |ui| {
            egui::ScrollArea::vertical()
                .show(ui, |ui| self.contents(ui))
                .inner
        })
        .inner
    }

    #[cfg(not(target_os = "android"))]
    fn contents(&mut self, ui: &mut egui::Ui) -> Option<bool> {
        ui.spacing_mut().item_spacing.y = 10.0;
        ui.label(tr("RDP certificate"));
        ui.heading(&self.endpoint);
        if self.previous.is_some() {
            ui.colored_label(
                color(theme::ERROR),
                tr("The certificate for this host has changed."),
            );
        }
        ui.label(tr(if self.self_signed {
            "This certificate is self-signed. Verify its SHA-256 fingerprint with the administrator before connecting."
        } else {
            "Unknown certificate issuer. Verify the SHA-256 fingerprint with the administrator before connecting."
        }));
        ui.separator();
        ui.label(format!("{}: {}", tr("Subject"), self.subject));
        ui.label(format!("{}: {}", tr("Valid from"), self.valid_from));
        ui.label(format!("{}: {}", tr("Valid until"), self.valid_until));
        ui.strong("SHA-256");
        ui.monospace(hex(&self.fingerprint));
        if let Some(old) = &self.previous {
            ui.label(tr("Previous SHA-256 fingerprint"));
            ui.monospace(hex(old));
        }
        ui.separator();
        if self.self_signed {
            ui.scope(|ui| {
                let widgets = &mut ui.visuals_mut().widgets;
                widgets.inactive.bg_stroke = egui::Stroke::new(1.0, color(theme::TEXT_MUTED));
                widgets.hovered.bg_stroke = egui::Stroke::new(1.0, color(theme::ACCENT));
                ui.checkbox(
                    &mut self.remember,
                    tr("Remember this certificate for this host"),
                );
            });
        }
        ui.horizontal_wrapped(|ui| {
            if ui.button(tr("Cancel")).clicked() {
                return Some(false);
            }
            ui.add(
                egui::Button::new(tr(if self.remember {
                    "Connect"
                } else {
                    "Ignore and connect once"
                }))
                .fill(color(theme::CONNECTING)),
            )
            .clicked()
            .then_some(true)
        })
        .inner
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use picky::key::PrivateKey;
    use picky::x509::{certificate::CertificateBuilder, date::UtcDate, name::DirectoryName};

    #[test]
    fn only_a_valid_self_signature_can_be_remembered() {
        let key = PrivateKey::generate_rsa(2048).unwrap();
        let issue = |year| {
            CertificateBuilder::new()
                .validity(
                    UtcDate::ymd(2020, 1, 1).unwrap(),
                    UtcDate::ymd(year, 1, 1).unwrap(),
                )
                .self_signed(DirectoryName::new_common_name("desktop.test"), &key)
                .build()
                .unwrap()
                .to_der()
                .unwrap()
        };
        let mut der = issue(2099);
        let reason = rustls::Error::InvalidCertificate(CertificateError::UnknownIssuer).to_string();
        let prompt =
            |bytes: &[u8], previous| Prompt::new(bytes, "desktop.test:3389", &reason, previous);
        let issued = CertificateBuilder::new()
            .validity(
                UtcDate::ymd(2020, 1, 1).unwrap(),
                UtcDate::ymd(2099, 1, 1).unwrap(),
            )
            .issuer(DirectoryName::new_common_name("Test CA"), &key)
            .authority_key_identifier(vec![1; 20])
            .subject(
                DirectoryName::new_common_name("desktop.test"),
                key.to_public_key().unwrap(),
            )
            .build()
            .unwrap()
            .to_der()
            .unwrap();
        let once = prompt(&issued, Some(Sha256::digest(&issued).into())).unwrap();
        assert!(!once.self_signed && !once.remember && !once.remembered());
        let first = prompt(&der, None).unwrap();
        assert!(!first.remember);
        assert!(!first.remembered());
        assert_eq!(first.fingerprint, <[u8; 32]>::from(Sha256::digest(&der)));
        assert!(prompt(&der, Some(first.fingerprint)).unwrap().remembered());
        assert!(!prompt(&issue(2098), Some(first.fingerprint))
            .unwrap()
            .remembered());
        assert!(Prompt::new(
            &der,
            "desktop.test:3389",
            "name mismatch",
            Some(first.fingerprint)
        )
        .is_none());
        assert!(prompt(&issue(2021), None).is_none());
        *der.last_mut().unwrap() ^= 1;
        assert!(prompt(&der, Some(Sha256::digest(&der).into())).is_none());
    }
}
