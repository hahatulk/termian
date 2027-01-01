use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Desktop {
    Rdp {
        domain: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        resolution: Option<Resolution>,
    },
    Vnc(VncTransport),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Resolution {
    Auto,
    #[serde(untagged)]
    Fixed((u16, u16)),
}

impl Desktop {
    pub fn port(&self) -> u16 {
        match self {
            Self::Rdp { .. } => 3389,
            Self::Vnc(_) => 5900,
        }
    }

    pub fn name(&self) -> &'static str {
        match self {
            Self::Rdp { .. } => "RDP",
            Self::Vnc(_) => "VNC",
        }
    }
}

#[derive(Debug, Serialize, Deserialize, Clone, Copy, Default, PartialEq, Eq)]
pub enum VncTransport {
    #[default]
    Unencrypted,
    Tls,
    VeNCrypt,
}

pub fn rdp_account(username: &str, domain: &str) -> Result<(String, String), String> {
    let invalid = || crate::language::text(r"Use DOMAIN\user with an empty Domain field, or enter the domain separately.").to_owned();
    let (inline, mut user) = match username.split_once('\\') {
        Some((d, u)) if !d.trim().is_empty() && !u.trim().is_empty() && !u.contains('\\') => {
            (Some(d.trim()), u.trim())
        }
        Some(_) => return Err(invalid()),
        None => (None, username),
    };
    let mut domain = domain;
    if let Some((d, u)) = domain.split_once('\\') {
        domain = d.trim();
        let account = u.trim();
        if domain.is_empty() || account.is_empty() || account.contains('\\') {
            return Err(invalid());
        }
        if user.is_empty() {
            user = account;
        } else if user.to_uppercase() != account.to_uppercase() {
            return Err(crate::language::text("The usernames differ. Enter only the domain in the Domain field.").into());
        }
    }
    if let Some(d) = inline {
        if !domain.is_empty() && domain != "." && domain.to_uppercase() != d.to_uppercase() {
            return Err(invalid());
        }
        domain = d;
    }
    Ok((user.to_owned(), domain.to_owned()))
}
