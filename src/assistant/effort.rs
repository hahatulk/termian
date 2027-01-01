use super::{json, tr, Provider, Value};
use crate::store::Store;
use std::collections::HashMap;

const BASIC: &[&str] = &["low", "medium", "high"];
const EXTENDED: &[&str] = &["low", "medium", "high", "xhigh"];
const FULL: &[&str] = &["low", "medium", "high", "xhigh", "max"];
const FLASH: &[&str] = &["minimal", "low", "medium", "high"];
const ALL: &[&str] = &["none", "minimal", "low", "medium", "high", "xhigh", "max"];

#[derive(serde::Serialize, serde::Deserialize)]
pub struct ModelSelection {
    vault: uuid::Uuid,
    pub provider: Provider,
    pub base: String,
    pub model: String,
    pub effort: Option<String>,
    levels: Option<Vec<String>>,
}

impl ModelSelection {
    fn file(store: &Store, vault: uuid::Uuid) -> Store {
        store.at(store
            .path()
            .with_file_name("assistant-settings")
            .join(format!("{vault}.bin")))
    }

    fn validate(&self, vault: uuid::Uuid) -> Result<(), String> {
        if self.vault != vault
            || !super::PROVIDERS.iter().any(|&(_, provider, base)| {
                self.provider == provider && (provider.configurable() || base == self.base)
            })
            || !self.model.is_empty() && !self.provider.accepts_model(&self.model)
        {
            return Err(tr("Could not load assistant settings.").into());
        }
        if self.provider.configurable() {
            super::endpoint(&self.base, &[])?;
        }
        Ok(())
    }

    pub fn load(store: &Store, vault: uuid::Uuid) -> Result<Option<Self>, String> {
        let saved = Self::file(store, vault)
            .read_data::<Self>()
            .map_err(|_| tr("Could not load assistant settings."))?;
        if let Some(selection) = &saved {
            selection.validate(vault)?;
        }
        Ok(saved)
    }

    pub fn efforts(&self) -> Efforts {
        let mut efforts = Efforts::default();
        if let Some(levels) = &self.levels {
            let options = ALL
                .iter()
                .copied()
                .filter(|&level| levels.iter().any(|s| s == level))
                .collect();
            efforts.0.insert(self.model.clone(), options);
        }
        efforts
    }

    pub fn save(
        store: &Store,
        vault: uuid::Uuid,
        provider: Provider,
        base: &str,
        model: &str,
        effort: Option<&str>,
        efforts: &Efforts,
    ) -> Result<(), String> {
        let selection = Self {
            vault,
            provider,
            base: base.trim().to_owned(),
            model: model.to_owned(),
            effort: effort
                .filter(|level| efforts.levels(provider, model).contains(level))
                .map(str::to_owned),
            levels: efforts
                .0
                .get(model)
                .map(|levels| levels.iter().map(|s| s.to_string()).collect()),
        };
        selection.validate(vault)?;
        Self::file(store, vault)
            .save_data(&selection)
            .map_err(|_| tr("Could not save assistant settings.").to_owned())
    }
}

#[derive(Default)]
pub struct ModelList {
    pub ids: Vec<String>,
    pub efforts: Efforts,
}

#[derive(Default)]
pub struct Efforts(HashMap<String, Vec<&'static str>>);

impl Efforts {
    pub(super) fn record(&mut self, provider: Provider, id: &str, row: &Value) {
        if let Some(levels) = row["supported_reasoning_levels"].as_array() {
            let options = ALL
                .iter()
                .copied()
                .filter(|level| {
                    levels
                        .iter()
                        .any(|v| v.as_str().or_else(|| v["effort"].as_str()) == Some(*level))
                })
                .collect();
            self.0.insert(id.to_owned(), options);
        } else if provider == Provider::Kilo
            && row["supported_parameters"]
                .as_array()
                .is_some_and(|params| params.iter().any(|p| p == "reasoning"))
        {
            self.0.insert(id.to_owned(), BASIC.to_vec());
        }
    }

    pub fn levels(&self, provider: Provider, model: &str) -> &[&'static str] {
        let model = model.trim();
        if let Some(options) = self.0.get(model) {
            return options;
        }
        let id = model.strip_prefix("models/").unwrap_or(model);
        match provider {
            Provider::OpenAi | Provider::OpenAiChat | Provider::Compatible | Provider::Codex => {
                if id.contains("chat-latest") || id.ends_with("-pro") {
                    return &[];
                }
                if id.starts_with("gpt-6") {
                    if provider == Provider::OpenAiChat {
                        EXTENDED
                    } else {
                        FULL
                    }
                } else if id.starts_with("gpt-5.") && !id.starts_with("gpt-5.1") {
                    if provider == Provider::Codex || id.contains("codex") {
                        EXTENDED
                    } else {
                        &["none", "low", "medium", "high", "xhigh"]
                    }
                } else if id.starts_with("gpt-5.1") && !id.contains("codex") {
                    &["none", "low", "medium", "high"]
                } else if id.starts_with("gpt-5") && !id.contains("codex") {
                    FLASH
                } else if id.contains("codex")
                    || id.starts_with("o3")
                    || id.starts_with("o4")
                    || id.starts_with("gpt-oss")
                {
                    BASIC
                } else {
                    &[]
                }
            }
            Provider::Anthropic | Provider::Claude => {
                let Some(version) = id
                    .strip_prefix("claude-opus-")
                    .or_else(|| id.strip_prefix("claude-sonnet-"))
                else {
                    return &[];
                };
                if version.starts_with("4-6") {
                    &["low", "medium", "high", "max"]
                } else if version.starts_with("4-7")
                    || version.starts_with("4-8")
                    || version.starts_with("5-")
                {
                    FULL
                } else if id.starts_with("claude-opus-4-5") {
                    BASIC
                } else {
                    &[]
                }
            }
            Provider::Gemini if !id.contains("image") && !id.contains("tts") => {
                if id.starts_with("gemini-3-pro") {
                    &["low", "high"]
                } else if id.starts_with("gemini-3") && id.contains("flash") {
                    FLASH
                } else if id.starts_with("gemini-3") || id.starts_with("gemini-2.5-pro") {
                    BASIC
                } else if id.starts_with("gemini-2.5-flash") {
                    &["none", "low", "medium", "high"]
                } else {
                    &[]
                }
            }
            Provider::Ultra | Provider::Antigravity => match id {
                "gemini-4-neon" | "gemini-4-hydrogen" => EXTENDED,
                "gemini-4-argon" | "gemini-3.8-flash" | "gemini-4-carbon" | "claude-opus-5-5"
                | "claude-sonnet-5-5" => BASIC,
                "gemini-3.5-flash-lite" if provider == Provider::Ultra => FLASH,
                _ => &[],
            },
            _ => &[],
        }
    }
}

pub fn effort_label(level: Option<&str>) -> &'static str {
    tr(match level {
        Some("none") => "Off",
        Some("minimal") => "Minimal",
        Some("low") => "Low",
        Some("medium") => "Medium",
        Some("high") => "High",
        Some("xhigh") => "Extra high",
        Some("max") => "Max",
        _ => "Auto",
    })
}

#[derive(Clone, Copy, Default)]
pub(super) struct Reasoning {
    pub level: Option<&'static str>,
    pub supported: bool,
}

impl Reasoning {
    pub fn apply(self, provider: Provider, model: &str, body: &mut Value) {
        if !self.supported {
            return;
        }
        let level = self.level;
        match provider {
            Provider::OpenAi | Provider::Codex => {
                if level != Some("none") {
                    body["reasoning"]["summary"] = json!("auto");
                }
                if let Some(level) = level {
                    body["reasoning"]["effort"] = json!(level);
                }
            }
            Provider::OpenAiChat | Provider::Compatible | Provider::OpenCode => {
                if let Some(level) = level {
                    body["reasoning_effort"] = json!(level);
                }
            }
            Provider::Kilo => {
                if let Some(level) = level {
                    body["reasoning"] = json!({"effort":level});
                }
            }
            Provider::Anthropic | Provider::Claude => {
                if !model.starts_with("claude-opus-4-5") {
                    body["thinking"] = json!({"type":"adaptive","display":"summarized"});
                }
                if let Some(level) = level {
                    body["output_config"]["effort"] = json!(level);
                }
            }
            Provider::Gemini => {
                let mut config = json!({"includeThoughts":level != Some("none")});
                if let Some(level) = level {
                    if model.starts_with("gemini-2.5-") {
                        config["thinkingBudget"] = json!(match level {
                            "none" => 0,
                            "low" => 4096,
                            "medium" => 8192,
                            _ => 16384,
                        });
                    } else {
                        config["thinkingLevel"] = json!(level.to_ascii_uppercase());
                    }
                }
                body["generationConfig"]["thinkingConfig"] = config;
            }
            Provider::Ultra => {
                body["generation_config"]["thinking_summaries"] = json!("auto");
                if let Some(level) = level {
                    body["generation_config"]["thinking_level"] = json!(level);
                }
            }
            Provider::Antigravity => {
                let level = level.unwrap_or("low");
                body["model"] = json!(format!("{model}-{level}"));
                let thinking = if level == "xhigh" {
                    json!(100)
                } else {
                    json!(level.to_ascii_uppercase())
                };
                body["request"]["generationConfig"]["thinkingConfig"] =
                    json!({"includeThoughts":true,"thinkingLevel":thinking});
            }
            Provider::Devin => {}
        }
    }
}
