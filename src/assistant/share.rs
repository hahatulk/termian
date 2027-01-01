use super::report::Report;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::io::{self, BufRead, Read, Write};
use std::path::{Path, PathBuf};

const TTL: i64 = 900;
const TOOL: &str = "termian_snapshot";

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Snapshot {
    created: i64,
    summary: String,
}

fn path() -> io::Result<PathBuf> {
    let dir = dirs::data_local_dir().ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
    Ok(dir.join("termian-native").join("assistant-summary.json"))
}

fn read(path: &Path, now: i64) -> Option<String> {
    let file = std::fs::File::open(path).ok()?;
    let snapshot: Snapshot = serde_json::from_reader(file.take(16384)).ok()?;
    let age = now.checked_sub(snapshot.created)?;
    ((0..TTL).contains(&age) && !snapshot.summary.is_empty()).then_some(snapshot.summary)
}

pub fn publish(report: &Report) -> io::Result<()> {
    let summary = report.summary();
    if summary.is_empty() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let path = path()?;
    let dir = path.parent().ok_or(io::ErrorKind::NotFound)?;
    std::fs::create_dir_all(dir)?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    let snapshot = Snapshot {
        created: chrono::Utc::now().timestamp(),
        summary,
    };
    serde_json::to_writer(&mut tmp, &snapshot)?;
    tmp.as_file().sync_all()?;
    tmp.persist(path)?;
    Ok(())
}

pub fn revoke() -> io::Result<()> {
    match std::fs::remove_file(path()?) {
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

fn handle(
    request: Value,
    initialized: &mut bool,
    load: impl FnOnce() -> Option<String>,
) -> Option<Value> {
    let id = request.get("id")?;
    let error = |code: i32, message: &str| {
        Some(json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}}))
    };
    if request["jsonrpc"] != "2.0" || !(id.is_number() || id.is_string()) {
        return error(-32600, "Invalid request");
    }
    let params = &request["params"];
    let result = match request["method"].as_str()? {
        "initialize" => {
            let Some(version) = params["protocolVersion"].as_str() else {
                return error(-32602, "Missing protocol version");
            };
            let version = match version {
                "2025-03-26" | "2025-06-18" => version,
                _ => "2025-11-25",
            };
            *initialized = true;
            json!({"protocolVersion":version,"capabilities":{"tools":{}},"serverInfo":{"name":"Termian","version":env!("CARGO_PKG_VERSION")}})
        }
        "ping" => json!({}),
        _ if !*initialized => return error(-32600, "Initialize first"),
        "tools/list" => json!({"tools":[{
            "name":TOOL,
            "description":"Read the server summary shared in Termian during the last 15 minutes.",
            "inputSchema":{"type":"object","properties":{},"additionalProperties":false},
            "annotations":{"readOnlyHint":true}
        }]}),
        "tools/call"
            if params["name"] == TOOL
                && params
                    .get("arguments")
                    .is_none_or(|args| args == &json!({})) =>
        {
            let text = load();
            json!({"isError":text.is_none(),"content":[{"type":"text","text":text.as_deref().unwrap_or("No active server summary.")}]})
        }
        "tools/call" => return error(-32602, "Unknown tool or invalid arguments"),
        _ => return error(-32601, "Method not found"),
    };
    Some(json!({"jsonrpc":"2.0","id":id,"result":result}))
}

pub fn run() -> io::Result<()> {
    let path = path()?;
    let mut input = io::stdin().lock();
    let mut output = io::stdout().lock();
    let mut initialized = false;
    let mut line = Vec::new();
    loop {
        line.clear();
        if input.by_ref().take(65537).read_until(b'\n', &mut line)? == 0 {
            return Ok(());
        }
        if line.len() > 65536 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let response = match serde_json::from_slice(&line) {
            Ok(request) => handle(request, &mut initialized, || {
                read(&path, chrono::Utc::now().timestamp())
            }),
            Err(_) => Some(
                json!({"jsonrpc":"2.0","id":null,"error":{"code":-32700,"message":"Parse error"}}),
            ),
        };
        if let Some(response) = response {
            writeln!(output, "{response}")?;
            output.flush()?;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_current_explicit_snapshot_can_be_read() {
        let file = tempfile::NamedTempFile::new().unwrap();
        serde_json::to_writer(
            file.as_file(),
            &Snapshot {
                created: 10,
                summary: "test".into(),
            },
        )
        .unwrap();
        assert_eq!(read(file.path(), 9), None);
        assert_eq!(read(file.path(), 909).as_deref(), Some("test"));
        assert_eq!(read(file.path(), 910), None);
        let mut call = json!({"id":1,"jsonrpc":"2.0","method":"tools/call","params":{"name":TOOL}});
        assert!(handle(call.clone(), &mut false, || panic!()).unwrap()["error"].is_object());
        call["params"]["arguments"] = json!({"path":"arbitrary"});
        assert!(handle(call, &mut true, || panic!()).unwrap()["error"].is_object());
    }
}
