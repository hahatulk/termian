use super::{masked_question, ChatTurn};
use crate::{editor_file::digest, language::text as tr, store::Store, vault::HostId};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

static WRITES: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Version {
    pub id: Uuid,
    revision: Uuid,
}

#[derive(Clone)]
pub struct Archive {
    store: Store,
    scope: String,
}

#[derive(Serialize, Deserialize)]
pub struct Entry {
    pub id: Uuid,
    pub title: String,
    pub saved_at: i64,
    #[serde(default)]
    revision: Uuid,
    #[serde(skip)]
    pub hits: Vec<Hit>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Position {
    pub turn: usize,
    pub answer: bool,
}

impl Entry {
    pub fn version(&self) -> Version {
        Version {
            id: self.id,
            revision: self.revision,
        }
    }
}

pub struct Hit {
    pub position: Position,
    pub snippet: String,
}

impl Snapshot {
    fn search(mut self, pattern: &regex::Regex) -> Option<Entry> {
        for (index, turn) in self.turns.iter().enumerate() {
            for (answer, text) in [(false, &turn.question), (true, &turn.answer)] {
                let Some(found) = pattern.find(text) else {
                    continue;
                };
                let start = text[..found.start()]
                    .char_indices()
                    .rev()
                    .nth(24)
                    .map_or(0, |(i, _)| i);
                let end = text[found.end()..]
                    .char_indices()
                    .nth(48)
                    .map_or(text.len(), |(i, _)| found.end() + i);
                let mut snippet = text[start..end].replace(['\r', '\n', '\t'], " ");
                if start > 0 {
                    snippet.insert(0, '…');
                }
                if end < text.len() {
                    snippet.push('…');
                }
                self.entry.hits.push(Hit {
                    position: Position {
                        turn: index,
                        answer,
                    },
                    snippet,
                });
            }
        }
        (!self.entry.hits.is_empty() || pattern.is_match(&self.entry.title)).then_some(self.entry)
    }
}

#[derive(Default)]
pub struct Listing {
    pub entries: Vec<Entry>,
    pub unreadable: bool,
    pub pattern: Option<regex::Regex>,
}

#[derive(Serialize, Deserialize)]
pub struct Snapshot {
    scope: String,
    pub entry: Entry,
    pub turns: Vec<ChatTurn>,
}

impl Archive {
    pub fn new(
        store: &Store,
        vault: Uuid,
        host: Option<HostId>,
        ssh: Option<(&str, u16, Option<&str>)>,
    ) -> Self {
        let scope = digest(&serde_json::json!([vault, host, ssh]).to_string());
        Self {
            store: store.clone(),
            scope,
        }
    }

    pub fn scope(&self) -> &str {
        &self.scope
    }

    pub fn serial(store: &Store, vault: Uuid, port: &str) -> Self {
        Self {
            store: store.clone(),
            scope: digest(&serde_json::json!([vault, "serial", port]).to_string()),
        }
    }

    pub fn pair(mut self, other: Self) -> Self {
        let mut scopes = [self.scope, other.scope];
        scopes.sort();
        self.scope = digest(&scopes.concat());
        self
    }

    fn folder(&self) -> std::path::PathBuf {
        self.store
            .path()
            .with_file_name("assistant-chats")
            .join(&self.scope)
    }

    fn file(&self, id: Uuid) -> Store {
        self.store.at(self.folder().join(format!("{id}.bin")))
    }

    fn check_version(&self, version: Version) -> Result<(), String> {
        if self
            .open(version.id)
            .is_ok_and(|s| s.entry.version() == version)
        {
            Ok(())
        } else {
            Err(
                tr("The saved chat changed or is unavailable. Reopen it or save a separate copy.")
                    .into(),
            )
        }
    }

    pub fn save(
        &self,
        title: &str,
        mut turns: Vec<ChatTurn>,
        key: &str,
        previous: Option<Version>,
    ) -> Result<Version, String> {
        if turns.is_empty() {
            return Err(tr("Send a message before saving the chat.").into());
        }
        for turn in &mut turns {
            turn.question = masked_question(&turn.question, key);
            if let Some(summary) = &mut turn.attachment_summary {
                *summary = masked_question(summary, key);
            }
            turn.answer = masked_question(&turn.answer, key);
        }
        let id = previous.map_or_else(Uuid::new_v4, |v| v.id);
        let snapshot = Snapshot {
            scope: self.scope.clone(),
            entry: Entry {
                id,
                title: masked_question(title, key),
                saved_at: chrono::Utc::now().timestamp_millis(),
                revision: Uuid::new_v4(),
                hits: Vec::new(),
            },
            turns,
        };
        let _lock = WRITES.lock().map_err(|_| tr("Could not save this chat."))?;
        if let Some(version) = previous {
            self.check_version(version)?;
        }
        self.file(id)
            .save_data(&snapshot)
            .map_err(|_| tr("Could not save this chat."))?;
        Ok(snapshot.entry.version())
    }

    pub fn open(&self, id: Uuid) -> Result<Snapshot, String> {
        self.file(id)
            .read_data::<Snapshot>()
            .ok()
            .flatten()
            .filter(|s| s.entry.id == id && s.scope == self.scope && !s.turns.is_empty())
            .ok_or_else(|| tr("Could not open this saved chat.").to_owned())
    }

    fn files(&self) -> Result<Vec<(std::fs::DirEntry, Uuid)>, String> {
        let failed = || tr("Could not load saved chats.").to_owned();
        let files = match std::fs::read_dir(self.folder()) {
            Ok(files) => files,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(_) => return Err(failed()),
        };
        let mut chats = Vec::new();
        for file in files {
            let file = file.map_err(|_| failed())?;
            let path = file.path();
            if path.extension().is_none_or(|ext| ext != "bin") {
                continue;
            }
            if let Some(id) = path
                .file_stem()
                .and_then(|s| s.to_str())
                .and_then(|s| Uuid::parse_str(s).ok())
            {
                chats.push((file, id));
            }
        }
        Ok(chats)
    }

    pub fn latest(&self) -> Option<Entry> {
        let (_, id) = self
            .files()
            .ok()?
            .into_iter()
            .max_by_key(|(file, _)| file.metadata().and_then(|m| m.modified()).ok())?;
        Some(self.open(id).ok()?.entry)
    }

    pub fn list(&self, query: &str) -> Result<Listing, String> {
        let query = query.trim();
        let mut listing = Listing::default();
        if !query.is_empty() {
            listing.pattern = Some(
                regex::RegexBuilder::new(&regex::escape(query))
                    .case_insensitive(true)
                    .build()
                    .map_err(|_| tr("Try a shorter search.").to_owned())?,
            );
        }
        for (_, id) in self.files()? {
            match self.open(id) {
                Ok(snapshot) => match &listing.pattern {
                    Some(pattern) => listing.entries.extend(snapshot.search(pattern)),
                    None => listing.entries.push(snapshot.entry),
                },
                Err(_) => listing.unreadable = true,
            }
        }
        listing
            .entries
            .sort_by_key(|e| std::cmp::Reverse(e.saved_at));
        Ok(listing)
    }

    pub fn delete(&self, version: Version) -> Result<(), String> {
        let _lock = WRITES
            .lock()
            .map_err(|_| tr("Could not delete the saved chat."))?;
        self.check_version(version)?;
        std::fs::remove_file(self.file(version.id).path())
            .map_err(|_| tr("Could not delete the saved chat.").to_owned())
    }
}
