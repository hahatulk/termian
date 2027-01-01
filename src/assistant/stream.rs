use super::{early, invalid, provider_text, response, tr, Provider, Value};
use std::time::Instant;

pub enum Delta {
    Summary(String),
    Answer(String),
}

pub struct Progress {
    pub summary: String,
    pub partial: String,
    pub effort: Option<&'static str>,
    pub expanded: bool,
    started: Instant,
    seconds: Option<u64>,
}

impl Progress {
    pub fn new(effort: Option<&'static str>) -> Self {
        Self {
            summary: String::new(),
            partial: String::new(),
            effort,
            expanded: false,
            started: Instant::now(),
            seconds: None,
        }
    }

    pub fn push(&mut self, delta: Delta) {
        match delta {
            Delta::Summary(text) => {
                self.seconds = None;
                self.summary.push_str(&text);
            }
            Delta::Answer(text) => {
                if self.seconds.is_none() {
                    self.seconds = Some(self.started.elapsed().as_secs());
                    self.expanded = false;
                }
                self.partial.push_str(&text);
            }
        }
    }

    pub fn finish(mut self) -> Self {
        self.seconds
            .get_or_insert_with(|| self.started.elapsed().as_secs());
        self.expanded = false;
        self.partial = String::new();
        self
    }

    pub fn label(&self) -> String {
        let elapsed = self.started.elapsed().as_secs();
        if self.summary.trim().is_empty() {
            if self.seconds.is_some() {
                String::new()
            } else {
                ui_format!(
                    "Waiting for server · {}s",
                    "Ожидание сервера · {} с",
                    elapsed
                )
            }
        } else if let Some(seconds) = self.seconds {
            ui_format!("Thought for {}s", "Думал {} с", seconds)
        } else if elapsed == 0 {
            tr("Thinking…").to_owned()
        } else {
            ui_format!("Thinking · {}s", "Думает · {} с", elapsed)
        }
    }

    pub fn preview(&self) -> String {
        if self.expanded {
            self.summary.clone()
        } else if self.seconds.is_some() {
            String::new()
        } else {
            let mut lines: Vec<_> = self
                .summary
                .lines()
                .rev()
                .filter(|l| !l.trim().is_empty())
                .take(3)
                .collect();
            lines.reverse();
            lines.join("\n")
        }
    }
}

#[derive(Default)]
pub(super) struct ChatStream {
    provider: Provider,
    line: Vec<u8>,
    data: Vec<u8>,
    pub(super) answer: String,
    summary: String,
    ended: bool,
    received: usize,
}

impl ChatStream {
    pub(super) fn new(provider: Provider) -> Self {
        Self {
            provider,
            ..Default::default()
        }
    }

    pub(super) fn push(&mut self, bytes: &[u8]) -> Result<bool, String> {
        if bytes.len() > 1_048_576 - self.received {
            return Err(invalid());
        }
        self.received += bytes.len();
        for &byte in bytes {
            if byte != b'\n' {
                self.line.push(byte);
                continue;
            }
            if self.line.last() == Some(&b'\r') {
                self.line.pop();
            }
            if let Some(part) = self.line.strip_prefix(b"data:") {
                if !self.data.is_empty() {
                    self.data.push(b'\n');
                }
                self.data
                    .extend_from_slice(part.strip_prefix(b" ").unwrap_or(part));
            } else if self.line.is_empty() && !self.data.is_empty() {
                if self.data == b"[DONE]"
                    && matches!(
                        self.provider,
                        Provider::Compatible
                            | Provider::OpenAiChat
                            | Provider::OpenCode
                            | Provider::Kilo
                    )
                {
                    return Ok(true);
                }
                let event: Value = serde_json::from_slice(&self.data).map_err(|_| invalid())?;
                self.data.clear();
                if self.event(&event)? {
                    return Ok(true);
                }
            }
            self.line.clear();
        }
        Ok(false)
    }

    fn event(&mut self, event: &Value) -> Result<bool, String> {
        if !event["error"].is_null() {
            return Err(invalid());
        }
        match self.provider {
            Provider::OpenAi | Provider::Codex => match event["type"].as_str() {
                Some("response.output_text.delta") => self
                    .answer
                    .push_str(event["delta"].as_str().ok_or_else(invalid)?),
                Some("response.reasoning_summary_part.added") if !self.summary.is_empty() => {
                    self.summary.push('\n')
                }
                Some("response.reasoning_summary_text.delta") => self
                    .summary
                    .push_str(event["delta"].as_str().ok_or_else(invalid)?),
                Some("response.completed")
                    if event["response"].is_object()
                        && event["response"]["error"].is_null()
                        && (event["response"]["status"].is_null()
                            || event["response"]["status"] == "completed") =>
                {
                    if self.answer.is_empty() {
                        self.answer = provider_text(Provider::OpenAi, &event["response"])?;
                    }
                    return Ok(true);
                }
                Some(
                    "response.completed" | "response.failed" | "response.incomplete" | "error",
                ) => return Err(early()),
                _ => {}
            },
            Provider::Claude | Provider::Anthropic => match event["type"].as_str() {
                Some("content_block_delta") => match event["delta"]["type"].as_str() {
                    Some("text_delta") => self
                        .answer
                        .push_str(event["delta"]["text"].as_str().ok_or_else(invalid)?),
                    Some("thinking_delta") => self
                        .summary
                        .push_str(event["delta"]["thinking"].as_str().ok_or_else(invalid)?),
                    _ => {}
                },
                Some("message_delta") if !event["delta"]["stop_reason"].is_null() => {
                    if event["delta"]["stop_reason"] != "end_turn" {
                        return Err(early());
                    }
                    self.ended = true;
                }
                Some("message_stop") if self.ended => return Ok(true),
                Some("message_stop" | "error") => return Err(early()),
                _ => {}
            },
            Provider::Ultra => match event["event_type"].as_str() {
                Some("step.delta") => match event["delta"]["type"].as_str() {
                    Some("thought_summary") => self.summary.push_str(
                        event["delta"]["content"]["text"]
                            .as_str()
                            .ok_or_else(invalid)?,
                    ),
                    Some("text") => self
                        .answer
                        .push_str(event["delta"]["text"].as_str().ok_or_else(invalid)?),
                    _ => {}
                },
                Some("interaction.completed") if event["interaction"]["status"] == "completed" => {
                    return Ok(true)
                }
                Some("interaction.completed" | "error") => return Err(early()),
                _ => {}
            },
            Provider::Gemini | Provider::Antigravity => {
                let response = event.get("response").unwrap_or(event);
                let candidate = &response["candidates"][0];
                if let Some(parts) = candidate["content"]["parts"].as_array() {
                    for part in parts {
                        if let Some(text) = part["text"].as_str() {
                            if part["thought"] == true {
                                self.summary.push_str(text);
                            } else {
                                self.answer.push_str(text);
                            }
                        }
                    }
                }
                if let Some(reason) = candidate["finishReason"].as_str() {
                    return if reason == "STOP" {
                        Ok(true)
                    } else {
                        Err(early())
                    };
                }
            }
            _ => {
                let choices = event
                    .get("choices")
                    .and_then(Value::as_array)
                    .ok_or_else(invalid)?;
                if let Some(choice) = choices.first() {
                    let finished = match choice.get("finish_reason") {
                        None | Some(Value::Null) => false,
                        Some(Value::String(reason)) if reason == "stop" => true,
                        Some(Value::String(_)) => return Err(early()),
                        _ => return Err(invalid()),
                    };
                    if let Some(summary) = [
                        "reasoning_summary",
                        "reasoning_content",
                        "reasoning",
                        "reasoning_text",
                    ]
                    .iter()
                    .find_map(|field| choice["delta"][*field].as_str())
                    {
                        self.summary.push_str(summary);
                    }
                    match choice.get("delta") {
                        Some(Value::Object(delta)) => match delta.get("content") {
                            Some(Value::String(text)) => self.answer.push_str(text),
                            None | Some(Value::Null) => {}
                            _ => return Err(invalid()),
                        },
                        None | Some(Value::Null) if finished => {}
                        _ => return Err(invalid()),
                    }
                }
            }
        }
        Ok(false)
    }
}

pub(super) async fn stream_reply(
    provider: Provider,
    mut reply: reqwest::Response,
    mut on_delta: impl FnMut(Delta),
) -> Result<String, String> {
    let mime = reply
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(';').next())
        .unwrap_or_default()
        .trim();
    if mime.eq_ignore_ascii_case("application/json")
        || (!provider.subscription() && !mime.eq_ignore_ascii_case("text/event-stream"))
    {
        let value = response(reply).await?;
        let protocol = if provider == Provider::Claude {
            Provider::Anthropic
        } else {
            provider
        };
        return provider_text(protocol, &value);
    }
    let mut stream = ChatStream::new(provider);
    while let Some(chunk) = reply.chunk().await.map_err(|_| invalid())? {
        let summary = stream.summary.len();
        let start = stream.answer.len();
        let done = stream.push(&chunk)?;
        if stream.summary.len() > summary {
            on_delta(Delta::Summary(stream.summary[summary..].to_owned()));
        }
        if stream.answer.len() > start {
            on_delta(Delta::Answer(stream.answer[start..].to_owned()));
        }
        if done {
            if stream.answer.trim().is_empty() {
                return Err(invalid());
            }
            return Ok(stream.answer);
        }
    }
    Err(early())
}
