use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{store::Store, transfer::Job};

#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
pub struct Endpoint {
    pub host: String,
    pub port: u16,
    pub username: String,
}

impl Endpoint {
    pub fn address(&self) -> String {
        if self.host.contains(':') {
            format!("{}@[{}]:{}", self.username, self.host, self.port)
        } else {
            format!("{}@{}:{}", self.username, self.host, self.port)
        }
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
pub struct QueuedCopy {
    pub id: Uuid,
    pub endpoint: Endpoint,
    pub relay: Option<Endpoint>,
    pub job: Job,
}

pub struct Queue {
    store: Store,
    entries: Vec<QueuedCopy>,
}

impl Queue {
    pub fn open(vault: &Store) -> Result<Self, String> {
        let store = vault.at(vault.path().with_file_name("sftp-queue-v1.bin"));
        let entries = store.read_data()?.unwrap_or_default();
        Ok(Self { store, entries })
    }

    pub fn entries(&self) -> &[QueuedCopy] {
        &self.entries
    }

    pub fn add(&mut self, copies: &[QueuedCopy]) -> Result<(), String> {
        if copies.is_empty() {
            return Ok(());
        }
        let mut next: Vec<QueuedCopy> = self.store.read_data()?.unwrap_or_default();
        next.extend_from_slice(copies);
        self.store.save_data(&next)?;
        self.entries.extend_from_slice(copies);
        Ok(())
    }

    pub fn remove(&mut self, ids: &[Uuid]) -> Result<(), String> {
        let mut next: Vec<QueuedCopy> = self.store.read_data()?.unwrap_or_default();
        next.retain(|copy| !ids.contains(&copy.id));
        self.store.save_data(&next)?;
        self.entries.retain(|copy| !ids.contains(&copy.id));
        Ok(())
    }

    pub fn start_tab(&mut self) {
        self.entries.clear();
    }

    pub fn take_over(&mut self, closed: &mut Self) {
        self.entries.append(&mut closed.entries);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transfer::{Destination, Direction, Item, Planned};

    fn endpoint(port: u16) -> Endpoint {
        Endpoint {
            host: "loopback.invalid".into(),
            port,
            username: "test".into(),
        }
    }

    #[test]
    fn reopens_pending_relay_and_persists_removal() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().join("vault.bin"), [7; 32]);
        let upload = QueuedCopy {
            id: Uuid::new_v4(),
            endpoint: endpoint(22),
            relay: None,
            job: Job {
                direction: Direction::Upload,
                source_dir: "/source".into(),
                destination_dir: "/target".into(),
                planned: Planned {
                    item: Item {
                        name: "notes.txt".into(),
                        is_dir: false,
                    },
                    target: "copy.txt".into(),
                    destination: Destination::Create,
                },
            },
        };
        let mut relay = upload.clone();
        relay.id = Uuid::new_v4();
        relay.relay = Some(endpoint(2222));
        relay.job.direction = Direction::Download;
        relay.job.planned.destination = Destination::Replace;
        let mut queue = Queue::open(&store).unwrap();
        queue.add(std::slice::from_ref(&upload)).unwrap();
        let mut tab = Queue::open(&store).unwrap();
        tab.start_tab();
        tab.add(std::slice::from_ref(&relay)).unwrap();
        assert_eq!(tab.entries(), std::slice::from_ref(&relay));
        assert_eq!(queue.entries(), std::slice::from_ref(&upload));
        queue.take_over(&mut tab);
        assert!(tab.entries().is_empty());
        queue.remove(&[upload.id]).unwrap();

        let mut restored = Queue::open(&store).unwrap();
        assert_eq!(restored.entries(), std::slice::from_ref(&relay));
        restored.remove(&[relay.id]).unwrap();
        assert!(Queue::open(&store).unwrap().entries().is_empty());
    }

    #[test]
    fn rejects_damaged_queue_and_leaves_file_in_place() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().join("vault.bin"), [7; 32]);
        let path = dir.path().join("sftp-queue-v1.bin");
        std::fs::write(&path, b"damaged").unwrap();
        assert!(Queue::open(&store).is_err());
        assert_eq!(std::fs::read(path).unwrap(), b"damaged");
    }
}
