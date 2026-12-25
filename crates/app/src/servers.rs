//! Language servers matching the user's VS Code setup, resolved without VS Code:
//! ferrum's own install dir first, then PATH and the usual tool dirs.
//! Missing servers that VS Code would have bundled are installed into
//! `~/.local/share/ferrum/servers` (npm packages, uv tools).

use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

#[derive(Clone, Copy)]
pub enum Install {
    /// npm packages (installed with `npm install --prefix <ferrum servers dir>`)
    Npm(&'static [&'static str]),
    /// a Python tool installed with `uv tool install` into ferrum's dir
    Uv(&'static str),
    /// user-managed (gopls, rust-analyzer, clangd): never auto-installed
    Manual(&'static str),
}

#[derive(Clone, Copy)]
pub struct ServerSpec {
    pub name: &'static str,
    pub binary: &'static str,
    pub args: &'static [&'static str],
    /// VS Code language ids handled by this server.
    pub languages: &'static [&'static str],
    /// Files marking a project root (searched upwards from the file).
    pub root_markers: &'static [&'static str],
    pub install: Install,
}

/// Same set as the user's VS Code: ruff + ty (extensions), golang.go,
/// rust-analyzer, clangd, and VS Code's built-in TS/JSON/HTML/CSS servers.
pub const SERVERS: &[ServerSpec] = &[
    ServerSpec {
        name: "ruff",
        binary: "ruff",
        args: &["server"],
        languages: &["python"],
        root_markers: &[
            "pyproject.toml",
            "ruff.toml",
            ".ruff.toml",
            "setup.py",
            "setup.cfg",
        ],
        install: Install::Uv("ruff"),
    },
    ServerSpec {
        name: "ty",
        binary: "ty",
        args: &["server"],
        languages: &["python"],
        root_markers: &["pyproject.toml", "ty.toml", "setup.py", "setup.cfg"],
        install: Install::Uv("ty"),
    },
    ServerSpec {
        name: "gopls",
        binary: "gopls",
        args: &[],
        languages: &["go", "go.mod", "go.work", "gotmpl"],
        root_markers: &["go.work", "go.mod"],
        install: Install::Manual("go install golang.org/x/tools/gopls@latest"),
    },
    ServerSpec {
        name: "rust-analyzer",
        binary: "rust-analyzer",
        args: &[],
        languages: &["rust"],
        root_markers: &["Cargo.toml"],
        install: Install::Manual("brew install rust-analyzer"),
    },
    ServerSpec {
        name: "clangd",
        binary: "clangd",
        args: &[],
        languages: &["c", "cpp", "objective-c", "objective-cpp", "cuda-cpp"],
        root_markers: &[
            "compile_commands.json",
            ".clangd",
            "CMakeLists.txt",
            "Makefile",
        ],
        install: Install::Manual("xcode-select --install"),
    },
    ServerSpec {
        name: "typescript",
        binary: "typescript-language-server",
        args: &["--stdio"],
        languages: &[
            "typescript",
            "typescriptreact",
            "javascript",
            "javascriptreact",
        ],
        root_markers: &["tsconfig.json", "jsconfig.json", "package.json"],
        // typescript-language-server drives tsserver.js, which TypeScript 7 (native) dropped
        install: Install::Npm(&["typescript-language-server", "typescript@6"]),
    },
    ServerSpec {
        name: "json",
        binary: "vscode-json-language-server",
        args: &["--stdio"],
        languages: &["json", "jsonc"],
        root_markers: &["package.json"],
        install: Install::Npm(&["vscode-langservers-extracted"]),
    },
    ServerSpec {
        name: "html",
        binary: "vscode-html-language-server",
        args: &["--stdio"],
        languages: &["html"],
        root_markers: &["package.json"],
        install: Install::Npm(&["vscode-langservers-extracted"]),
    },
    ServerSpec {
        name: "css",
        binary: "vscode-css-language-server",
        args: &["--stdio"],
        languages: &["css", "scss", "less"],
        root_markers: &["package.json"],
        install: Install::Npm(&["vscode-langservers-extracted"]),
    },
];

/// `initializationOptions` per server.
pub fn initialization_options(name: &str) -> Option<Value> {
    match name {
        // VS Code ships its own TypeScript and uses it when the project has
        // none; do the same with ferrum's copy (project's own still wins).
        "typescript" => {
            let tsserver = install_dir().join("node_modules/typescript/lib/tsserver.js");
            tsserver
                .is_file()
                .then(|| serde_json::json!({"tsserver": {"fallbackPath": tsserver}}))
        }
        _ => None,
    }
}

/// Process environment for a server started at `root`. Python servers get
/// the project's virtualenv (like the Python/ty extensions select it in VS
/// Code), so imports resolve against installed packages, not the system Python.
pub fn environment(name: &str, root: &Path) -> Vec<(String, String)> {
    match name {
        _ if follows_python_env(name) => python_env(root)
            .map(|venv| vec![("VIRTUAL_ENV".into(), venv.display().to_string())])
            .unwrap_or_default(),
        _ => Vec::new(),
    }
}

/// Folder names a project's virtualenv usually has.
pub const VENV_DIRS: &[&str] = &[".venv", "venv", ".env"];

/// Servers that resolve imports against the virtualenv: restarted when
/// packages are installed or removed there.
pub fn follows_python_env(name: &str) -> bool {
    name == "ty"
}

/// Nearest virtualenv: `$VIRTUAL_ENV` if it belongs to this project, else
/// `.venv` / `venv` / `.env` with a `pyvenv.cfg` in `root` or its ancestors
/// (up to, not including, the home directory).
pub fn python_env(root: &Path) -> Option<PathBuf> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    if let Some(active) = std::env::var_os("VIRTUAL_ENV").map(PathBuf::from)
        && active.parent().is_some_and(|p| root.starts_with(p))
    {
        return Some(active);
    }
    for dir in root.ancestors() {
        if home.as_deref() == Some(dir) {
            break;
        }
        for name in VENV_DIRS {
            let venv = dir.join(name);
            if venv.join("pyvenv.cfg").is_file() {
                return Some(venv);
            }
        }
    }
    None
}

pub fn for_language(lang: &str) -> impl Iterator<Item = &'static ServerSpec> + '_ {
    SERVERS.iter().filter(move |s| s.languages.contains(&lang))
}

/// `~/.local/share/ferrum/servers`
pub fn install_dir() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".local/share/ferrum/servers")
}

fn search_dirs() -> Vec<PathBuf> {
    let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
    let mut dirs = vec![
        install_dir().join("bin"),
        install_dir().join("node_modules/.bin"),
    ];
    if let Some(path) = std::env::var_os("PATH") {
        dirs.extend(std::env::split_paths(&path));
    }
    // GUI launches (Finder/Dock) get a minimal PATH; add the usual tool dirs.
    dirs.extend(
        [".local/bin", "go/bin", ".cargo/bin"]
            .iter()
            .map(|d| home.join(d))
            .chain(
                ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin"]
                    .iter()
                    .map(PathBuf::from),
            ),
    );
    dirs
}

pub fn which(binary: &str) -> Option<PathBuf> {
    search_dirs()
        .into_iter()
        .map(|d| d.join(binary))
        .find(|p| p.is_file())
}

/// Nearest ancestor (up to `stop`) containing one of `markers`, else `fallback`.
pub fn find_root(file: &Path, markers: &[&str], stop: &Path, fallback: &Path) -> PathBuf {
    for dir in file.ancestors().skip(1) {
        if markers.iter().any(|m| dir.join(m).exists()) {
            return dir.to_path_buf();
        }
        if dir == stop {
            break;
        }
    }
    fallback.to_path_buf()
}

/// Flat VS Code settings ("ruff.lineLength": 100) -> nested sections
/// ({"ruff": {"lineLength": 100}}) for `workspace/configuration`.
pub fn nested_settings(flat: &Value) -> Value {
    let mut root = Map::new();
    for (key, value) in flat.as_object().into_iter().flatten() {
        if key.starts_with('[') {
            continue; // language-specific overrides
        }
        let parts: Vec<&str> = key.split('.').collect();
        insert_path(&mut root, &parts, value.clone());
    }
    Value::Object(root)
}

fn insert_path(map: &mut Map<String, Value>, parts: &[&str], value: Value) {
    match parts {
        [] => {}
        [last] => {
            map.insert(last.to_string(), value);
        }
        [first, rest @ ..] => {
            let child = map
                .entry(first.to_string())
                .or_insert_with(|| Value::Object(Map::new()));
            if !child.is_object() {
                *child = Value::Object(Map::new());
            }
            if let Value::Object(m) = child {
                insert_path(m, rest, value);
            }
        }
    }
}

/// Installs a missing server into ferrum's dir. Blocking; run off the UI thread.
pub fn install(spec: &ServerSpec) -> anyhow::Result<()> {
    let dir = install_dir();
    std::fs::create_dir_all(&dir)?;
    let status = match spec.install {
        Install::Npm(pkgs) => {
            let npm =
                which("npm").ok_or_else(|| anyhow::anyhow!("npm not found (install Node.js)"))?;
            std::process::Command::new(npm)
                .args(["install", "--no-fund", "--no-audit", "--prefix"])
                .arg(&dir)
                .args(pkgs)
                .status()?
        }
        Install::Uv(pkg) => {
            let uv = which("uv")
                .ok_or_else(|| anyhow::anyhow!("uv not found (https://docs.astral.sh/uv/)"))?;
            std::process::Command::new(uv)
                .args(["tool", "install", "--force", pkg])
                .env("UV_TOOL_DIR", dir.join("uv-tools"))
                .env("UV_TOOL_BIN_DIR", dir.join("bin"))
                .status()?
        }
        Install::Manual(hint) => {
            anyhow::bail!("{} not found; install it with: {hint}", spec.binary)
        }
    };
    anyhow::ensure!(status.success(), "installing {} failed", spec.name);
    Ok(())
}

/// The npm-installed prettier (VS Code's prettier extension prefers the
/// project's own `node_modules/.bin/prettier`; see `formatter.rs`).
pub fn bundled_prettier() -> Option<PathBuf> {
    let p = install_dir().join("node_modules/.bin/prettier");
    p.is_file().then_some(p)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn nests_flat_settings() {
        let flat = json!({"ruff.lineLength": 100, "ruff.lint.select": ["E"], "gopls": {"a": 1}, "[go]": {"x": 1}});
        assert_eq!(
            nested_settings(&flat),
            json!({"ruff": {"lineLength": 100, "lint": {"select": ["E"]}}, "gopls": {"a": 1}})
        );
    }

    #[test]
    fn finds_project_venv() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("svc");
        std::fs::create_dir_all(project.join(".venv")).unwrap();
        std::fs::create_dir_all(project.join("app/sub")).unwrap();
        // a folder named like a venv without pyvenv.cfg is not one
        std::fs::create_dir_all(project.join("app/venv")).unwrap();
        assert_eq!(python_env(&project.join("app/sub")), None);
        std::fs::write(project.join(".venv/pyvenv.cfg"), "home = /usr/bin\n").unwrap();
        assert_eq!(
            python_env(&project.join("app/sub")),
            Some(project.join(".venv"))
        );
        assert_eq!(environment("ty", &project)[0].0, "VIRTUAL_ENV");
        assert!(environment("ruff", &project).is_empty());
    }

    #[test]
    fn python_has_ruff_and_ty() {
        let names: Vec<_> = for_language("python").map(|s| s.name).collect();
        assert_eq!(names, vec!["ruff", "ty"]);
    }
}

#[cfg(test)]
mod live {
    use super::*;

    /// Starts every resolvable server against a scratch project (no VS Code involved).
    #[test]
    #[ignore]
    fn all_servers_initialize() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let dir = std::env::temp_dir().join(format!("ferrum-servers-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("go.mod"), "module x\n\ngo 1.21\n").unwrap();
        std::fs::write(
            dir.join("Cargo.toml"),
            "[package]\nname=\"x\"\nversion=\"0.1.0\"\nedition=\"2021\"\n",
        )
        .unwrap();
        for spec in SERVERS {
            let Some(bin) = which(spec.binary) else {
                println!("✗ {:<14} not found", spec.name);
                continue;
            };
            let cfg = lsp::ServerConfig {
                name: spec.name.into(),
                command: bin,
                args: spec.args.iter().map(|s| s.to_string()).collect(),
                root: dir.clone(),
                initialization_options: initialization_options(spec.name),
                settings: serde_json::json!({}),
                env: Vec::new(),
            };
            let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
            let res = rt.block_on(async {
                tokio::time::timeout(
                    std::time::Duration::from_secs(20),
                    lsp::LanguageServer::start(cfg, tx),
                )
                .await
            });
            match res {
                Ok(Ok(s)) => {
                    let c = &s.capabilities;
                    println!(
                        "✓ {:<14} hover={} definition={} completion={} formatting={} codeActions={}",
                        spec.name,
                        c.hover_provider.is_some(),
                        c.definition_provider.is_some(),
                        c.completion_provider.is_some(),
                        c.document_formatting_provider.is_some(),
                        c.code_action_provider.is_some()
                    );
                    rt.block_on(s.shutdown());
                }
                Ok(Err(e)) => println!("✗ {:<14} {e:#}", spec.name),
                Err(_) => println!("✗ {:<14} timed out", spec.name),
            }
        }
    }

    /// references from ty: definition + 2 calls.
    #[test]
    #[ignore]
    fn ty_finds_references() {
        use lsp::lsp_types as lt;
        let rt = tokio::runtime::Runtime::new().unwrap();
        let dir = std::env::temp_dir().join(format!("ferrum-refs-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("m.py");
        let text = "def show(x):\n    return x\n\nshow(1)\nshow(2)\n";
        std::fs::write(&file, text).unwrap();
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let server = rt
            .block_on(lsp::LanguageServer::start(
                lsp::ServerConfig {
                    name: "ty".into(),
                    command: which("ty").unwrap(),
                    args: vec!["server".into()],
                    root: dir.clone(),
                    initialization_options: None,
                    settings: serde_json::json!({}),
                    env: Vec::new(),
                },
                tx,
            ))
            .unwrap();
        server.notify::<lt::notification::DidOpenTextDocument>(lt::DidOpenTextDocumentParams {
            text_document: lt::TextDocumentItem::new(
                lsp::path_to_uri(&file),
                "python".into(),
                1,
                text.into(),
            ),
        });
        let locs = rt
            .block_on(
                server.request::<lt::request::References>(lt::ReferenceParams {
                    text_document_position: lt::TextDocumentPositionParams {
                        text_document: lt::TextDocumentIdentifier::new(lsp::path_to_uri(&file)),
                        position: lt::Position::new(0, 5),
                    },
                    work_done_progress_params: Default::default(),
                    partial_result_params: Default::default(),
                    context: lt::ReferenceContext {
                        include_declaration: true,
                    },
                }),
            )
            .unwrap()
            .unwrap_or_default();
        println!(
            "{:?}",
            locs.iter().map(|l| l.range.start.line).collect::<Vec<_>>()
        );
        assert_eq!(locs.len(), 3);
        rt.block_on(server.shutdown());
    }
}
