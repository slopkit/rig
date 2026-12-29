//! The Thread's tools over standard input and output, for a harness that
//! starts MCP servers itself. Each request goes on to the server with the token
//! that is in the file at that moment.
//!
//! A harness asks for the list of tools when its session starts, and at that
//! time Pile has not uploaded a token yet. Pile tells anybody what its tools
//! are, so `initialize` and `tools/list` go without one then. A server that
//! refuses that, or cannot be reached, must not leave the harness without an
//! answer: it gets what the server said last, and is told when there is
//! something better.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use reqwest::{Client, header};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::sync::Mutex;

use crate::pile;

const LINE: u64 = 8 * 1024 * 1024;
const PROTOCOL: &str = "2025-06-18";

struct Tools {
    http: Client,
    address: String,
    /// The last list of tools, from this session or the one before a restart.
    kept: PathBuf,
    out: Mutex<tokio::io::Stdout>,
    /// The harness has a list that is not the server's.
    waits: Mutex<bool>,
}

pub async fn run() -> Result<(), String> {
    let (server, address) = (pile::server()?, pile::need("PILE_MCP")?);
    if !address.starts_with(server.as_str()) {
        return Err("PILE_MCP is not an address of the server in PILE_URL".into());
    }
    let cache = pile::env("XDG_CACHE_HOME").map(PathBuf::from).or_else(|| Some(PathBuf::from(pile::env("HOME")?).join(".cache")));
    let tools = Arc::new(Tools {
        http: pile::client()?,
        address,
        kept: cache.unwrap_or_else(std::env::temp_dir).join("pile/tools.json"),
        out: Mutex::new(tokio::io::stdout()),
        waits: Mutex::new(false),
    });
    let mut from = BufReader::new(tokio::io::stdin());
    loop {
        let mut line = Vec::new();
        let n = (&mut from).take(LINE).read_until(b'\n', &mut line).await.map_err(|e| e.to_string())?;
        if n == 0 {
            return Ok(());
        }
        let Some(said) = serde_json::from_slice::<Value>(&line).ok().filter(Value::is_object) else {
            tools.say(&no(&Value::Null, -32700, "this is not one JSON message on one line")).await;
            continue;
        };
        // A question to a person can take long, and the other calls go on.
        let tools = tools.clone();
        tokio::spawn(async move {
            if let Some(answer) = tools.answer(&said).await {
                tools.say(&answer).await;
            }
        });
    }
}

fn no(id: &Value, code: i32, why: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": why } })
}

impl Tools {
    async fn say(&self, message: &Value) {
        let mut out = self.out.lock().await;
        let _ = out.write_all(format!("{message}\n").as_bytes()).await;
        let _ = out.flush().await;
    }

    async fn answer(self: &Arc<Self>, said: &Value) -> Option<Value> {
        // Nobody waits for an answer to a notification, and the server keeps
        // no session that has to hear of one.
        let id = said.get("id").filter(|_| said.get("method").is_some())?;
        Some(match said["method"].as_str() {
            Some("initialize") => self.initialize(id, said).await,
            Some("tools/list") => self.list(id, said).await,
            Some("ping") => json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
            _ => self.ask(said, Duration::from_secs(600)).await.unwrap_or_else(|why| no(id, -32000, &why)),
        })
    }

    async fn initialize(&self, id: &Value, said: &Value) -> Value {
        let mut answer = self.ask(said, Duration::from_secs(5)).await.ok().filter(|a| a["result"].is_object()).unwrap_or_else(|| {
            let version = said["params"]["protocolVersion"].as_str().unwrap_or(PROTOCOL);
            json!({ "jsonrpc": "2.0", "id": id, "result": { "protocolVersion": version, "capabilities": {}, "serverInfo": { "name": "pile", "version": "0" } } })
        });
        // Ours to say: the list can change under the harness here.
        answer["result"]["capabilities"]["tools"] = json!({ "listChanged": true });
        answer
    }

    async fn list(self: &Arc<Self>, id: &Value, said: &Value) -> Value {
        if let Ok(answer) = self.ask(said, Duration::from_secs(5)).await
            && answer["result"]["tools"].is_array()
        {
            self.keep(&answer["result"]);
            return answer;
        }
        let kept = std::fs::read(&self.kept).ok().and_then(|t| serde_json::from_slice::<Value>(&t).ok());
        let given = kept.filter(|k| k["tools"].is_array()).unwrap_or_else(|| json!({ "tools": [] }));
        let mut waits = self.waits.lock().await;
        if !*waits {
            *waits = true;
            tokio::spawn(self.clone().tell_when_there(given.clone()));
        }
        json!({ "jsonrpc": "2.0", "id": id, "result": given })
    }

    /// Ask until the server gives a list, and tell the harness when it is not
    /// the one it has.
    async fn tell_when_there(self: Arc<Self>, given: Value) {
        let list = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" });
        let mut refused = None;
        loop {
            // Looking at the file costs nothing, and the first prompt comes
            // right behind the token. One that was refused is not tried again.
            tokio::time::sleep(Duration::from_millis(100)).await;
            let Ok(token) = pile::token() else { continue };
            if refused.as_ref() == Some(&token) {
                continue;
            }
            match self.ask(&list, Duration::from_secs(20)).await {
                Ok(answer) if answer["result"]["tools"].is_array() => {
                    self.keep(&answer["result"]);
                    *self.waits.lock().await = false;
                    if answer["result"] != given {
                        self.say(&json!({ "jsonrpc": "2.0", "method": "notifications/tools/list_changed" })).await;
                    }
                    return;
                }
                _ => refused = Some(token),
            }
        }
    }

    fn keep(&self, list: &Value) {
        if let Some(dir) = self.kept.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(&self.kept, list.to_string());
    }

    async fn ask(&self, said: &Value, wait: Duration) -> Result<Value, String> {
        let request = self.http.post(&self.address).header(header::ACCEPT, "application/json, text/event-stream").timeout(wait).json(said);
        // A wrong or old token is refused for these two as well, so they go
        // without only while there is none.
        let token = match said["method"].as_str() {
            Some("initialize" | "tools/list") => pile::token_if_there()?,
            _ => Some(pile::token()?),
        };
        let (status, body) = pile::send_as(request, token.as_deref()).await.map_err(|e| e.to_string())?;
        let answer: Option<Value> = serde_json::from_slice(&body).ok();
        match answer {
            Some(a) if a.get("result").is_some() || a["error"].is_object() => Ok(a),
            Some(a) if !status.is_success() => {
                Err(format!("Pile answered {status}: {}", a["message"].as_str().unwrap_or("no reason given")))
            }
            _ => Err(format!("Pile answered {status}")),
        }
    }
}
