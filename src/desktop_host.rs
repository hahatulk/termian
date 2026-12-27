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
