//! A test client: the server on a thread, spoken to over an in-memory connection.

#![allow(dead_code)]

use std::collections::VecDeque;
use std::fs;
use std::path::{Path, PathBuf};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use lsp_server::{Connection, Message, Notification, Request, RequestId};
use lsp_types::Url;
use serde_json::{json, Value};

/// How long a test waits for any one message.
pub const WAIT: Duration = Duration::from_secs(30);

pub struct Client {
    conn: Connection,
    server: Option<JoinHandle<Result<(), String>>>,
    next: i32,
    /// Notifications received while waiting for something else.
    pending: VecDeque<Notification>,
    /// The `initialize` result.
    pub init: Value,
}

impl Client {
    /// Starts a server with workspace folders `roots`; `utf8` offers UTF-8 positions.
    pub fn start(roots: &[&Path], utf8: bool) -> Client {
        let (server, conn) = Connection::memory();
        let handle =
            std::thread::spawn(move || nolos_lsp::run(&server, nolos_lsp::Options::default()));
        let mut client = Client {
            conn,
            server: Some(handle),
            next: 0,
            pending: VecDeque::new(),
            init: Value::Null,
        };
        let folders: Vec<Value> = roots
            .iter()
            .map(|r| json!({ "uri": uri(r), "name": "ws" }))
            .collect();
        let encodings = if utf8 {
            json!(["utf-8", "utf-16"])
        } else {
            json!(["utf-16"])
        };
        client.init = client.request(
            "initialize",
            json!({
                "capabilities": { "general": { "positionEncodings": encodings } },
                "workspaceFolders": folders,
            }),
        );
        client.notify("initialized", json!({}));
        client
    }

    pub fn notify(&self, method: &str, params: Value) {
        self.conn
            .sender
            .send(Message::Notification(Notification::new(
                method.to_owned(),
                params,
            )))
            .unwrap();
    }

    /// Sends a request and returns its result; panics on an error response.
    pub fn request(&mut self, method: &str, params: Value) -> Value {
        match self.try_request(method, params) {
            Ok(v) => v,
            Err(e) => panic!("{method}: {e}"),
        }
    }

    /// Sends a request and returns its result or its error message.
    pub fn try_request(&mut self, method: &str, params: Value) -> Result<Value, String> {
        self.next += 1;
        let id = RequestId::from(self.next);
        self.conn
            .sender
            .send(Message::Request(Request::new(
                id.clone(),
                method.to_owned(),
                params,
            )))
            .unwrap();
        loop {
            match self.conn.receiver.recv_timeout(WAIT).unwrap() {
                Message::Response(r) if r.id == id => {
                    return match r.error {
                        Some(e) => Err(e.message),
                        None => Ok(r.result.unwrap_or(Value::Null)),
                    }
                }
                Message::Notification(n) => self.pending.push_back(n),
                _ => {}
            }
        }
    }

    /// The next `publishDiagnostics` for `uri`, skipping others.
    pub fn diagnostics(&mut self, uri: &Url) -> Vec<Value> {
        self.diagnostics_within(uri, WAIT)
            .unwrap_or_else(|| panic!("no diagnostics for {uri}"))
    }

    /// The next `publishDiagnostics` for `uri` within `wait`, if any.
    pub fn diagnostics_within(&mut self, uri: &Url, wait: Duration) -> Option<Vec<Value>> {
        let is_for = |n: &Notification| {
            n.method == "textDocument/publishDiagnostics"
                && n.params["uri"].as_str() == Some(uri.as_str())
        };
        if let Some(i) = self.pending.iter().position(is_for) {
            let n = self.pending.remove(i)?;
            return Some(
                n.params["diagnostics"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default(),
            );
        }
        let end = Instant::now() + wait;
        loop {
            let left = end.saturating_duration_since(Instant::now());
            match self.conn.receiver.recv_timeout(left) {
                Ok(Message::Notification(n)) if is_for(&n) => {
                    return Some(
                        n.params["diagnostics"]
                            .as_array()
                            .cloned()
                            .unwrap_or_default(),
                    )
                }
                Ok(Message::Notification(n)) => self.pending.push_back(n),
                Ok(_) => {}
                Err(_) => return None,
            }
        }
    }

    pub fn open(&self, path: &Path, text: &str) {
        let language = if path.to_string_lossy().ends_with(".toml") {
            "toml"
        } else {
            "nolos"
        };
        self.notify(
            "textDocument/didOpen",
            json!({ "textDocument": {
                "uri": uri(path), "languageId": language, "version": 1, "text": text,
            }}),
        );
    }

    pub fn change(&self, path: &Path, version: i32, text: &str) {
        self.notify(
            "textDocument/didChange",
            json!({
                "textDocument": { "uri": uri(path), "version": version },
                "contentChanges": [{ "text": text }],
            }),
        );
    }

    pub fn hover(&mut self, path: &Path, line: u32, character: u32) -> Value {
        self.request(
            "textDocument/hover",
            json!({
                "textDocument": { "uri": uri(path) },
                "position": { "line": line, "character": character },
            }),
        )
    }

    pub fn definition(&mut self, path: &Path, line: u32, character: u32) -> Value {
        self.request(
            "textDocument/definition",
            json!({
                "textDocument": { "uri": uri(path) },
                "position": { "line": line, "character": character },
            }),
        )
    }

    /// Shuts the server down and checks that it exited cleanly.
    pub fn shutdown(mut self) {
        self.request("shutdown", Value::Null);
        self.notify("exit", Value::Null);
        let result = self.server.take().unwrap().join().unwrap();
        assert_eq!(result, Ok(()));
    }
}

pub fn uri(path: &Path) -> Url {
    Url::from_file_path(path).unwrap()
}

/// A fresh directory for test `name`.
pub fn temp_package(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("nolos-lsp-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir.canonicalize().unwrap()
}

/// The repository root.
pub fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap()
}

/// The `(line, character)` of the `nth` (from 0) occurrence of `needle` in `text`, plus `skip`
/// characters; ASCII text only.
pub fn at(text: &str, needle: &str, nth: usize, skip: u32) -> (u32, u32) {
    let offset = text
        .match_indices(needle)
        .nth(nth)
        .unwrap_or_else(|| panic!("no {needle:?} #{nth}"))
        .0;
    let before = &text[..offset];
    let line = before.matches('\n').count();
    let col = offset - before.rfind('\n').map_or(0, |i| i + 1);
    (line as u32, col as u32 + skip)
}

/// The text of `range` (a JSON LSP range) in `text`, ASCII only.
pub fn text_of<'a>(text: &'a str, range: &Value) -> &'a str {
    let pos = |p: &Value| {
        let line = p["line"].as_u64().unwrap() as usize;
        let col = p["character"].as_u64().unwrap() as usize;
        let start: usize = text.split_inclusive('\n').take(line).map(str::len).sum();
        start + col
    };
    &text[pos(&range["start"])..pos(&range["end"])]
}
