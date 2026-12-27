use crate::{editor_file::digest, store::Store, vault::HostId};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub const MAX_COMMANDS: usize = 128;

pub fn valid_command(command: &str) -> bool {
    !command.trim().is_empty() && command.len() <= 4096 && !command.chars().any(char::is_control)
}

#[derive(Clone)]
pub struct Archive {
    store: Store,
    scope: String,
}

#[derive(Deserialize, Serialize)]
struct Snapshot {
    scope: String,
    commands: Vec<String>,
}

impl Archive {
    pub fn new(
        store: &Store,
        vault: Uuid,
        host: Option<HostId>,
        ssh: Option<(&str, u16, Option<&str>)>,
    ) -> Self {
        let scope = digest(&serde_json::json!([vault, host, ssh]).to_string());
        let path = store
            .path()
            .with_file_name("terminal-macros")
            .join(format!("{scope}.bin"));
        Self {
            store: store.at(path),
            scope,
        }
    }

    pub fn load(&self) -> Result<Vec<String>, String> {
        let Some(snapshot) = self.store.read_data::<Snapshot>()? else {
            return Ok(Vec::new());
        };
        if snapshot.scope != self.scope || !Self::valid_commands(&snapshot.commands) {
            return Err("Invalid terminal macro.".into());
        }
        Ok(snapshot.commands)
    }

    pub fn save(&self, commands: &[String]) -> Result<(), String> {
        if !Self::valid_commands(commands) {
            return Err("Invalid terminal macro.".into());
        }
        self.load()?;
        self.store.save_data(&Snapshot {
            scope: self.scope.clone(),
            commands: commands.to_vec(),
        })
    }

    fn valid_commands(commands: &[String]) -> bool {
        commands.len() <= MAX_COMMANDS && commands.iter().all(|command| valid_command(command))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encrypted_macro_reopens_only_in_its_scope() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("vault.bin");
        let store = Store::new(path.clone(), [1; 32]);
        let vault = Uuid::new_v4();
        let commands = vec!["printf 'macro check'".to_owned()];
        let ssh = Some(("test.invalid", 22, Some("user")));
        let archive = Archive::new(&store, vault, Some(1), ssh);
        archive.save(&commands).unwrap();
        let raw = std::fs::read(archive.store.path()).unwrap();
        assert!(!raw
            .windows(commands[0].len())
            .any(|bytes| bytes == commands[0].as_bytes()));

        let reopened = Store::new(path.clone(), [1; 32]);
        assert_eq!(
            Archive::new(&reopened, vault, Some(1), ssh).load().unwrap(),
            commands
        );
        assert!(Archive::new(&reopened, vault, Some(2), ssh)
            .load()
            .unwrap()
            .is_empty());
        assert!(Archive::new(&reopened, Uuid::new_v4(), Some(1), ssh)
            .load()
            .unwrap()
            .is_empty());
        let wrong_key = Store::new(path, [2; 32]);
        assert!(Archive::new(&wrong_key, vault, Some(1), ssh)
            .load()
            .is_err());

        archive.save(&[]).unwrap();
        assert!(archive.load().unwrap().is_empty());
    }

    #[test]
    fn invalid_commands_and_unreadable_files_are_not_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().join("vault.bin"), [1; 32]);
        let archive = Archive::new(&store, Uuid::new_v4(), None, None);
        let commands = vec!["pwd".into()];
        archive.save(&commands).unwrap();
        assert!(archive.save(&["pwd\nls".into()]).is_err());
        assert_eq!(archive.load().unwrap(), commands);

        std::fs::write(archive.store.path(), b"broken").unwrap();
        assert!(archive.save(&commands).is_err());
        assert_eq!(std::fs::read(archive.store.path()).unwrap(), b"broken");
    }
}
