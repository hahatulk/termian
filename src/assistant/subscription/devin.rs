use super::{early, invalid, post, response_bytes, send, Uuid, Value};
pub const DEVIN_DEFAULT_BASE_URL: &str = "https://server.codeium.com";

const CHAT_MESSAGE_PATH: &str = "/exa.api_server_pb.ApiServerService/GetChatMessage";
const GET_USER_JWT_PATH: &str = "/exa.auth_pb.AuthService/GetUserJwt";
pub const DEVIN_SESSION_TOKEN_PREFIX: &str = "devin-session-token$";
const DEVIN_DEFAULT_STOP_PATTERNS: [&str; 5] = [
    "<|user|>",
    "<|bot|>",
    "<|context_request|>",
    "<|endoftext|>",
    "<|end_of_turn|>",
];
const REQUEST_TYPE_CASCADE: u64 = 5;
const PLANNER_MODE_DEFAULT: u64 = 1;
const CACHE_EPHEMERAL: u64 = 1;
mod wire {
    pub fn varint(out: &mut Vec<u8>, mut v: u64) {
        loop {
            let b = (v & 0x7f) as u8;
            v >>= 7;
            if v == 0 {
                out.push(b);
                return;
            }
            out.push(b | 0x80);
        }
    }

    fn tag(out: &mut Vec<u8>, field: u32, wire_type: u8) {
        varint(out, ((field as u64) << 3) | wire_type as u64);
    }

    pub fn varint_field(out: &mut Vec<u8>, field: u32, v: u64) {
        if v == 0 {
            return;
        }
        tag(out, field, 0);
        varint(out, v);
    }

    pub fn double_field(out: &mut Vec<u8>, field: u32, v: f64) {
        if v == 0.0 {
            return;
        }
        tag(out, field, 1);
        out.extend_from_slice(&v.to_le_bytes());
    }

    pub fn bytes_field(out: &mut Vec<u8>, field: u32, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        tag(out, field, 2);
        varint(out, bytes.len() as u64);
        out.extend_from_slice(bytes);
    }

    pub fn string_field(out: &mut Vec<u8>, field: u32, s: &str) {
        bytes_field(out, field, s.as_bytes());
    }

    pub fn message_field(out: &mut Vec<u8>, field: u32, body: &[u8]) {
        bytes_field(out, field, body);
    }
    pub fn read_varint(buf: &[u8], mut pos: usize) -> Option<(u64, usize)> {
        let mut v = 0u64;
        let mut shift = 0u32;
        loop {
            let b = *buf.get(pos)?;
            pos += 1;
            if shift == 63 && b > 1 {
                return None;
            }
            v |= ((b & 0x7f) as u64) << shift;
            if b & 0x80 == 0 {
                return Some((v, pos));
            }
            shift += 7;
            if shift >= 64 {
                return None;
            }
        }
    }
}
fn frame_connect(body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(5 + body.len());
    out.push(0);
    out.extend_from_slice(&(body.len() as u32).to_be_bytes());
    out.extend_from_slice(body);
    out
}
fn devin_os() -> &'static str {
    match std::env::consts::OS {
        "macos" => "darwin",
        "windows" => "windows",
        _ => "linux",
    }
}

pub fn normalize_session_token(api_key: &str) -> String {
    if api_key.is_empty() {
        return String::new();
    }
    if api_key.starts_with(DEVIN_SESSION_TOKEN_PREFIX) {
        api_key.to_string()
    } else {
        format!("{DEVIN_SESSION_TOKEN_PREFIX}{api_key}")
    }
}

fn metadata_cli(api_key: &str, user_jwt: &str) -> Vec<u8> {
    let mut m = Vec::new();
    wire::string_field(&mut m, 1, "devin-cli");
    wire::string_field(&mut m, 2, "3000.6.2");
    wire::string_field(&mut m, 3, &normalize_session_token(api_key));
    wire::string_field(&mut m, 4, "en");
    wire::string_field(&mut m, 5, devin_os());
    wire::string_field(&mut m, 7, "3000.6.2");
    wire::string_field(&mut m, 12, "chisel");
    wire::string_field(&mut m, 21, user_jwt);
    wire::string_field(&mut m, 28, "chisel");
    m
}
fn encode_completion_config() -> Vec<u8> {
    let mut b = Vec::new();
    wire::varint_field(&mut b, 1, 1);
    wire::varint_field(&mut b, 2, 8192);
    wire::varint_field(&mut b, 3, 200);
    wire::double_field(&mut b, 5, 0.4);
    wire::double_field(&mut b, 6, 0.4);
    wire::varint_field(&mut b, 7, 50);
    wire::double_field(&mut b, 8, 1.0);
    for s in DEVIN_DEFAULT_STOP_PATTERNS {
        wire::string_field(&mut b, 9, s);
    }
    wire::double_field(&mut b, 11, 1.0);
    b
}
fn encode_chat_request(key: &str, jwt: &str, model: &str, messages: &[Value]) -> Vec<u8> {
    let mut b = encode_metadata_request(&metadata_cli(key, jwt));
    wire::string_field(
        &mut b,
        2,
        messages[0]["content"].as_str().unwrap_or_default(),
    );
    for m in &messages[1..] {
        let mut prompt = Vec::new();
        wire::string_field(&mut prompt, 1, &Uuid::new_v4().to_string());
        wire::varint_field(&mut prompt, 2, if m["role"] == "assistant" { 2 } else { 1 });
        wire::string_field(&mut prompt, 3, m["content"].as_str().unwrap_or_default());
        wire::message_field(&mut b, 3, &prompt);
    }
    wire::varint_field(&mut b, 7, REQUEST_TYPE_CASCADE);
    wire::message_field(&mut b, 8, &encode_completion_config());
    wire::varint_field(&mut b, 11, 1);
    let mut choice = Vec::new();
    wire::string_field(&mut choice, 1, "auto");
    wire::message_field(&mut b, 12, &choice);
    let mut cache = Vec::new();
    wire::varint_field(&mut cache, 1, CACHE_EPHEMERAL);
    wire::message_field(&mut b, 13, &cache);
    wire::string_field(&mut b, 16, &Uuid::new_v4().to_string());
    wire::varint_field(&mut b, 20, PLANNER_MODE_DEFAULT);
    wire::string_field(&mut b, 21, model);
    wire::string_field(&mut b, 22, &Uuid::new_v4().to_string());
    b
}
fn encode_metadata_request(metadata: &[u8]) -> Vec<u8> {
    let mut b = Vec::new();
    wire::message_field(&mut b, 1, metadata);
    b
}

fn decode(buf: &[u8], field: u64) -> Result<String, String> {
    let mut pos = 0;
    let mut result = String::new();
    while pos < buf.len() {
        let tag;
        (tag, pos) = wire::read_varint(buf, pos).ok_or_else(invalid)?;
        let number = tag >> 3;
        let size = match tag & 7 {
            0 => {
                let value;
                (value, pos) = wire::read_varint(buf, pos).ok_or_else(invalid)?;
                if field == 3 && number == 5 && matches!(value, 3 | 11 | 13) {
                    return Err(early());
                }
                continue;
            }
            1 => 8,
            5 => 4,
            2 => {
                let size;
                (size, pos) = wire::read_varint(buf, pos).ok_or_else(invalid)?;
                usize::try_from(size).map_err(|_| invalid())?
            }
            _ => return Err(invalid()),
        };
        let end = pos
            .checked_add(size)
            .filter(|&n| n <= buf.len())
            .ok_or_else(invalid)?;
        if number == field && tag & 7 == 2 {
            result.push_str(std::str::from_utf8(&buf[pos..end]).map_err(|_| invalid())?);
        }
        pos = end;
    }
    Ok(result)
}

pub(super) async fn ask(key: &str, model: &str, messages: &[Value], mut on_delta: impl FnMut(super::Delta)) -> Result<String, String> {
    let rpc = |path: &str, content: &str| -> Result<_, String> {
        Ok(post(&format!("{DEVIN_DEFAULT_BASE_URL}{path}"), "")?
            .header("content-type", content)
            .header("connect-protocol-version", "1")
            .header("accept-encoding", "identity"))
    };
    let auth = rpc(GET_USER_JWT_PATH, "application/proto")?
        .body(encode_metadata_request(&metadata_cli(key, "")));
    let jwt = decode(&response_bytes(send(auth).await?, 65536).await?, 1)?;
    if jwt.is_empty() {
        return Err(invalid());
    }
    let body = encode_chat_request(key, &jwt, model, messages);
    let chat = rpc(CHAT_MESSAGE_PATH, "application/connect+proto")?.body(frame_connect(&body));
    let mut reply = send(chat).await?;
    let mut frames = Vec::new();
    let mut cursor = 0;
    let mut result = String::new();
    while let Some(bytes) = reply.chunk().await.map_err(|_| invalid())? {
        if bytes.len() > 1_048_576 - frames.len() {
            return Err(invalid());
        }
        frames.extend_from_slice(&bytes);
        while frames.len() - cursor >= 5 {
            let frame = &frames[cursor..];
            let len = u32::from_be_bytes(frame[1..5].try_into().unwrap()) as usize;
            let Some(payload) = frame[5..].get(..len) else { break };
            cursor += 5 + len;
            match frame[0] {
                0 => {
                    let part = decode(payload, 3)?;
                    if !part.is_empty() {
                        result.push_str(&part);
                        on_delta(super::Delta::Answer(part));
                    }
                }
                2 => {
                    let end: Value = serde_json::from_slice(payload).map_err(|_| invalid())?;
                    if cursor != frames.len() || !end.is_object() || !end["error"].is_null() || result.trim().is_empty() {
                        return Err(early());
                    }
                    return Ok(result);
                }
                _ => return Err(invalid()),
            }
        }
    }
    Err(early())
}
