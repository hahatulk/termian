use crate::{editor_file::digest, store::Store, vault::HostId};
use uuid::Uuid;

pub struct RdpTrust {
    file: Store,
    scope: String,
}

impl RdpTrust {
    pub fn new(store: &Store, vault: Uuid, id: HostId, host: &str, port: u16) -> Self {
        let scope =
            digest(&serde_json::json!([vault, id, host.to_ascii_lowercase(), port]).to_string());
        let path = store
            .path()
            .with_file_name("rdp-certificates")
            .join(format!("{scope}.bin"));
        Self {
            file: store.at(path),
            scope,
        }
    }

    pub fn load(&self) -> Result<Option<[u8; 32]>, String> {
        match self.file.read_data::<(String, [u8; 32])>()? {
            None => Ok(None),
            Some((scope, fingerprint)) if scope == self.scope => Ok(Some(fingerprint)),
            Some(_) => Err(crate::language::text(
                "The saved RDP certificate belongs to a different host.",
            )
            .into()),
        }
    }

    pub fn remember(&self, fingerprint: [u8; 32]) -> Result<(), String> {
        self.load()?;
        self.file.save_data(&(&self.scope, fingerprint))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remembered_certificate_is_local_to_the_vault_host_and_port() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().join("vault.bin"), [7; 32]);
        let vault = Uuid::new_v4();
        let pin = RdpTrust::new(&store, vault, 1, "desktop.test", 3389);
        assert_eq!(pin.load().unwrap(), None);
        pin.remember([1; 32]).unwrap();
        assert_eq!(
            RdpTrust::new(&store, vault, 1, "DESKTOP.test", 3389)
                .load()
                .unwrap(),
            Some([1; 32])
        );
        for other in [
            RdpTrust::new(&store, Uuid::new_v4(), 1, "desktop.test", 3389),
            RdpTrust::new(&store, vault, 2, "desktop.test", 3389),
            RdpTrust::new(&store, vault, 1, "other.test", 3389),
            RdpTrust::new(&store, vault, 1, "desktop.test", 3390),
        ] {
            assert_eq!(other.load().unwrap(), None);
        }
        pin.remember([2; 32]).unwrap();
        assert_eq!(pin.load().unwrap(), Some([2; 32]));
    }
}
