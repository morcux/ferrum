//! Runs language servers for open files (one per server + project root),
//! keeps documents in sync, collects diagnostics and provides hover,
//! go-to-definition and completion to the editor.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use gpui::*;
use gpui_component::input::{
    CompletionProvider, DefinitionProvider, DocumentRangeSemanticTokensProvider, EditorState,
    HoverProvider, Rope, RopeExt as _,
};
use lsp::lsp_types as lt;
use lsp::{LanguageServer, ServerConfig, ServerEvent};

use crate::servers::{self, Install, ServerSpec};

type Key = (&'static str, PathBuf);
/// Shows a place in a file.
pub type OpenLocation = Rc<dyn Fn(PathBuf, lt::Position, &mut Window, &mut App)>;
type IsTrigger = Rc<dyn Fn(char, &mut App) -> bool>;

enum Slot {
    Starting,
    Ready(Arc<LanguageServer>),
    /// failed to install/start (reason is in the log and status bar)
    Failed,
}

struct Doc {
    lang: String,
    version: i32,
    text: String,
    servers: Vec<Key>,
}

pub enum LspEvent {
    /// Diagnostics for this file changed.
    Diagnostics(PathBuf),
    /// Server status text changed (installing / starting / failed).
    Status,
    /// Semantic tokens should be fetched again (a server became ready or
    /// asked for a refresh).
    SemanticTokens,
}

pub struct LspManager {
    workspace_root: PathBuf,
    settings: serde_json::Value,
    servers: HashMap<Key, Slot>,
    docs: HashMap<PathBuf, Doc>,
    /// path -> server name -> diagnostics
    diagnostics: HashMap<PathBuf, HashMap<&'static str, Vec<lt::Diagnostic>>>,
    installing: HashSet<&'static str>,
    /// Start id of the current server per key: results and events of an
    /// earlier start (a server replaced by a restart) are ignored.
    live: HashMap<Key, u64>,
    starts: u64,
    /// Pending pull of a document's problems after edits (debounced).
    pulls: HashMap<PathBuf, Task<()>>,
    /// Last `resultId` per server and document, sent with the next pull so
    /// the server can answer "unchanged".
    result_ids: HashMap<(Key, PathBuf), String>,
    pub status: Option<String>,
    log: Vec<String>,
}

impl EventEmitter<LspEvent> for LspManager {}

impl LspManager {
    pub fn new(workspace_root: PathBuf, flat_settings: &serde_json::Value) -> Self {
        Self {
            workspace_root,
            settings: servers::nested_settings(flat_settings),
            servers: HashMap::new(),
            docs: HashMap::new(),
            diagnostics: HashMap::new(),
            installing: HashSet::new(),
            live: HashMap::new(),
            starts: 0,
            pulls: HashMap::new(),
            result_ids: HashMap::new(),
            status: None,
            log: Vec::new(),
        }
    }

    // ---------- documents ----------

    pub fn open(
        &mut self,
        path: &Path,
        lang: &str,
        text: &str,
        repo_root: Option<&Path>,
        cx: &mut Context<Self>,
    ) {
        let mut keys = Vec::new();
        for spec in servers::for_language(lang) {
            let fallback = repo_root.unwrap_or(&self.workspace_root);
            let root = servers::find_root(path, spec.root_markers, &self.workspace_root, fallback);
            let key: Key = (spec.name, root.clone());
            keys.push(key.clone());
            if !self.servers.contains_key(&key) {
                self.servers.insert(key.clone(), Slot::Starting);
                self.start(*spec, root, cx);
            }
        }
        self.docs.insert(
            path.to_path_buf(),
            Doc {
                lang: lang.to_string(),
                version: 1,
                text: text.to_string(),
                servers: keys.clone(),
            },
        );
        for key in keys {
            if let Some(Slot::Ready(server)) = self.servers.get(&key) {
                did_open(server, path, lang, 1, text);
                self.pull(&key, path, cx);
            }
        }
    }

    pub fn change(&mut self, path: &Path, text: &str, cx: &mut Context<Self>) {
        let Some(doc) = self.docs.get_mut(path) else {
            return;
        };
        if doc.text == text {
            return;
        }
        doc.version += 1;
        doc.text = text.to_string();
        for key in &doc.servers {
            if let Some(Slot::Ready(server)) = self.servers.get(key) {
                server.notify::<lt::notification::DidChangeTextDocument>(
                    lt::DidChangeTextDocumentParams {
                        text_document: lt::VersionedTextDocumentIdentifier::new(
                            lsp::path_to_uri(path),
                            doc.version,
                        ),
                        content_changes: vec![lt::TextDocumentContentChangeEvent {
                            range: None,
                            range_length: None,
                            text: text.to_string(),
                        }],
                    },
                );
            }
        }
        self.pull_soon(path, cx);
    }

    // ---------- pull diagnostics (LSP 3.17) ----------

    /// Fetch the document's problems shortly after typing pauses.
    fn pull_soon(&mut self, path: &Path, cx: &mut Context<Self>) {
        let owned = path.to_path_buf();
        let task = cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(150))
                .await;
            let _ = this.update(cx, |this, cx| {
                this.pulls.remove(&owned);
                let keys = this
                    .docs
                    .get(&owned)
                    .map(|d| d.servers.clone())
                    .unwrap_or_default();
                for key in keys {
                    this.pull(&key, &owned, cx);
                }
            });
        });
        self.pulls.insert(path.to_path_buf(), task);
    }

    /// `textDocument/diagnostic` for one document from one server, if it
    /// pulls; the answer is dropped when the document changed meanwhile.
    fn pull(&mut self, key: &Key, path: &Path, cx: &mut Context<Self>) {
        let Some(Slot::Ready(server)) = self.servers.get(key) else {
            return;
        };
        if server.capabilities.diagnostic_provider.is_none() {
            return; // it publishes on its own
        }
        let Some(version) = self.docs.get(path).map(|d| d.version) else {
            return;
        };
        let server = server.clone();
        let previous = self
            .result_ids
            .get(&(key.clone(), path.to_path_buf()))
            .cloned();
        let params = serde_json::json!({
            "textDocument": {"uri": lsp::path_to_uri(path).as_str()},
            "previousResultId": previous,
        });
        let (key, path) = (key.clone(), path.to_path_buf());
        let id = self.live.get(&key).copied();
        cx.spawn(async move |this, cx| {
            let res = server
                .request_value("textDocument/diagnostic", params)
                .await;
            let _ = this.update(cx, |this, cx| {
                let current = this.docs.get(&path).is_some_and(|d| d.version == version)
                    && this.live.get(&key).copied() == id;
                let Ok(report) = res else { return };
                if !current {
                    return;
                }
                if let Some(rid) = report.get("resultId").and_then(|v| v.as_str()) {
                    this.result_ids
                        .insert((key.clone(), path.clone()), rid.to_string());
                }
                // "unchanged": what we have is still right
                if report.get("kind").and_then(|k| k.as_str()) != Some("full") {
                    return;
                }
                let items: Vec<lt::Diagnostic> = report
                    .get("items")
                    .and_then(|v| serde_json::from_value(v.clone()).ok())
                    .unwrap_or_default();
                this.set_diagnostics(key.0, path, items, cx);
            });
        })
        .detach();
    }

    fn set_diagnostics(
        &mut self,
        name: &'static str,
        path: PathBuf,
        items: Vec<lt::Diagnostic>,
        cx: &mut Context<Self>,
    ) {
        let entry = self.diagnostics.entry(path.clone()).or_default();
        if items.is_empty() {
            entry.remove(name);
        } else {
            entry.insert(name, items);
        }
        if entry.is_empty() {
            self.diagnostics.remove(&path);
        }
        cx.emit(LspEvent::Diagnostics(path));
    }

    pub fn save(&mut self, path: &Path) {
        let Some(doc) = self.docs.get(path) else {
            return;
        };
        for key in &doc.servers {
            if let Some(Slot::Ready(server)) = self.servers.get(key) {
                server.notify::<lt::notification::DidSaveTextDocument>(
                    lt::DidSaveTextDocumentParams {
                        text_document: lt::TextDocumentIdentifier::new(lsp::path_to_uri(path)),
                        text: None,
                    },
                );
            }
        }
    }

    pub fn close(&mut self, path: &Path) {
        self.pulls.remove(path);
        self.result_ids.retain(|(_, p), _| p != path);
        let Some(doc) = self.docs.remove(path) else {
            return;
        };
        for key in &doc.servers {
            if let Some(Slot::Ready(server)) = self.servers.get(key) {
                server.notify::<lt::notification::DidCloseTextDocument>(
                    lt::DidCloseTextDocumentParams {
                        text_document: lt::TextDocumentIdentifier::new(lsp::path_to_uri(path)),
                    },
                );
            }
        }
    }

    /// Files changed on disk outside the editor: tell every server whose
    /// project contains them (`workspace/didChangeWatchedFiles`).
    pub fn files_changed(&mut self, paths: &[PathBuf]) {
        for ((_, root), slot) in &self.servers {
            let Slot::Ready(server) = slot else { continue };
            let changes: Vec<lt::FileEvent> = paths
                .iter()
                .filter(|p| p.starts_with(root))
                .map(|p| {
                    let typ = if p.exists() {
                        lt::FileChangeType::CHANGED
                    } else {
                        lt::FileChangeType::DELETED
                    };
                    lt::FileEvent::new(lsp::path_to_uri(p), typ)
                })
                .collect();
            if !changes.is_empty() {
                server.notify::<lt::notification::DidChangeWatchedFiles>(
                    lt::DidChangeWatchedFilesParams { changes },
                );
            }
        }
    }

    /// Ready servers attached to `path`, in spec order (ruff before ty, ...).
    pub fn servers_for(&self, path: &Path) -> Vec<Arc<LanguageServer>> {
        self.docs
            .get(path)
            .map(|d| {
                d.servers
                    .iter()
                    .filter_map(|k| match self.servers.get(k) {
                        Some(Slot::Ready(s)) => Some(s.clone()),
                        _ => None,
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    pub fn diagnostics_for(&self, path: &Path) -> Vec<lt::Diagnostic> {
        self.diagnostics
            .get(path)
            .map(|m| m.values().flatten().cloned().collect())
            .unwrap_or_default()
    }

    /// path -> (errors, warnings), for the status bar and Explorer.
    pub fn problem_counts(&self) -> HashMap<PathBuf, (usize, usize)> {
        let mut out = HashMap::new();
        for (path, by_server) in &self.diagnostics {
            let (mut e, mut w) = (0, 0);
            for d in by_server.values().flatten() {
                match d.severity {
                    Some(lt::DiagnosticSeverity::ERROR) | None => e += 1,
                    Some(lt::DiagnosticSeverity::WARNING) => w += 1,
                    _ => {}
                }
            }
            if e + w > 0 {
                out.insert(path.clone(), (e, w));
            }
        }
        out
    }

    /// textDocument/references (declaration included, like VS Code) from the
    /// first attached server that answers.
    pub fn references(
        &self,
        path: &Path,
        position: lt::Position,
        cx: &App,
    ) -> Task<anyhow::Result<Vec<lt::Location>>> {
        let servers: Vec<_> = self
            .servers_for(path)
            .into_iter()
            .filter(|s| s.capabilities.references_provider.is_some())
            .collect();
        let uri = lsp::path_to_uri(path);
        cx.background_executor().spawn(async move {
            for s in servers.iter().rev() {
                let params = lt::ReferenceParams {
                    text_document_position: lt::TextDocumentPositionParams {
                        text_document: lt::TextDocumentIdentifier::new(uri.clone()),
                        position,
                    },
                    work_done_progress_params: Default::default(),
                    partial_result_params: Default::default(),
                    context: lt::ReferenceContext {
                        include_declaration: true,
                    },
                };
                if let Ok(Some(locs)) = s.request::<lt::request::References>(params).await
                    && !locs.is_empty()
                {
                    return Ok(locs);
                }
            }
            Ok(vec![])
        })
    }

    /// `textDocument/documentSymbol` from the first attached server that has
    /// any, flattened in document order (Go to Symbol in Editor).
    pub fn document_symbols(&self, path: &Path, cx: &App) -> Task<Vec<crate::quick_open::Symbol>> {
        let servers: Vec<_> = self
            .servers_for(path)
            .into_iter()
            .filter(|s| s.capabilities.document_symbol_provider.is_some())
            .collect();
        let uri = lsp::path_to_uri(path);
        cx.background_executor().spawn(async move {
            for s in servers.iter().rev() {
                let params = lt::DocumentSymbolParams {
                    text_document: lt::TextDocumentIdentifier::new(uri.clone()),
                    work_done_progress_params: Default::default(),
                    partial_result_params: Default::default(),
                };
                let mut out = Vec::new();
                match s
                    .request::<lt::request::DocumentSymbolRequest>(params)
                    .await
                {
                    Ok(Some(lt::DocumentSymbolResponse::Nested(syms))) => {
                        flatten_symbols(&syms, "", &mut out)
                    }
                    #[allow(deprecated)]
                    Ok(Some(lt::DocumentSymbolResponse::Flat(syms))) => {
                        out.extend(syms.into_iter().map(|s| crate::quick_open::Symbol {
                            name: s.name,
                            icon: symbol_icon(s.kind),
                            container: s.container_name.unwrap_or_default(),
                            line: s.location.range.start.line,
                            col: s.location.range.start.character,
                        }))
                    }
                    _ => {}
                }
                if !out.is_empty() {
                    out.sort_by_key(|s| (s.line, s.col));
                    return out;
                }
            }
            Vec::new()
        })
    }

    pub fn shutdown(&mut self) {
        for slot in self.servers.values() {
            if let Slot::Ready(server) = slot {
                let s = server.clone();
                crate::runtime().spawn(async move { s.shutdown().await });
            }
        }
        self.servers.clear();
        self.live.clear();
    }

    /// Restarts the servers `pick` chooses by name (for every project root)
    /// and reopens their documents; failed ones get another try.
    pub fn restart(&mut self, pick: impl Fn(&str) -> bool, cx: &mut Context<Self>) {
        let keys: Vec<Key> = self
            .servers
            .iter()
            // still installing: it starts fresh once that finishes
            .filter(|((name, _), slot)| {
                pick(name) && !(matches!(slot, Slot::Starting) && self.installing.contains(name))
            })
            .map(|(key, _)| key.clone())
            .collect();
        // the old servers' problems go; the new ones publish theirs again
        let mut cleared = Vec::new();
        self.diagnostics.retain(|path, by_server| {
            let before = by_server.len();
            by_server.retain(|name, _| !pick(name));
            if by_server.len() != before {
                cleared.push(path.clone());
            }
            !by_server.is_empty()
        });
        for path in cleared {
            cx.emit(LspEvent::Diagnostics(path));
        }
        self.status = None;
        for key in keys {
            self.result_ids.retain(|(k, _), _| k != &key);
            self.live.remove(&key);
            if let Some(Slot::Ready(server)) = self.servers.remove(&key) {
                crate::runtime().spawn(async move { server.shutdown().await });
            }
            // servers nobody uses any more start again with the next file
            if !self.docs.values().any(|d| d.servers.contains(&key)) {
                continue;
            }
            if let Some(spec) = servers::SERVERS.iter().find(|s| s.name == key.0) {
                self.servers.insert(key.clone(), Slot::Starting);
                self.start(*spec, key.1, cx);
            }
        }
        cx.emit(LspEvent::Status);
    }

    // ---------- servers ----------

    fn start(&mut self, spec: ServerSpec, root: PathBuf, cx: &mut Context<Self>) {
        let key: Key = (spec.name, root.clone());
        let Some(binary) = servers::which(spec.binary) else {
            match spec.install {
                Install::Manual(hint) => {
                    self.fail(
                        &key,
                        format!("{} not found — install with `{hint}`", spec.binary),
                        cx,
                    );
                }
                _ => self.install_then_start(spec, root, cx),
            }
            return;
        };
        self.status = Some(format!("Starting {}…", spec.name));
        cx.emit(LspEvent::Status);
        self.starts += 1;
        let id = self.starts;
        self.live.insert(key.clone(), id);
        let config = ServerConfig {
            name: spec.name.to_string(),
            command: binary,
            args: spec.args.iter().map(|s| s.to_string()).collect(),
            root: root.clone(),
            initialization_options: servers::initialization_options(spec.name),
            settings: self.settings.clone(),
            env: servers::environment(spec.name, &root),
        };
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let handle = crate::runtime().spawn(LanguageServer::start(config, tx));
        let name = spec.name;
        cx.spawn(async move |this, cx| {
            let res = match handle.await {
                Ok(r) => r,
                Err(e) => Err(anyhow::anyhow!("{e}")),
            };
            let _ = this.update(cx, |this, cx| {
                let current = this.live.get(&key) == Some(&id);
                match res {
                    Ok(server) if current => this.ready(key.clone(), server, cx),
                    // restarted while it was starting
                    Ok(server) => {
                        drop(crate::runtime().spawn(async move { server.shutdown().await }))
                    }
                    Err(e) if current => this.fail(&key, format!("{name}: {e:#}"), cx),
                    Err(_) => {}
                }
            });
            // server notifications
            while let Some(ev) = rx.recv().await {
                let alive = this.update(cx, |this, cx| {
                    if this.live.get(&key) == Some(&id) {
                        this.on_event(&key, ev, cx);
                    }
                });
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    fn install_then_start(&mut self, spec: ServerSpec, root: PathBuf, cx: &mut Context<Self>) {
        let key: Key = (spec.name, root.clone());
        // several roots may need the same server: install once
        if !self.installing.insert(spec.name) {
            self.servers.remove(&key); // retried on the next open
            return;
        }
        self.status = Some(format!("Installing {}…", spec.name));
        cx.emit(LspEvent::Status);
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { servers::install(&spec) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.installing.remove(spec.name);
                match res {
                    Ok(()) => this.start(spec, root, cx),
                    Err(e) => this.fail(&key, format!("{e:#}"), cx),
                }
            });
        })
        .detach();
    }

    fn ready(&mut self, key: Key, server: Arc<LanguageServer>, cx: &mut Context<Self>) {
        let mut paths = Vec::new();
        for (path, doc) in &self.docs {
            if doc.servers.contains(&key) {
                did_open(&server, path, &doc.lang, doc.version, &doc.text);
                paths.push(path.clone());
            }
        }
        let semantic = server.capabilities.semantic_tokens_provider.is_some();
        self.servers.insert(key.clone(), Slot::Ready(server));
        for path in paths {
            self.pull(&key, &path, cx);
        }
        if semantic {
            cx.emit(LspEvent::SemanticTokens);
        }
        self.status = None;
        cx.emit(LspEvent::Status);
    }

    fn fail(&mut self, key: &Key, msg: String, cx: &mut Context<Self>) {
        eprintln!("[lsp] {msg}");
        self.log.push(msg.clone());
        self.servers.insert(key.clone(), Slot::Failed);
        self.status = Some(msg);
        cx.emit(LspEvent::Status);
    }

    fn on_event(&mut self, key: &Key, ev: ServerEvent, cx: &mut Context<Self>) {
        let name = key.0;
        match ev {
            ServerEvent::Diagnostics(p) => {
                let Some(path) = lsp::uri_to_path(&p.uri) else {
                    return;
                };
                self.set_diagnostics(name, path, p.diagnostics, cx);
            }
            ServerEvent::Refresh("workspace/diagnostic/refresh") => {
                let paths: Vec<PathBuf> = self
                    .docs
                    .iter()
                    .filter(|(_, d)| d.servers.contains(key))
                    .map(|(p, _)| p.clone())
                    .collect();
                for path in paths {
                    self.pull(key, &path, cx);
                }
            }
            ServerEvent::Refresh("workspace/semanticTokens/refresh") => {
                cx.emit(LspEvent::SemanticTokens)
            }
            ServerEvent::Refresh(_) => {}
            ServerEvent::Log(l) => {
                if self.log.len() > 500 {
                    self.log.drain(..100);
                }
                self.log.push(l);
            }
            ServerEvent::Exited => {
                // started again by the next file opened in its project
                if matches!(self.servers.get(key), Some(Slot::Ready(_))) {
                    self.servers.remove(key);
                }
            }
        }
    }

    // ---------- editor providers ----------

    /// Wires hover / definition / completion into an editor.
    pub fn attach(
        manager: &Entity<Self>,
        editor: &Entity<EditorState>,
        path: &Path,
        open_location: OpenLocation,
        peek_references: OpenLocation,
        cx: &mut App,
    ) {
        let provider = Rc::new(Provider {
            manager: manager.downgrade(),
            path: path.to_path_buf(),
        });
        let current = path.to_path_buf();
        let trigger = provider.clone();
        close_stale_completions(
            editor,
            Rc::new(move |c, cx| trigger.is_completion_trigger(0, c.encode_utf8(&mut [0; 4]), cx)),
            cx,
        );
        editor.update(cx, |s, _| {
            let l = s.lsp_mut();
            l.hover_provider = Some(provider.clone());
            l.definition_provider = Some(provider.clone());
            l.completion_provider = Some(provider.clone());
            l.semantic_tokens_provider = Some(provider.clone());
            l.semantic_token_style = Some(Rc::new(crate::vscode_theme::semantic_style));
            l.set_completion_highlighter(Rc::new(highlight_completion));
            // Go to Definition in another file opens it in the workspace.
            l.show_document = Some(Rc::new(move |params, window, cx| {
                // ⌘+click on a definition itself -> references (VS Code's
                // editor.gotoLocation.alternativeDefinitionCommand)
                // This runs inside the editor's own update; the workspace reads
                // that editor, so act after the update has finished.
                if let Some((p, pos)) = parse_refs_uri(&params.uri) {
                    let peek = peek_references.clone();
                    window.defer(cx, move |window, cx| peek(p, pos, window, cx));
                    return true;
                }
                match lsp::uri_to_path(&params.uri) {
                    Some(p) if p != current => {
                        let pos = params.selection.map(|r| r.start).unwrap_or_default();
                        let open = open_location.clone();
                        window.defer(cx, move |window, cx| open(p, pos, window, cx));
                        true
                    }
                    _ => false,
                }
            }));
        });
    }
}

fn flatten_symbols(
    syms: &[lt::DocumentSymbol],
    container: &str,
    out: &mut Vec<crate::quick_open::Symbol>,
) {
    for s in syms {
        out.push(crate::quick_open::Symbol {
            name: s.name.clone(),
            icon: symbol_icon(s.kind),
            container: container.to_string(),
            line: s.selection_range.start.line,
            col: s.selection_range.start.character,
        });
        if let Some(children) = &s.children {
            let inner = if container.is_empty() {
                s.name.clone()
            } else {
                format!("{container}.{}", s.name)
            };
            flatten_symbols(children, &inner, out);
        }
    }
}

/// Codicon for an LSP symbol kind, as VS Code shows it.
fn symbol_icon(kind: lt::SymbolKind) -> &'static str {
    match kind {
        lt::SymbolKind::FILE => "symbol-file",
        lt::SymbolKind::MODULE => "symbol-module",
        lt::SymbolKind::NAMESPACE => "symbol-namespace",
        lt::SymbolKind::PACKAGE => "symbol-package",
        lt::SymbolKind::CLASS => "symbol-class",
        lt::SymbolKind::METHOD => "symbol-method",
        lt::SymbolKind::PROPERTY => "symbol-property",
        lt::SymbolKind::FIELD => "symbol-field",
        lt::SymbolKind::CONSTRUCTOR => "symbol-constructor",
        lt::SymbolKind::ENUM => "symbol-enum",
        lt::SymbolKind::INTERFACE => "symbol-interface",
        lt::SymbolKind::FUNCTION => "symbol-function",
        lt::SymbolKind::VARIABLE => "symbol-variable",
        lt::SymbolKind::CONSTANT => "symbol-constant",
        lt::SymbolKind::STRING => "symbol-string",
        lt::SymbolKind::NUMBER => "symbol-number",
        lt::SymbolKind::BOOLEAN => "symbol-boolean",
        lt::SymbolKind::ARRAY => "symbol-array",
        lt::SymbolKind::OBJECT => "symbol-object",
        lt::SymbolKind::KEY => "symbol-key",
        lt::SymbolKind::NULL => "symbol-null",
        lt::SymbolKind::ENUM_MEMBER => "symbol-enum-member",
        lt::SymbolKind::STRUCT => "symbol-struct",
        lt::SymbolKind::EVENT => "symbol-event",
        lt::SymbolKind::OPERATOR => "symbol-operator",
        lt::SymbolKind::TYPE_PARAMETER => "symbol-type-parameter",
        _ => "symbol-misc",
    }
}

fn did_open(server: &LanguageServer, path: &Path, lang: &str, version: i32, text: &str) {
    server.notify::<lt::notification::DidOpenTextDocument>(lt::DidOpenTextDocumentParams {
        text_document: lt::TextDocumentItem::new(
            lsp::path_to_uri(path),
            lang.to_string(),
            version,
            text.to_string(),
        ),
    });
}

struct Provider {
    manager: WeakEntity<LspManager>,
    path: PathBuf,
}

impl Provider {
    fn servers(
        &self,
        cx: &App,
        pred: impl Fn(&lt::ServerCapabilities) -> bool,
    ) -> Vec<Arc<LanguageServer>> {
        self.manager
            .upgrade()
            .map(|m| {
                m.read(cx)
                    .servers_for(&self.path)
                    .into_iter()
                    .filter(|s| pred(&s.capabilities))
                    .collect()
            })
            .unwrap_or_default()
    }

    fn position(&self, text: &Rope, offset: usize) -> lt::TextDocumentPositionParams {
        lt::TextDocumentPositionParams {
            text_document: lt::TextDocumentIdentifier::new(lsp::path_to_uri(&self.path)),
            position: text.offset_to_position(offset),
        }
    }
}

thread_local! {
    static HOVER_NOW: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The next hover request was asked for (vim `K`), so it skips the mouse delay.
pub fn hover_now() {
    HOVER_NOW.with(|f| f.set(true));
}

// ---------- semantic tokens ----------

/// Token types the editor knows by name: LSP's standard ones and those
/// Python servers add. A server's own legend is mapped onto these by name.
const TOKEN_TYPES: &[&str] = &[
    "namespace",
    "type",
    "class",
    "enum",
    "interface",
    "struct",
    "typeParameter",
    "parameter",
    "variable",
    "property",
    "enumMember",
    "event",
    "function",
    "method",
    "macro",
    "keyword",
    "modifier",
    "comment",
    "string",
    "number",
    "regexp",
    "operator",
    "decorator",
    "label",
    "selfParameter",
    "clsParameter",
    "builtinConstant",
    "member",
];

/// Modifiers that change a color in VS Code themes; the others are dropped.
const TOKEN_MODIFIERS: &[&str] = &["async", "defaultLibrary", "readonly", "static"];

/// Legend index of a type with a set of [`TOKEN_MODIFIERS`] (bit i = modifier i).
fn token_index(ty: usize, mods: u32) -> u32 {
    (ty as u32) << TOKEN_MODIFIERS.len() | mods
}

/// "variable.defaultLibrary.readonly" for every type x modifier set, in
/// [`token_index`] order (modifiers sorted, as the style resolver expects).
fn legend() -> lt::SemanticTokensLegend {
    static NAMES: std::sync::OnceLock<Vec<lt::SemanticTokenType>> = std::sync::OnceLock::new();
    let names = NAMES.get_or_init(|| {
        let mut v = Vec::new();
        for ty in TOKEN_TYPES {
            for mask in 0..1u32 << TOKEN_MODIFIERS.len() {
                let mut name = ty.to_string();
                for (i, m) in TOKEN_MODIFIERS.iter().enumerate() {
                    if mask & 1 << i != 0 {
                        name.push('.');
                        name.push_str(m);
                    }
                }
                v.push(lt::SemanticTokenType::new(Box::leak(name.into_boxed_str())));
            }
        }
        v
    });
    lt::SemanticTokensLegend {
        token_types: names.clone(),
        token_modifiers: vec![],
    }
}

/// A server's raw tokens (`data`: 5 numbers per token) re-encoded against
/// [`legend`]; tokens of unknown types are dropped (tree-sitter colors stay).
fn remap_tokens(data: &[u32], server: &lt::SemanticTokensLegend) -> lt::SemanticTokens {
    let types: Vec<Option<usize>> = server
        .token_types
        .iter()
        .map(|t| TOKEN_TYPES.iter().position(|n| *n == t.as_str()))
        .collect();
    let mods: Vec<Option<usize>> = server
        .token_modifiers
        .iter()
        .map(|m| TOKEN_MODIFIERS.iter().position(|n| *n == m.as_str()))
        .collect();
    let mut out = Vec::with_capacity(data.len() / 5);
    // deltas are relative to the previous token, so a dropped token's delta
    // carries over to the next kept one
    let (mut line, mut start) = (0u32, 0u32);
    let (mut last_line, mut last_start) = (0u32, 0u32);
    for t in data.as_chunks::<5>().0 {
        let (dl, ds, len, ty, bits) = (t[0], t[1], t[2], t[3], t[4]);
        if dl > 0 {
            line += dl;
            start = ds;
        } else {
            start += ds;
        }
        let Some(Some(ty)) = types.get(ty as usize) else {
            continue;
        };
        let mut mask = 0;
        for (i, m) in mods.iter().enumerate() {
            if bits & 1 << i != 0
                && let Some(j) = m
            {
                mask |= 1 << j;
            }
        }
        let delta_line = line - last_line;
        let delta_start = if delta_line == 0 {
            start - last_start
        } else {
            start
        };
        out.push(lt::SemanticToken {
            delta_line,
            delta_start,
            length: len,
            token_type: token_index(*ty, mask),
            token_modifiers_bitset: 0,
        });
        (last_line, last_start) = (line, start);
    }
    lt::SemanticTokens {
        result_id: None,
        data: out,
    }
}

impl DocumentRangeSemanticTokensProvider for Provider {
    fn legend(&self) -> lt::SemanticTokensLegend {
        legend()
    }

    fn semantic_tokens(
        &self,
        _: &Rope,
        _: std::ops::Range<usize>,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<anyhow::Result<lt::SemanticTokens>> {
        if !crate::vscode_theme::semantic_highlighting_enabled() {
            return Task::ready(Ok(lt::SemanticTokens::default()));
        }
        let server = self
            .servers(cx, |c| c.semantic_tokens_provider.is_some())
            .into_iter()
            .last();
        let Some(server) = server else {
            return Task::ready(Ok(lt::SemanticTokens::default()));
        };
        let server_legend = match &server.capabilities.semantic_tokens_provider {
            Some(lt::SemanticTokensServerCapabilities::SemanticTokensOptions(o)) => {
                o.legend.clone()
            }
            Some(lt::SemanticTokensServerCapabilities::SemanticTokensRegistrationOptions(o)) => {
                o.semantic_tokens_options.legend.clone()
            }
            None => return Task::ready(Ok(lt::SemanticTokens::default())),
        };
        let uri = lsp::path_to_uri(&self.path);
        cx.background_executor().spawn(async move {
            let res = server
                .request_value(
                    "textDocument/semanticTokens/full",
                    serde_json::json!({"textDocument": {"uri": uri.as_str()}}),
                )
                .await?;
            let data: Vec<u32> = res
                .get("data")
                .and_then(|d| serde_json::from_value(d.clone()).ok())
                .unwrap_or_default();
            Ok(remap_tokens(&data, &server_legend))
        })
    }
}

/// How long the mouse must rest on a symbol before its hover opens. The
/// editor waits 150 ms itself and cancels the request on every mouse move.
const HOVER_REST: std::time::Duration = std::time::Duration::from_millis(850);

impl HoverProvider for Provider {
    fn hover(
        &self,
        text: &Rope,
        offset: usize,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<anyhow::Result<Option<lt::Hover>>> {
        let servers = self.servers(cx, |c| c.hover_provider.is_some());
        let pos = self.position(text, offset);
        let delay = (!HOVER_NOW.with(|f| f.replace(false))).then_some(HOVER_REST);
        let executor = cx.background_executor().clone();
        cx.background_executor().spawn(async move {
            if let Some(d) = delay {
                executor.timer(d).await;
            }
            // first server with an answer (ty has types; ruff only lint docs)
            for s in servers.iter().rev() {
                let params = lt::HoverParams {
                    text_document_position_params: pos.clone(),
                    work_done_progress_params: Default::default(),
                };
                if let Ok(Some(h)) = s.request::<lt::request::HoverRequest>(params).await {
                    return Ok(Some(h));
                }
            }
            Ok(None)
        })
    }
}

impl DefinitionProvider for Provider {
    fn definitions(
        &self,
        text: &Rope,
        offset: usize,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<anyhow::Result<Vec<lt::LocationLink>>> {
        let servers = self.servers(cx, |c| c.definition_provider.is_some());
        let pos = self.position(text, offset);
        let here = self.path.clone();
        cx.background_executor().spawn(async move {
            let here_uri = lsp::path_to_uri(&here);
            for s in servers.iter().rev() {
                let params = lt::GotoDefinitionParams {
                    text_document_position_params: pos.clone(),
                    work_done_progress_params: Default::default(),
                    partial_result_params: Default::default(),
                };
                let links = match s.request::<lt::request::GotoDefinition>(params).await {
                    Ok(Some(lt::GotoDefinitionResponse::Scalar(l))) => vec![link(l)],
                    Ok(Some(lt::GotoDefinitionResponse::Array(ls))) => {
                        ls.into_iter().map(link).collect()
                    }
                    Ok(Some(lt::GotoDefinitionResponse::Link(ls))) => ls,
                    _ => vec![],
                };
                if !links.is_empty() {
                    // Already on the definition: offer references instead.
                    let on_itself = links.iter().all(|l| {
                        l.target_uri == here_uri
                            && contains(&l.target_selection_range, pos.position)
                    });
                    if on_itself {
                        return Ok(refs_link(&here, pos.position).into_iter().collect());
                    }
                    return Ok(links);
                }
            }
            Ok(vec![])
        })
    }
}

const REFS_SCHEME: &str = "ferrum-refs://";

/// A pseudo-location meaning "show references of the symbol at pos".
fn refs_link(path: &Path, pos: lt::Position) -> Option<lt::LocationLink> {
    let file = lsp::path_to_uri(path);
    let uri: lt::Uri = format!(
        "{REFS_SCHEME}{}#{}:{}",
        file.as_str().strip_prefix("file://")?,
        pos.line,
        pos.character
    )
    .parse()
    .ok()?;
    let r = lt::Range::new(pos, pos);
    Some(lt::LocationLink {
        origin_selection_range: None,
        target_uri: uri,
        target_range: r,
        target_selection_range: r,
    })
}

fn parse_refs_uri(uri: &lt::Uri) -> Option<(PathBuf, lt::Position)> {
    let rest = uri.as_str().strip_prefix(REFS_SCHEME)?;
    let (path, frag) = rest.rsplit_once('#')?;
    let (l, c) = frag.split_once(':')?;
    let file: lt::Uri = format!("file://{path}").parse().ok()?;
    Some((
        lsp::uri_to_path(&file)?,
        lt::Position::new(l.parse().ok()?, c.parse().ok()?),
    ))
}

fn contains(r: &lt::Range, p: lt::Position) -> bool {
    (r.start.line, r.start.character) <= (p.line, p.character)
        && (p.line, p.character) <= (r.end.line, r.end.character)
}

fn link(l: lt::Location) -> lt::LocationLink {
    lt::LocationLink {
        origin_selection_range: None,
        target_uri: l.uri,
        target_range: l.range,
        target_selection_range: l.range,
    }
}

/// Closes the completion menu once the caret leaves the word it was opened
/// for. Typing over an auto-closed `)` only moves the caret, which the editor
/// does not treat as an edit, so the menu stayed up and Enter took its item.
pub fn close_stale_completions(editor: &Entity<EditorState>, is_trigger: IsTrigger, cx: &mut App) {
    cx.observe(editor, move |editor, cx| {
        let stale = {
            let e = editor.read(cx);
            if !e.completion_menu_state().open {
                return;
            }
            let prev = e.text().chars_at(e.cursor()).reversed().next();
            match prev {
                Some(c) if is_word_char(c) => false,
                Some(c) => !is_trigger(c, cx),
                None => false,
            }
        };
        if stale {
            editor.update(cx, |e, cx| e.dismiss_completion_overlay(cx));
        }
    })
    .detach();
}

fn is_trigger_char(caps: &lt::ServerCapabilities, c: char) -> bool {
    let mut buf = [0; 4];
    let c: &str = c.encode_utf8(&mut buf);
    caps.completion_provider
        .as_ref()
        .and_then(|p| p.trigger_characters.as_ref())
        .is_some_and(|t| t.iter().any(|t| t == c))
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// The identifier prefix that ends at `offset`.
fn word_before(text: &Rope, offset: usize) -> String {
    let rev: String = text
        .chars_at(offset)
        .reversed()
        .take_while(|c| is_word_char(*c))
        .collect();
    rev.chars().rev().collect()
}

/// Highlights the typed word in a completion label. The editor's query runs
/// from where the menu opened (`app.i`), so only its trailing word counts.
fn highlight_completion(query: &str, item: &lt::CompletionItem) -> Vec<std::ops::Range<usize>> {
    let word_len: usize = query
        .chars()
        .rev()
        .take_while(|c| is_word_char(*c))
        .map(char::len_utf8)
        .sum();
    let mut want = query[query.len() - word_len..]
        .chars()
        .flat_map(char::to_lowercase)
        .peekable();
    let mut out = Vec::new();
    for (i, c) in item.label.char_indices() {
        let Some(&w) = want.peek() else { break };
        if c.to_lowercase().eq(std::iter::once(w)) {
            out.push(i..i + c.len_utf8());
            want.next();
        }
    }
    if want.peek().is_some() {
        Vec::new()
    } else {
        out
    }
}

impl CompletionProvider for Provider {
    fn completions(
        &self,
        text: &Rope,
        offset: usize,
        trigger: lt::CompletionContext,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<anyhow::Result<lt::CompletionResponse>> {
        // The editor reports its whole query as the "trigger character";
        // servers want the one character, or `Invoked` while typing a word.
        let typed = text
            .chars_at(offset)
            .reversed()
            .next()
            .filter(|c| !is_word_char(*c));
        let trigger = match (trigger.trigger_kind, typed) {
            (lt::CompletionTriggerKind::TRIGGER_CHARACTER, Some(c)) => lt::CompletionContext {
                trigger_kind: lt::CompletionTriggerKind::TRIGGER_CHARACTER,
                trigger_character: Some(c.to_string()),
            },
            _ => lt::CompletionContext {
                trigger_kind: lt::CompletionTriggerKind::INVOKED,
                trigger_character: None,
            },
        };
        let servers = self.servers(cx, |c| {
            match (
                c.completion_provider.is_some(),
                &trigger.trigger_character,
                typed,
            ) {
                (false, ..) => false,
                (true, Some(_), Some(ch)) => is_trigger_char(c, ch),
                _ => true,
            }
        });
        let pos = self.position(text, offset);
        // The editor's fallback replaces everything typed since the menu
        // opened (`app.i`, not just `i`), so pin every item to the word at
        // the caret, as the LSP spec says for items without a `textEdit`.
        let word = word_before(text, offset);
        let end = pos.position;
        let start = lt::Position::new(
            end.line,
            end.character
                .saturating_sub(word.encode_utf16().count() as u32),
        );
        let word_range = lt::Range::new(start, end);
        cx.background_executor().spawn(async move {
            let mut items = Vec::new();
            for s in &servers {
                let params = lt::CompletionParams {
                    text_document_position: pos.clone(),
                    work_done_progress_params: Default::default(),
                    partial_result_params: Default::default(),
                    context: Some(trigger.clone()),
                };
                match s.request::<lt::request::Completion>(params).await {
                    Ok(Some(lt::CompletionResponse::Array(v))) => items.extend(v),
                    Ok(Some(lt::CompletionResponse::List(l))) => items.extend(l.items),
                    _ => {}
                }
            }
            for item in &mut items {
                if item.text_edit.is_none() {
                    let new_text = item
                        .insert_text
                        .clone()
                        .unwrap_or_else(|| item.label.clone());
                    item.text_edit = Some(lt::CompletionTextEdit::Edit(lt::TextEdit {
                        range: word_range,
                        new_text,
                    }));
                }
            }
            Ok(lt::CompletionResponse::Array(items))
        })
    }

    /// Like VS Code: identifier characters, plus whatever the file's servers
    /// declare (`.` for Python, `:` only where the language uses `::`).
    fn is_completion_trigger(&self, _offset: usize, new_text: &str, cx: &mut App) -> bool {
        let Some(c) = new_text.chars().last() else {
            return false;
        };
        is_word_char(c) || !self.servers(cx, |caps| is_trigger_char(caps, c)).is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::{Path, highlight_completion, lt, parse_refs_uri, refs_link};

    #[test]
    fn completion_highlight_uses_trailing_word() {
        let item = lt::CompletionItem {
            label: "include_router".into(),
            ..Default::default()
        };
        assert_eq!(highlight_completion("app.i", &item), vec![0..1]);
        assert!(highlight_completion("app.", &item).is_empty());
        assert_eq!(highlight_completion("app.ir", &item), vec![0..1, 8..9]);
        assert!(highlight_completion("app.zz", &item).is_empty());
    }

    #[test]
    fn refs_uri_roundtrip() {
        let p = Path::new("/Users/me/my dir/m.py");
        let link = refs_link(p, lt::Position::new(3, 7)).unwrap();
        assert_eq!(
            parse_refs_uri(&link.target_uri),
            Some((p.to_path_buf(), lt::Position::new(3, 7)))
        );
        assert!(parse_refs_uri(&lsp::path_to_uri(p)).is_none());
    }
}

#[cfg(test)]
mod repro_tests {
    use super::{CompletionProvider, EditorState, Rc, Rope, is_word_char, lt};
    use gpui::{
        App, AppContext as _, Context, Entity, IntoElement, Render, Task, TestAppContext,
        VisualTestContext, Window,
    };
    use gpui_component::{Root, input::Editor};

    struct Fake;
    impl CompletionProvider for Fake {
        fn completions(
            &self,
            _: &Rope,
            _: usize,
            _: lt::CompletionContext,
            _: &mut Window,
            _: &mut App,
        ) -> Task<anyhow::Result<lt::CompletionResponse>> {
            let item = |l: &str| lt::CompletionItem {
                label: l.into(),
                ..Default::default()
            };
            Task::ready(Ok(lt::CompletionResponse::Array(vec![
                item("False"),
                item("FastAPI"),
            ])))
        }
        fn is_completion_trigger(&self, _: usize, t: &str, _: &mut App) -> bool {
            t.chars().last().is_some_and(is_word_char)
        }
    }

    struct V(Entity<EditorState>);
    impl Render for V {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            Editor::new(&self.0)
        }
    }

    /// Typing over an auto-closed `)` closes the menu; nothing reopens it on `:`.
    #[gpui::test]
    fn menu_closes_when_caret_leaves_the_word(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        let mut ed = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let e = cx.new(|cx| {
                let mut s = EditorState::new(window, cx).language("python");
                s.lsp_mut().completion_provider = Some(Rc::new(Fake));
                s
            });
            ed = Some(e.clone());
            let v = cx.new(|_| V(e));
            Root::new(v, window, cx)
        });
        let ed = ed.unwrap();
        cx.update(|_, cx| super::close_stale_completions(&ed, Rc::new(|c, _| c == '.'), cx));
        cx.update(|window, cx| ed.update(cx, |e, cx| e.focus(window, cx)));
        cx.run_until_parked();
        let cx: &mut VisualTestContext = cx;
        let mut log = String::new();
        for ch in "def f(app: FastAPI):".chars() {
            cx.update(|window, cx| {
                ed.update(cx, |e, cx| {
                    gpui::EntityInputHandler::replace_text_in_range(
                        e,
                        None,
                        &ch.to_string(),
                        window,
                        cx,
                    )
                })
            });
            cx.run_until_parked();
            let (open, text) = cx.update(|_, cx| {
                let e = ed.read(cx);
                (e.completion_menu_state().open, e.text().to_string())
            });
            log.push_str(if open { "+" } else { "." });
            let _ = text;
        }
        // d e f _ f ( a p p : _ F a s t A P I ) :
        assert_eq!(log, "+++.+.+++..+++++++..");
    }

    #[test]
    fn semantic_tokens_map_onto_the_editor_legend() {
        let server = lt::SemanticTokensLegend {
            token_types: vec!["variable".into(), "weirdThing".into(), "function".into()],
            token_modifiers: vec![
                "declaration".into(),
                "readonly".into(),
                "defaultLibrary".into(),
            ],
        };
        // variable(readonly) at 0:0, unknown at 0:4 (dropped), function(defaultLibrary) at 1:2
        let data = [0, 0, 3, 0, 0b010, 0, 4, 2, 1, 0, 1, 2, 5, 2, 0b101];
        let out = super::remap_tokens(&data, &server);
        let legend = super::legend();
        let names: Vec<&str> = out
            .data
            .iter()
            .map(|t| legend.token_types[t.token_type as usize].as_str())
            .collect();
        assert_eq!(names, ["variable.readonly", "function.defaultLibrary"]);
        let pos: Vec<(u32, u32)> = out
            .data
            .iter()
            .map(|t| (t.delta_line, t.delta_start))
            .collect();
        assert_eq!(pos, [(0, 0), (1, 2)]);
    }
}
