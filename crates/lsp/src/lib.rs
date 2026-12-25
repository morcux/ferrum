//! Minimal async LSP client (JSON-RPC over stdio) on tokio.
//!
//! `LanguageServer::start` spawns the server, runs `initialize`/`initialized`
//! and returns a handle for requests and notifications. Server-to-client
//! requests (`workspace/configuration`, `client/registerCapability`, ...) are
//! answered here; notifications are forwarded as [`ServerEvent`]s.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};

use anyhow::{Context as _, Result, anyhow};
use lsp_types as lsp;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::{mpsc, oneshot};

pub use lsp_types;

#[derive(Clone, Debug)]
pub struct ServerConfig {
    /// Display name / key, e.g. "ruff", "gopls".
    pub name: String,
    pub command: PathBuf,
    pub args: Vec<String>,
    pub root: PathBuf,
    pub initialization_options: Option<Value>,
    /// Answers `workspace/configuration`: section ("ruff", "gopls", ...) -> value.
    pub settings: Value,
    /// Extra environment for the server process (e.g. `VIRTUAL_ENV` for ty).
    pub env: Vec<(String, String)>,
}

#[derive(Debug)]
pub enum ServerEvent {
    Diagnostics(lsp::PublishDiagnosticsParams),
    /// The server asks to fetch something again, e.g.
    /// `workspace/diagnostic/refresh` (the method name).
    Refresh(&'static str),
    Log(String),
    Exited,
}

type Pending = Arc<Mutex<HashMap<i64, oneshot::Sender<Result<Value>>>>>;

pub struct LanguageServer {
    pub config: ServerConfig,
    pub capabilities: lsp::ServerCapabilities,
    out: mpsc::UnboundedSender<Value>,
    pending: Pending,
    next_id: AtomicI64,
    _child: Mutex<Option<Child>>,
}

impl LanguageServer {
    /// Spawn and initialize. Must run inside a tokio runtime.
    pub async fn start(
        config: ServerConfig,
        events: mpsc::UnboundedSender<ServerEvent>,
    ) -> Result<Arc<Self>> {
        let mut cmd = Command::new(&config.command);
        cmd.args(&config.args)
            .envs(config.env.iter().map(|(k, v)| (k, v)))
            .current_dir(&config.root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        #[cfg(unix)]
        cmd.process_group(0); // so the whole tree can be killed on quit
        let mut child = cmd
            .spawn()
            .with_context(|| format!("spawn {}", config.command.display()))?;
        let mut stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        let stderr = child.stderr.take().unwrap();

        let (out_tx, mut out_rx) = mpsc::unbounded_channel::<Value>();
        let pending: Pending = Arc::default();

        // writer
        tokio::spawn(async move {
            while let Some(msg) = out_rx.recv().await {
                let body = msg.to_string();
                let frame = format!("Content-Length: {}\r\n\r\n{}", body.len(), body);
                if stdin.write_all(frame.as_bytes()).await.is_err() || stdin.flush().await.is_err()
                {
                    break;
                }
            }
        });

        // stderr -> log
        {
            let events = events.clone();
            let name = config.name.clone();
            tokio::spawn(async move {
                let mut lines = BufReader::new(stderr).lines();
                while let Ok(Some(l)) = lines.next_line().await {
                    let _ = events.send(ServerEvent::Log(format!("[{name}] {l}")));
                }
            });
        }

        // reader
        {
            let pending = pending.clone();
            let out = out_tx.clone();
            let settings = config.settings.clone();
            let root = config.root.clone();
            tokio::spawn(async move {
                let mut reader = BufReader::new(stdout);
                while let Ok(Some(msg)) = read_message(&mut reader).await {
                    dispatch(msg, &pending, &out, &events, &settings, &root);
                }
                // fail everything still waiting
                for (_, tx) in pending.lock().unwrap().drain() {
                    let _ = tx.send(Err(anyhow!("language server exited")));
                }
                let _ = events.send(ServerEvent::Exited);
            });
        }

        let mut server = LanguageServer {
            config,
            capabilities: Default::default(),
            out: out_tx,
            pending,
            next_id: AtomicI64::new(1),
            _child: Mutex::new(Some(child)),
        };
        let init: lsp::InitializeResult = server
            .request::<lsp::request::Initialize>(initialize_params(&server.config))
            .await
            .with_context(|| format!("initialize {}", server.config.name))?;
        server.capabilities = init.capabilities;
        server.notify::<lsp::notification::Initialized>(lsp::InitializedParams {});
        // Some servers (ruff, ty) read settings via didChangeConfiguration.
        server.notify::<lsp::notification::DidChangeConfiguration>(
            lsp::DidChangeConfigurationParams {
                settings: server.config.settings.clone(),
            },
        );
        Ok(Arc::new(server))
    }

    pub async fn request<R: lsp::request::Request>(&self, params: R::Params) -> Result<R::Result> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        self.pending.lock().unwrap().insert(id, tx);
        self.out
            .send(json!({"jsonrpc": "2.0", "id": id, "method": R::METHOD, "params": params}))
            .map_err(|_| anyhow!("language server is not running"))?;
        let value = rx
            .await
            .map_err(|_| anyhow!("language server dropped the request"))??;
        Ok(serde_json::from_value(value)?)
    }

    /// A request with untyped params and result.
    pub async fn request_value(&self, method: &str, params: Value) -> Result<Value> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        self.pending.lock().unwrap().insert(id, tx);
        self.out
            .send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))
            .map_err(|_| anyhow!("language server is not running"))?;
        rx.await
            .map_err(|_| anyhow!("language server dropped the request"))?
    }

    pub fn notify<N: lsp::notification::Notification>(&self, params: N::Params) {
        let _ = self
            .out
            .send(json!({"jsonrpc": "2.0", "method": N::METHOD, "params": params}));
    }

    pub async fn shutdown(&self) {
        let _ = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            self.request::<lsp::request::Shutdown>(()),
        )
        .await;
        self.notify::<lsp::notification::Exit>(());
    }
}

async fn read_message<R: tokio::io::AsyncBufRead + Unpin>(r: &mut R) -> Result<Option<Value>> {
    let mut len: Option<usize> = None;
    loop {
        let mut line = String::new();
        if r.read_line(&mut line).await? == 0 {
            return Ok(None);
        }
        let line = line.trim_end();
        if line.is_empty() {
            break;
        }
        if let Some(v) = line.strip_prefix("Content-Length:") {
            len = Some(v.trim().parse()?);
        }
    }
    let len = len.ok_or_else(|| anyhow!("missing Content-Length"))?;
    let mut buf = vec![0; len];
    r.read_exact(&mut buf).await?;
    Ok(Some(serde_json::from_slice(&buf)?))
}

fn dispatch(
    msg: Value,
    pending: &Pending,
    out: &mpsc::UnboundedSender<Value>,
    events: &mpsc::UnboundedSender<ServerEvent>,
    settings: &Value,
    root: &Path,
) {
    let id = msg.get("id").cloned();
    let method = msg.get("method").and_then(Value::as_str);
    match (id, method) {
        // response to our request
        (Some(id), None) => {
            let Some(id) = id.as_i64() else { return };
            if let Some(tx) = pending.lock().unwrap().remove(&id) {
                let res = match msg.get("error") {
                    Some(e) => Err(anyhow!(
                        "{}",
                        e.get("message").and_then(Value::as_str).unwrap_or("error")
                    )),
                    None => Ok(msg.get("result").cloned().unwrap_or(Value::Null)),
                };
                let _ = tx.send(res);
            }
        }
        // request from the server
        (Some(id), Some(method)) => {
            let result = match method {
                "workspace/configuration" => {
                    let items = msg
                        .pointer("/params/items")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    Value::Array(
                        items
                            .iter()
                            .map(|it| match it.get("section").and_then(Value::as_str) {
                                Some(sec) => section(settings, sec),
                                None => settings.clone(),
                            })
                            .collect(),
                    )
                }
                "workspace/diagnostic/refresh" => {
                    let _ = events.send(ServerEvent::Refresh("workspace/diagnostic/refresh"));
                    Value::Null
                }
                "workspace/semanticTokens/refresh" => {
                    let _ = events.send(ServerEvent::Refresh("workspace/semanticTokens/refresh"));
                    Value::Null
                }
                "workspace/inlayHint/refresh" => {
                    let _ = events.send(ServerEvent::Refresh("workspace/inlayHint/refresh"));
                    Value::Null
                }
                "workspace/workspaceFolders" => {
                    json!([{"uri": path_to_uri(root).as_str(), "name": root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()}])
                }
                _ => Value::Null, // registerCapability, workDoneProgress/create, showMessageRequest, ...
            };
            let _ = out.send(json!({"jsonrpc": "2.0", "id": id, "result": result}));
        }
        // notification
        (None, Some(method)) => match method {
            "textDocument/publishDiagnostics" => {
                if let Some(p) = msg
                    .get("params")
                    .and_then(|p| serde_json::from_value(p.clone()).ok())
                {
                    let _ = events.send(ServerEvent::Diagnostics(p));
                }
            }
            "window/logMessage" | "window/showMessage" => {
                let m = msg
                    .pointer("/params/message")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let _ = events.send(ServerEvent::Log(m.to_string()));
            }
            _ => {}
        },
        _ => {}
    }
}

/// "a.b" from a nested settings object.
fn section(settings: &Value, sec: &str) -> Value {
    sec.split('.')
        .try_fold(settings, |v, k| v.get(k))
        .cloned()
        .unwrap_or(Value::Null)
}

fn initialize_params(cfg: &ServerConfig) -> lsp::InitializeParams {
    let root_uri = path_to_uri(&cfg.root);
    let caps: lsp::ClientCapabilities = serde_json::from_value(json!({
        "workspace": {
            "configuration": true,
            "workspaceFolders": true,
            "didChangeConfiguration": {"dynamicRegistration": true},
            // files changed on disk (Claude, git, a terminal) reach the
            // servers, so they don't check against stale copies
            "didChangeWatchedFiles": {"dynamicRegistration": true},
            "applyEdit": true,
            // the server says when every document's problems should be
            // fetched again (a dependency changed, settings changed)
            "diagnostics": {"refreshSupport": true},
            "semanticTokens": {"refreshSupport": true},
            "inlayHint": {"refreshSupport": true},
        },
        "textDocument": {
            "synchronization": {"didSave": true, "dynamicRegistration": true},
            "publishDiagnostics": {"relatedInformation": true, "codeDescriptionSupport": true},
            // pull diagnostics (LSP 3.17), as VS Code: the client asks for a
            // document's problems after each change
            "diagnostic": {"dynamicRegistration": false, "relatedDocumentSupport": false},
            "hover": {"contentFormat": ["markdown", "plaintext"]},
            "definition": {"linkSupport": true},
            "documentSymbol": {"hierarchicalDocumentSymbolSupport": true},
            "semanticTokens": {
                "requests": {"full": true, "range": true},
                "tokenTypes": [
                    "namespace", "type", "class", "enum", "interface", "struct", "typeParameter",
                    "parameter", "variable", "property", "enumMember", "event", "function", "method",
                    "macro", "keyword", "modifier", "comment", "string", "number", "regexp", "operator",
                    "decorator", "label"
                ],
                "tokenModifiers": [
                    "declaration", "definition", "readonly", "static", "deprecated", "abstract",
                    "async", "modification", "documentation", "defaultLibrary"
                ],
                "formats": ["relative"],
                "overlappingTokenSupport": false,
                "multilineTokenSupport": false,
            },
            "inlayHint": {"resolveSupport": {"properties": []}},
            "completion": {
                "completionItem": {"snippetSupport": false, "documentationFormat": ["markdown", "plaintext"]},
                "contextSupport": true,
            },
            "formatting": {"dynamicRegistration": true},
            "codeAction": {
                "codeActionLiteralSupport": {"codeActionKind": {"valueSet": [
                    "", "quickfix", "refactor", "source", "source.organizeImports", "source.fixAll"
                ]}},
                "resolveSupport": {"properties": ["edit"]},
            },
        },
        "window": {"workDoneProgress": true},
    }))
    .unwrap_or_default();
    #[allow(deprecated)]
    lsp::InitializeParams {
        process_id: Some(std::process::id()),
        root_uri: Some(root_uri.clone()),
        capabilities: caps,
        initialization_options: cfg.initialization_options.clone(),
        workspace_folders: Some(vec![lsp::WorkspaceFolder {
            uri: root_uri,
            name: cfg
                .root
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
        }]),
        client_info: Some(lsp::ClientInfo {
            name: "ferrum".into(),
            version: Some(env!("CARGO_PKG_VERSION").into()),
        }),
        ..Default::default()
    }
}

/// file:///percent%20encoded/path
pub fn path_to_uri(path: &Path) -> lsp::Uri {
    let mut s = String::from("file://");
    for b in path.to_string_lossy().bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'/' | b'-' | b'_' | b'.' | b'~' => {
                s.push(b as char)
            }
            _ => s.push_str(&format!("%{b:02X}")),
        }
    }
    s.parse().expect("valid file uri")
}

pub fn uri_to_path(uri: &lsp::Uri) -> Option<PathBuf> {
    let s = uri.as_str().strip_prefix("file://")?;
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Ok(b) = u8::from_str_radix(std::str::from_utf8(&bytes[i + 1..i + 3]).ok()?, 16)
        {
            out.push(b);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).ok().map(PathBuf::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uris_roundtrip() {
        let p = Path::new("/Users/me/my dir/ü.rs");
        let u = path_to_uri(p);
        assert_eq!(u.as_str(), "file:///Users/me/my%20dir/%C3%BC.rs");
        assert_eq!(uri_to_path(&u).unwrap(), p);
    }

    #[test]
    fn settings_sections() {
        let s = json!({"ruff": {"lineLength": 100}, "gopls": {"a": 1}});
        assert_eq!(section(&s, "ruff.lineLength"), json!(100));
        assert_eq!(section(&s, "nope"), Value::Null);
    }

    /// Real servers round-trip (ruff and ty from ferrum's install dir or
    /// PATH): problems are pulled with `textDocument/diagnostic`.
    #[tokio::test]
    #[ignore]
    async fn servers_answer_pulled_diagnostics() {
        let dir = std::env::temp_dir().join(format!("ferrum-lsp-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("a.py");
        let text = "import os\nx: int = 'a'\n";
        std::fs::write(&file, text).unwrap();
        let bin = |name: &str| {
            let own = PathBuf::from(std::env::var("HOME").unwrap())
                .join(".local/share/ferrum/servers/bin")
                .join(name);
            if own.exists() {
                own
            } else {
                PathBuf::from(name)
            }
        };
        for (name, expect) in [
            ("ruff", "`os` imported but unused"),
            ("ty", "not assignable"),
        ] {
            let (tx, _rx) = mpsc::unbounded_channel();
            let server = LanguageServer::start(
                ServerConfig {
                    name: name.into(),
                    command: bin(name),
                    args: vec!["server".into()],
                    root: dir.clone(),
                    initialization_options: None,
                    settings: json!({}),
                    env: Vec::new(),
                },
                tx,
            )
            .await
            .expect("start");
            assert!(
                server.capabilities.diagnostic_provider.is_some(),
                "{name} pulls"
            );
            server.notify::<lsp::notification::DidOpenTextDocument>(
                lsp::DidOpenTextDocumentParams {
                    text_document: lsp::TextDocumentItem::new(
                        path_to_uri(&file),
                        "python".into(),
                        1,
                        text.into(),
                    ),
                },
            );
            let report = server
                .request_value(
                    "textDocument/diagnostic",
                    json!({"textDocument": {"uri": path_to_uri(&file).as_str()}}),
                )
                .await
                .expect("report");
            println!("{name}: {report}");
            assert_eq!(report["kind"], "full");
            assert!(report.to_string().contains(expect), "{name}: {report}");
            if let Some(st) = &server.capabilities.semantic_tokens_provider {
                println!(
                    "{name} semantic tokens: {}",
                    serde_json::to_string(st).unwrap()
                );
                let toks = server
                    .request_value(
                        "textDocument/semanticTokens/full",
                        json!({"textDocument": {"uri": path_to_uri(&file).as_str()}}),
                    )
                    .await
                    .expect("tokens");
                println!("{name} tokens: {toks}");
            }
            println!(
                "{name} documentSymbol: {}",
                server.capabilities.document_symbol_provider.is_some()
            );
            println!(
                "{name} inlayHint: {}",
                server.capabilities.inlay_hint_provider.is_some()
            );
            server.shutdown().await;
        }
    }

    #[tokio::test]
    async fn frames() {
        let data = b"Content-Length: 17\r\n\r\n{\"jsonrpc\":\"2.0\"}";
        let mut r = BufReader::new(&data[..]);
        assert_eq!(
            read_message(&mut r).await.unwrap().unwrap(),
            json!({"jsonrpc": "2.0"})
        );
    }
}
