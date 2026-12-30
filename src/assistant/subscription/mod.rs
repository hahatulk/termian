mod devin;
mod login;

use super::{json, request, response, response_bytes, send, stream_reply, tr, Provider, Value};
pub use login::{Account, Login};
use uuid::Uuid;

fn invalid() -> String {
    tr("Invalid model response").into()
}
fn early() -> String {
    tr("The response ended early. Send the message again.").into()
}

fn post(url: &str, key: &str) -> Result<reqwest::RequestBuilder, String> {
    request(Provider::Compatible, url, key, reqwest::Method::POST, &[])
}

async fn project(key: &str) -> Result<(&'static str, String), String> {
    let mut error = invalid();
    for host in [
        "https://daily-cloudcode-pa.googleapis.com",
        "https://cloudcode-pa.googleapis.com",
    ] {
        let req =
            post(&format!("{host}/v1internal:loadCodeAssist"), key)?.header("user-agent", agent());
        let reply = match send(req.json(&json!({"metadata":{"ideType":"ANTIGRAVITY"}}))).await {
            Ok(reply) => reply,
            Err(e) => {
                error = e;
                continue;
            }
        };
        let data = response(reply).await?;
        for name in [
            "antigravityProjectId",
            "projectId",
            "backendProjectId",
            "userDefinedCloudaicompanionProject",
            "cloudaicompanionProject",
            "project",
        ] {
            let item = &data[name];
            if let Some(id) = item
                .as_str()
                .or_else(|| item["id"].as_str())
                .filter(|s| !s.is_empty())
            {
                return Ok((host, id.to_owned()));
            }
        }
    }
    Err(error)
}

fn agent() -> String {
    let os = match std::env::consts::OS {
        "macos" => "darwin",
        other => other,
    };
    let arch = match std::env::consts::ARCH {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        other => other,
    };
    format!("antigravity/cli/1.5.26 (aidev_client; os_type={os}; arch={arch}; cl=1038183979; auth_method=consumer)")
}

const VERSION: &str = "0.169.0";

fn codex(
    key: &str,
    method: reqwest::Method,
    path: &str,
) -> Result<reqwest::RequestBuilder, String> {
    let mut req = request(
        Provider::Compatible,
        "https://chatgpt.com/backend-api/codex",
        key,
        method,
        &[path],
    )?
    .header("OpenAI-Beta", "responses=experimental")
    .header("originator", "codex_cli_rs")
    .header("version", VERSION);
    if let Some(payload) = login::claims(key) {
        let auth = &payload["https://api.openai.com/auth"];
        if let Some(id) = auth["chatgpt_account_id"].as_str() {
            req = req.header("chatgpt-account-id", id)
        }
        if let Some(region) = auth["chatgpt_data_residency"]
            .as_str()
            .or_else(|| auth["chatgpt_compute_residency"].as_str())
        {
            req = req.header("x-openai-internal-codex-residency", region);
        }
    }
    Ok(req)
}

fn claude(
    key: &str,
    method: reqwest::Method,
    path: &str,
) -> Result<reqwest::RequestBuilder, String> {
    Ok(request(
        Provider::Compatible,
        "https://api.anthropic.com/v1",
        key,
        method,
        &[path],
    )?
    .header("anthropic-version", "2023-06-01")
    .header("anthropic-beta", "oauth-2025-04-20"))
}

pub(super) async fn models(provider: Provider, key: &str) -> Result<Vec<String>, String> {
    if key.is_empty() {
        return Err(tr("Log in").into());
    }
    let mut ids: Vec<String> = match provider {
        Provider::Codex | Provider::Claude => {
            let req = if provider == Provider::Codex {
                codex(key, reqwest::Method::GET, "models")?.query(&[("client_version", VERSION)])
            } else {
                claude(key, reqwest::Method::GET, "models")?.query(&[("limit", "100")])
            };
            let data = response(send(req).await?).await?;
            data.get("models")
                .or_else(|| data.get("data"))
                .and_then(Value::as_array)
                .ok_or_else(invalid)?
                .iter()
                .filter_map(|m| m["slug"].as_str().or_else(|| m["id"].as_str()))
                .map(str::to_owned)
                .collect()
        }
        Provider::Antigravity => {
            let (host, project) = project(key).await?;
            let req = post(&format!("{host}/v1internal:fetchAvailableModels"), key)?
                .header("user-agent", agent());
            let data = response(send(req.json(&json!({"project":project}))).await?).await?;
            data["models"]
                .as_object()
                .ok_or_else(invalid)?
                .keys()
                .filter(|id| {
                    (id.starts_with("gemini-")
                        || id.starts_with("claude-")
                        || id.starts_with("gpt-oss-"))
                        && !id.contains(char::is_whitespace)
                        && !id.to_ascii_lowercase().contains("image")
                })
                .cloned()
                .collect()
        }
        Provider::Ultra => [
            "gemini-4-hydrogen",
            "gemini-4-neon",
            "gemini-4-carbon",
            "gemini-3.5-flash-lite",
        ]
        .map(String::from)
        .to_vec(),
        Provider::Devin => ["swe-1-6", "swe-1-6-fast"].map(String::from).to_vec(),
        _ => return Err(invalid()),
    };
    ids.retain(|id| provider.accepts_model(id));
    ids.sort_unstable();
    ids.dedup();
    Ok(ids)
}

pub(super) async fn ask(
    provider: Provider,
    key: &str,
    model: &str,
    messages: &[Value],
    on_text: impl FnMut(&str),
) -> Result<String, String> {
    if key.trim().is_empty() {
        return Err(tr("Log in").into());
    }
    let system = &messages[0]["content"];
    let history = &messages[1..];
    let (req, body) = match provider {
        Provider::Codex => {
            let session = Uuid::new_v4().to_string();
            let req = codex(key, reqwest::Method::POST, "responses")?
                .header("session_id", &session)
                .header("conversation_id", &session)
                .header("x-client-request-id", &session);
            (
                req,
                json!({"model":model,"store":false,"stream":true,"instructions":system,"input":history,"tools":[]}),
            )
        }
        Provider::Claude => {
            let req = claude(key, reqwest::Method::POST, "messages")?.query(&[("beta", "true")]);
            let body = json!({"model":model,"system":system,"messages":history,"max_tokens":8192});
            return super::provider_text(
                Provider::Anthropic,
                &response(send(req.json(&body)).await?).await?,
            );
        }
        Provider::Ultra => {
            let input: Vec<_> = history
                .iter()
                .map(|m| {
                    json!({
                        "type":if m["role"]=="assistant"{"model_output"}else{"user_input"},
                        "content":[{"type":"text","text":m["content"]}]
                    })
                })
                .collect();
            (post("https://generativelanguage.googleapis.com/v1beta/interactions:createPerUserQuota",key)?,
            json!({"model":model,"store":false,"stream":true,"system_instruction":system,"input":input,"generation_config":{}}))
        }
        Provider::Antigravity => {
            let model = match model {
                "gemini-4-neon" | "gemini-4-hydrogen" | "gemini-4-argon" | "gemini-3.8-flash"
                | "claude-opus-5-5" | "claude-sonnet-5-5" => format!("{model}-low"),
                "gpt-oss-120b" => format!("{model}-medium"),
                _ => model.to_owned(),
            };
            let (host, project) = project(key).await?;
            let req = post(&format!("{host}/v1internal:streamGenerateContent"), key)?
                .query(&[("alt", "sse")])
                .header("user-agent", agent());
            let contents:Vec<_>=history.iter().map(|m|json!({
                "role":if m["role"]=="assistant"{"model"}else{"user"},"parts":[{"text":m["content"]}]
            })).collect();
            (
                req,
                json!({"project":project,"model":model,"requestType":"agent","userAgent":"antigravity",
            "requestId":Uuid::new_v4(),"request":{"sessionId":Uuid::new_v4(),"contents":contents,
            "systemInstruction":{"role":"user","parts":[{"text":system}]},"generationConfig":{"maxOutputTokens":8192}}}),
            )
        }
        Provider::Devin => return devin::ask(key, model, messages).await,
        _ => return Err(invalid()),
    };
    stream_reply(
        provider,
        send(req.header("accept", "text/event-stream").json(&body)).await?,
        on_text,
    )
    .await
}

pub(super) fn event(provider: Provider, event: &Value, text: &mut String) -> Result<bool, String> {
    if !event["error"].is_null() {
        return Err(invalid());
    }
    match provider {
        Provider::Codex => match event["type"].as_str() {
            Some("response.output_text.delta") => {
                text.push_str(event["delta"].as_str().ok_or_else(invalid)?)
            }
            Some("response.completed")
                if event["response"].is_object()
                    && event["response"]["error"].is_null()
                    && (event["response"]["status"].is_null()
                        || event["response"]["status"] == "completed") =>
            {
                return Ok(true)
            }
            Some("response.completed" | "response.failed" | "response.incomplete" | "error") => {
                return Err(early())
            }
            _ => {}
        },
        Provider::Ultra => match event["event_type"].as_str() {
            Some("step.delta") if event["delta"]["type"] == "text" => {
                text.push_str(event["delta"]["text"].as_str().ok_or_else(invalid)?)
            }
            Some("interaction.completed") if event["interaction"]["status"] == "completed" => {
                return Ok(true)
            }
            Some("interaction.completed" | "error") => return Err(early()),
            _ => {}
        },
        Provider::Antigravity => {
            let response = event.get("response").unwrap_or(event);
            let candidate = &response["candidates"][0];
            if let Some(parts) = candidate["content"]["parts"].as_array() {
                for part in parts {
                    if part["thought"] != true {
                        if let Some(delta) = part["text"].as_str() {
                            text.push_str(delta)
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
        _ => return Err(invalid()),
    }
    Ok(false)
}
