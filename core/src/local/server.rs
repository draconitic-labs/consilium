//! Finding local models and running the engine that serves them.
//!
//! Consilium starts an inference engine for a model file on disk with the
//! command in `CONSILIUM_LOCAL_ENGINE`, one model at a time, and reuses it
//! across app restarts. When that is not set, llama.cpp's `llama-server` is
//! started the same way. It talks to the engine over a small HTTP contract:
//! `/v1/models` and streaming `/v1/chat/completions`, plus the optional
//! `/v1/engine` (described in the README). An engine started by hand is
//! found on the usual local ports or in `CONSILIUM_LOCAL_ENDPOINTS`.
//!
//! The engine's replies drive the agent's tools, so an engine on a local port
//! is used only when this user runs it: on Linux the listening socket's owner
//! is checked, which keeps another account on the same computer from
//! answering in its place. Endpoints the user lists are trusted as listed.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::profile::profile_for;
use super::tools::{home, which};

/// Ports checked for an engine started by hand.
const COMMON_PORTS: [u16; 7] = [8080, 11434, 1234, 8000, 5000, 8081, 8888];
const PROBE_TIMEOUT: Duration = Duration::from_millis(700);
const LOAD_TIMEOUT: Duration = Duration::from_secs(30 * 60);
/// Smaller files are tokenizer or vocabulary stubs, not models. Low enough
/// for small test models such as SmolLM2-135M.
const MIN_MODEL_BYTES: u64 = 64 * 1024 * 1024;
/// File types an engine loads unless `CONSILIUM_LOCAL_FORMATS` says otherwise.
const ENGINE_FORMATS: &str = "gguf";
/// How `llama-server` is started: as many layers and experts on the
/// GPU as fit (`--fit on`), q8_0 KV cache (q4 KV degrades tool calling).
const LLAMA_SERVER_ARGS: &str = "-m {model} --host 127.0.0.1 --port {port} -c {context} --jinja --fit on -fa on -ctk q8_0 -ctv q8_0 -np 1 --no-webui";

/// How Consilium starts an engine for one model file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Engine {
    /// Shown in progress lines.
    pub name: String,
    /// Program and arguments; `{model}`, `{port}` and `{context}` are filled in.
    pub command: Vec<String>,
    /// File types it loads: lowercase extensions without the dot.
    pub formats: Vec<String>,
}

impl Engine {
    /// The engine from `CONSILIUM_LOCAL_ENGINE`, otherwise llama.cpp's
    /// `llama-server` when it is found.
    pub fn configured() -> Option<Self> {
        match std::env::var("CONSILIUM_LOCAL_ENGINE") {
            Ok(template) if !template.trim().is_empty() => Self::from_template(
                &template,
                std::env::var("CONSILIUM_LOCAL_FORMATS").ok().as_deref(),
            ),
            _ => Self::llama_server(),
        }
    }

    /// Parses a shell-style command line; quote paths that contain spaces.
    fn from_template(template: &str, formats: Option<&str>) -> Option<Self> {
        let command = shlex::split(template).filter(|c| !c.is_empty())?;
        let name = Path::new(&command[0])
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| command[0].clone());
        let formats = formats
            .filter(|f| !f.trim().is_empty())
            .unwrap_or(ENGINE_FORMATS)
            .split(',')
            .map(|f| f.trim().trim_start_matches('.').to_ascii_lowercase())
            .filter(|f| !f.is_empty())
            .collect();
        Some(Self {
            name,
            command,
            formats,
        })
    }

    fn llama_server() -> Option<Self> {
        let mut command = vec![llama_server_path()?.display().to_string()];
        command.extend(LLAMA_SERVER_ARGS.split_whitespace().map(str::to_string));
        if let Ok(extra) = std::env::var("CONSILIUM_LLAMA_ARGS") {
            command.extend(extra.split_whitespace().map(str::to_string));
        }
        Some(Self {
            name: "llama-server".to_string(),
            command,
            formats: vec!["gguf".to_string()],
        })
    }

    pub fn loads(&self, path: &Path) -> bool {
        path.extension()
            .map(|e| e.to_string_lossy().to_ascii_lowercase())
            .is_some_and(|e| self.formats.contains(&e))
    }

    /// The command that serves `model_path` on `port`.
    pub fn argv(&self, model_path: &Path, port: u16) -> Vec<String> {
        let context = std::env::var("CONSILIUM_LOCAL_CONTEXT")
            .ok()
            .and_then(|v| v.parse::<u32>().ok())
            .unwrap_or_else(|| profile_for(&model_path.to_string_lossy()).context);
        let model = model_path.display().to_string();
        self.command
            .iter()
            .map(|arg| {
                arg.replace("{model}", &model)
                    .replace("{port}", &port.to_string())
                    .replace("{context}", &context.to_string())
            })
            .collect()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    /// A model a running server already offers.
    Endpoint { base_url: String, model: String },
    /// A model file Consilium can start the engine for.
    File { path: PathBuf, bytes: u64 },
}

#[derive(Debug, Clone)]
pub struct LocalModel {
    /// Stable id: `file:<path>` or `<base_url>#<model>`.
    pub id: String,
    pub name: String,
    pub description: String,
    pub source: Source,
}

impl LocalModel {
    /// The name used to pick a model profile.
    pub fn profile_key(&self) -> String {
        match &self.source {
            Source::Endpoint { model, .. } => model.clone(),
            Source::File { path, .. } => path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
        }
    }
}

fn http() -> reqwest::Client {
    reqwest::Client::builder()
        .connect_timeout(PROBE_TIMEOUT)
        .timeout(Duration::from_secs(5))
        .build()
        .expect("http client")
}

/// Every local model: those running engines offer, then model files on disk
/// that the configured engine loads.
pub async fn discover(managed_port: Option<u16>) -> Vec<LocalModel> {
    let mut models = Vec::new();
    let client = http();
    let mut bases: Vec<String> = std::env::var("CONSILIUM_LOCAL_ENDPOINTS")
        .unwrap_or_default()
        .split(',')
        .map(|s| {
            s.trim()
                .trim_end_matches('/')
                .trim_end_matches("/v1")
                .to_string()
        })
        .filter(|s| !s.is_empty())
        .collect();
    for port in COMMON_PORTS {
        if Some(port) != managed_port && listener_is_mine(port) == Some(true) {
            bases.push(format!("http://127.0.0.1:{port}"));
        }
    }
    let probes = bases.into_iter().map(|base| {
        let client = client.clone();
        async move {
            let response = client
                .get(format!("{base}/v1/models"))
                .timeout(PROBE_TIMEOUT)
                .send()
                .await
                .ok()?;
            let body: Value = response.json().await.ok()?;
            let ids: Vec<String> = body
                .get("data")?
                .as_array()?
                .iter()
                .filter_map(|m| m.get("id").and_then(Value::as_str).map(str::to_string))
                .collect();
            Some((base, ids))
        }
    });
    for (base, ids) in futures::future::join_all(probes)
        .await
        .into_iter()
        .flatten()
    {
        let host = base
            .trim_start_matches("http://")
            .trim_start_matches("https://")
            .to_string();
        for model in ids {
            let profile = profile_for(&model);
            models.push(LocalModel {
                id: format!("{base}#{model}"),
                name: format!("{model} · running at {host}"),
                description: format!(
                    "{} profile. Served by the engine already running at {host}.",
                    profile.label
                ),
                source: Source::Endpoint {
                    base_url: base.clone(),
                    model,
                },
            });
        }
    }
    let Some(engine) = Engine::configured() else {
        return models;
    };
    let formats = engine.formats.clone();
    let files = tokio::task::spawn_blocking(move || scan_model_files(&formats))
        .await
        .unwrap_or_default();
    let mut seen = std::collections::HashSet::new();
    for (path, bytes) in files {
        // The same file copied to two drives is one model.
        if !seen.insert((path.file_name().map(|n| n.to_os_string()), bytes)) {
            continue;
        }
        let stem = file_label(&path);
        let profile = profile_for(&stem);
        let gb = bytes as f64 / 1e9;
        models.push(LocalModel {
            id: format!("file:{}", path.display()),
            name: format!("{stem} · {gb:.1} GB"),
            description: format!(
                "{} profile. File at {}; Consilium starts {} for it when you send.",
                profile.label,
                path.display(),
                engine.name
            ),
            source: Source::File { path, bytes },
        });
    }
    models
}

/// Folders searched for model files: `CONSILIUM_MODEL_DIRS` (separated like
/// PATH), or the usual places: `~/models`, `~/Models`, llama.cpp's download
/// cache and LM Studio's model folders.
pub fn model_dirs() -> Vec<PathBuf> {
    if let Ok(dirs) = std::env::var("CONSILIUM_MODEL_DIRS") {
        return std::env::split_paths(&dirs)
            .filter(|d| d.is_dir())
            .collect();
    }
    [
        "models",
        "Models",
        ".cache/llama.cpp",
        ".lmstudio/models",
        ".cache/lm-studio/models",
    ]
    .iter()
    .map(|dir| home().join(dir))
    .filter(|d| d.is_dir())
    .collect()
}

/// Folders no search goes into: hidden ones and build output.
fn skipped_dir(name: &str) -> bool {
    name.starts_with('.') || matches!(name, "node_modules" | "target")
}

/// Model files with one of `formats` as extension. A model split into
/// `-00001-of-0000N` parts is listed once, by its first part.
fn scan_model_files(formats: &[String]) -> Vec<(PathBuf, u64)> {
    let mut found = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut stack: Vec<(PathBuf, usize)> = model_dirs().into_iter().map(|d| (d, 0)).collect();
    while let Some((dir, depth)) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            let Ok(meta) = entry.metadata() else { continue };
            if meta.is_dir() {
                if depth < 6 && !skipped_dir(&name) {
                    stack.push((path, depth + 1));
                }
                continue;
            }
            let lower = name.to_ascii_lowercase();
            let Some(extension) = lower.rsplit_once('.').map(|(_, e)| e.to_string()) else {
                continue;
            };
            let first_part = !lower.contains("-of-") || lower.contains("-00001-of-");
            if !formats.contains(&extension)
                || lower.contains("mmproj")
                || lower.contains("draft")
                || !first_part
            {
                continue;
            }
            // Split models: report the size of all parts together.
            let mut bytes = meta.len();
            if lower.contains("-00001-of-") {
                if let Ok(siblings) = std::fs::read_dir(&dir) {
                    let prefix = &name[..lower.find("-00001-of-").unwrap_or(0)];
                    bytes = siblings
                        .flatten()
                        .filter(|s| {
                            let n = s.file_name().to_string_lossy().into_owned();
                            n.starts_with(prefix)
                                && n.contains("-of-")
                                && n.to_ascii_lowercase().ends_with(&format!(".{extension}"))
                        })
                        .filter_map(|s| s.metadata().ok().map(|m| m.len()))
                        .sum();
                }
            }
            if bytes < MIN_MODEL_BYTES {
                continue;
            }
            let canonical = std::fs::canonicalize(&path).unwrap_or(path);
            if seen.insert(canonical.clone()) {
                found.push((canonical, bytes));
            }
        }
    }
    // Models the harness has a tuned profile for first, then by size
    // (bigger is usually the main model, not a draft or a test file).
    let rank = |path: &Path| match profile_for(&path.to_string_lossy()).family {
        super::profile::Family::Generic => 1,
        _ => 0,
    };
    found.sort_by(|a, b| rank(&a.0).cmp(&rank(&b.0)).then(b.1.cmp(&a.1)));
    found
}

/// "Qwen4-35B-A3B-UD-Q4_K_M-00001-of-00002.gguf" -> "Qwen4-35B-A3B-UD-Q4_K_M (2 files)".
fn file_label(path: &Path) -> String {
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let digits = |t: &str| t.len() == 5 && t.bytes().all(|b| b.is_ascii_digit());
    if let Some((head, total)) = stem.rsplit_once("-of-") {
        if let Some((name, part)) = head.rsplit_once('-') {
            if digits(part) && digits(total) {
                return format!("{name} ({} files)", total.trim_start_matches('0'));
            }
        }
    }
    stem
}

/// llama.cpp's server: `CONSILIUM_LLAMA_SERVER`, or `llama-server` on PATH.
pub fn llama_server_path() -> Option<PathBuf> {
    std::env::var_os("CONSILIUM_LLAMA_SERVER")
        .map(PathBuf::from)
        .filter(|p| p.is_file())
        .or_else(|| which("llama-server"))
}

/// Where the engine's record and logs and the agent's saved output go:
/// `$XDG_CACHE_HOME/consilium` or `~/.cache/consilium`, readable by this user
/// only.
pub fn state_dir() -> PathBuf {
    let dir = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
        .unwrap_or_else(|| home().join(".cache"))
        .join("consilium");
    let _ = super::tools::private_dir(&dir);
    dir
}

/// Whether every socket listening on `port` on this computer belongs to this
/// user. `None` where that cannot be read (only Linux exposes it).
pub fn listener_is_mine(port: u16) -> Option<bool> {
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::MetadataExt;
        let me = std::fs::metadata("/proc/self").ok()?.uid();
        let mut owners = Vec::new();
        for table in ["/proc/net/tcp", "/proc/net/tcp6"] {
            let Ok(text) = std::fs::read_to_string(table) else {
                continue;
            };
            owners.extend(listening_uids(&text, port));
        }
        Some(!owners.is_empty() && owners.iter().all(|uid| *uid == me))
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = port;
        None
    }
}

/// Owners of the sockets in a `/proc/net/tcp` table that listen on `port`.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn listening_uids(table: &str, port: u16) -> Vec<u32> {
    const LISTEN: &str = "0A";
    table
        .lines()
        .skip(1)
        .filter_map(|line| {
            let fields: Vec<&str> = line.split_whitespace().collect();
            let local_port = fields.get(1)?.rsplit_once(':')?.1;
            let listens = *fields.get(3)? == LISTEN;
            (listens && u16::from_str_radix(local_port, 16).ok()? == port)
                .then(|| fields.get(7)?.parse().ok())
                .flatten()
        })
        .collect()
}

/// Refuses an engine at `base` unless the user listed it or this user's own
/// process is the one listening there.
pub fn check_endpoint(base: &str) -> Result<(), String> {
    let base = base.trim_end_matches('/');
    let listed = std::env::var("CONSILIUM_LOCAL_ENDPOINTS")
        .unwrap_or_default()
        .split(',')
        .any(|s| s.trim().trim_end_matches('/').trim_end_matches("/v1") == base);
    if listed {
        return Ok(());
    }
    let port = base
        .strip_prefix("http://127.0.0.1:")
        .or_else(|| base.strip_prefix("http://localhost:"))
        .and_then(|port| port.parse::<u16>().ok());
    match port.map(listener_is_mine) {
        Some(Some(true)) => Ok(()),
        Some(Some(false)) => Err(format!(
            "Not sent: the engine at {base} is run by another user of this computer. Start your own, or list it in CONSILIUM_LOCAL_ENDPOINTS if you trust it."
        )),
        _ => Err(format!(
            "Not sent: {base} is not an engine Consilium can check. List it in CONSILIUM_LOCAL_ENDPOINTS to use it."
        )),
    }
}

/// What Consilium remembers about the engine it started, so a restarted
/// app reuses a loaded model instead of loading it again.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ServerRecord {
    pub pid: u32,
    pub port: u16,
    pub model_path: PathBuf,
    /// The exact command it was started with.
    pub command: Vec<String>,
    /// Its start time in `/proc`, so a reused pid is never taken for it.
    pub started: u64,
    /// The systemd scope holding it and anything it spawned.
    pub unit: Option<String>,
}

/// A process's start time (clock ticks after boot), from `/proc/<pid>/stat`.
fn start_ticks(pid: u32) -> Option<u64> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // Field 22; the fields after the command name start at field 3.
    stat[stat.rfind(')')? + 1..]
        .split_whitespace()
        .nth(19)?
        .parse()
        .ok()
}

/// The only systemd units Consilium signals: the scopes it names itself.
fn engine_unit(unit: &str) -> bool {
    unit.strip_prefix("consilium-engine-")
        .and_then(|rest| rest.strip_suffix(".scope"))
        .is_some_and(|port| !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()))
}

fn systemctl_kill(unit: &str, signal: &str) {
    let _ = std::process::Command::new("systemctl")
        .args(["--user", "kill", "--signal", signal, unit])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
}

impl ServerRecord {
    pub fn base_url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    fn load() -> Option<Self> {
        let text = std::fs::read_to_string(state_dir().join("local-server.json")).ok()?;
        serde_json::from_str::<Self>(&text)
            .ok()
            .filter(|record| record.unit.as_deref().is_none_or(engine_unit))
    }

    fn save(&self) {
        let _ = std::fs::create_dir_all(state_dir());
        if let Ok(text) = serde_json::to_string_pretty(self) {
            let _ = std::fs::write(state_dir().join("local-server.json"), text);
        }
    }

    fn alive(&self) -> bool {
        start_ticks(self.pid) == Some(self.started)
    }

    /// SIGTERM, or SIGKILL when `kill`, to the whole scope when there is one.
    fn signal(&self, kill: bool) {
        match &self.unit {
            Some(unit) => systemctl_kill(unit, if kill { "SIGKILL" } else { "SIGTERM" }),
            #[cfg(unix)]
            None => unsafe {
                // SAFETY: plain signal to a pid we started and just checked.
                libc::kill(
                    self.pid as i32,
                    if kill { libc::SIGKILL } else { libc::SIGTERM },
                );
            },
            #[cfg(not(unix))]
            None => {}
        }
    }

    pub fn stop(&self) {
        if !self.alive() {
            return;
        }
        self.signal(false);
        let deadline = Instant::now() + Duration::from_secs(10);
        while self.alive() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(200));
        }
        if self.alive() {
            self.signal(true);
        }
        let _ = std::fs::remove_file(state_dir().join("local-server.json"));
    }
}

/// The record of a ready engine Consilium started earlier, if any.
pub async fn running_server() -> Option<ServerRecord> {
    let record = ServerRecord::load()?;
    if !record.alive() || listener_is_mine(record.port) == Some(false) {
        return None;
    }
    ready(&record.base_url()).await.then_some(record)
}

/// Ready means `/v1/models` answers: an engine still loading answers 503 or
/// not at all, so no separate health endpoint is needed.
async fn ready(base: &str) -> bool {
    match http()
        .get(format!("{base}/v1/models"))
        .timeout(Duration::from_secs(3))
        .send()
        .await
    {
        Ok(response) => response.status().is_success(),
        Err(_) => false,
    }
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .and_then(|listener| listener.local_addr())
        .map(|addr| addr.port())
        .unwrap_or(8094)
}

/// Makes sure `engine` is serving `model_path` and returns its record.
/// Stops an engine Consilium started for another model, or with another
/// command, first, since one large model fills the GPU. `progress` receives
/// human-readable updates.
pub async fn ensure_server(
    engine: &Engine,
    model_path: &Path,
    progress: &(dyn Fn(String) + Sync),
) -> Result<ServerRecord, String> {
    if let Some(record) = running_server().await {
        if record.command == engine.argv(model_path, record.port) {
            return Ok(record);
        }
        progress(format!(
            "Stopping the local engine for {}…\n",
            file_name(&record.model_path)
        ));
        let old = record.clone();
        tokio::task::spawn_blocking(move || old.stop()).await.ok();
    } else if let Some(stale) = ServerRecord::load() {
        tokio::task::spawn_blocking(move || stale.stop()).await.ok();
    }
    let port = free_port();
    let command = engine.argv(model_path, port);
    let program = PathBuf::from(&command[0]);
    let program = std::fs::canonicalize(&program).unwrap_or(program);
    let log_path = state_dir().join(format!("engine-{port}.log"));
    std::fs::create_dir_all(state_dir()).map_err(|e| e.to_string())?;
    let log = std::fs::File::create(&log_path)
        .map_err(|e| format!("Cannot create {}: {e}", log_path.display()))?;
    let log_err = log.try_clone().map_err(|e| e.to_string())?;

    // Builds without an rpath find their libraries next to the program.
    let lib_dir = program.parent().map(Path::to_path_buf).unwrap_or_default();
    let library_path = match std::env::var("LD_LIBRARY_PATH") {
        Ok(existing) if !existing.is_empty() => format!("{}:{existing}", lib_dir.display()),
        _ => lib_dir.display().to_string(),
    };
    // A memory-capped systemd scope: if the model does not fit, the kernel
    // stops the engine and nothing else on the desktop. Stopping the scope
    // also stops any helper processes the engine started.
    let memory_max = std::env::var("CONSILIUM_LOCAL_MEMORY_MAX")
        .ok()
        .and_then(|v| memory_size(v.trim()))
        .unwrap_or_else(default_memory_max);
    let unit = format!("consilium-engine-{port}.scope");
    let (mut process, unit) = match which("systemd-run") {
        Some(systemd_run) if std::env::var("CONSILIUM_LOCAL_NO_SCOPE").is_err() => {
            let mut c = std::process::Command::new(systemd_run);
            c.args(["--user", "--scope", "--quiet", "--collect"])
                .arg(format!("--unit={unit}"))
                .arg(format!("--property=MemoryMax={memory_max}"))
                .arg("--property=MemorySwapMax=0")
                .arg("--")
                .arg(&program);
            (c, Some(unit))
        }
        _ => (std::process::Command::new(&program), None),
    };
    // The engine needs the GPU settings in the environment, but none of the
    // cloud API keys Consilium may have loaded.
    for (key, _) in std::env::vars_os() {
        if super::sandbox::looks_secret(&key.to_string_lossy()) {
            process.env_remove(&key);
        }
    }
    process
        .args(&command[1..])
        .env("LD_LIBRARY_PATH", library_path)
        .stdin(std::process::Stdio::null())
        .stdout(log)
        .stderr(log_err);
    let child = process
        .spawn()
        .map_err(|e| format!("Could not start {}: {e}", program.display()))?;
    let record = ServerRecord {
        pid: child.id(),
        port,
        model_path: model_path.to_path_buf(),
        command,
        started: start_ticks(child.id()).unwrap_or(0),
        unit,
    };
    record.save();
    // The child is reaped by a waiting thread so it never lingers as a zombie;
    // it keeps running after this function returns.
    std::thread::spawn(move || {
        let mut child = child;
        let _ = child.wait();
    });

    progress(format!(
        "Starting {} for {} on port {port} (log: {}).\n",
        engine.name,
        file_name(model_path),
        log_path.display()
    ));
    let started = Instant::now();
    let mut last_note = Instant::now();
    loop {
        tokio::time::sleep(Duration::from_millis(800)).await;
        if ready(&record.base_url()).await {
            if listener_is_mine(port) == Some(false) {
                record.stop();
                return Err(format!(
                    "Another user's program took port {port} before {} could; nothing was sent. Try again.",
                    engine.name
                ));
            }
            progress(format!(
                "Model loaded in {} s.\n",
                started.elapsed().as_secs()
            ));
            return Ok(record);
        }
        if !record.alive() {
            let _ = std::fs::remove_file(state_dir().join("local-server.json"));
            return Err(format!(
                "{} stopped while loading {}. Last log lines:\n{}",
                engine.name,
                file_name(model_path),
                log_tail(&log_path, 12)
            ));
        }
        if started.elapsed() > LOAD_TIMEOUT {
            record.stop();
            return Err(format!(
                "{} did not finish loading in 30 minutes.",
                file_name(model_path)
            ));
        }
        if last_note.elapsed() > Duration::from_secs(10) {
            last_note = Instant::now();
            let line = log_tail(&log_path, 1);
            progress(format!(
                "Still loading ({} s)… {}\n",
                started.elapsed().as_secs(),
                line.trim()
            ));
        }
    }
}

/// A memory cap for the engine's scope: 80% of this computer's memory, so a
/// model that does not fit stops the engine instead of the desktop.
/// A systemd memory size, rebuilt from its parts so nothing else reaches
/// systemd-run: a number with an optional K, M, G or T, a percentage, or
/// "infinity".
fn memory_size(value: &str) -> Option<String> {
    if value == "infinity" {
        return Some("infinity".to_string());
    }
    let unit = ["K", "M", "G", "T", "%"]
        .into_iter()
        .find(|unit| value.ends_with(unit))
        .unwrap_or("");
    let number = &value[..value.len() - unit.len()];
    if number.is_empty() || !number.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some(format!("{}{unit}", number.parse::<u64>().ok()?))
}

fn default_memory_max() -> String {
    std::fs::read_to_string("/proc/meminfo")
        .ok()
        .and_then(|info| {
            let kib: u64 = info
                .lines()
                .find_map(|line| line.strip_prefix("MemTotal:"))?
                .split_whitespace()
                .next()?
                .parse()
                .ok()?;
            Some(format!("{}M", kib * 8 / 10 / 1024))
        })
        .unwrap_or_else(|| "infinity".to_string())
}

/// What the engine reports about the loaded model. Every field is optional:
/// an engine that reports nothing gets the model profile's defaults.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EngineInfo {
    /// Context length it is running with.
    pub context: Option<u64>,
    /// Reasoning levels the model accepts; empty when unknown.
    pub levels: Vec<String>,
    /// It can close a think block mid-stream on request.
    pub reasoning_end: bool,
}

impl EngineInfo {
    /// Consilium's engine contract: `GET /v1/engine`.
    fn from_contract(v: &Value) -> Self {
        Self {
            context: v.get("context_tokens").and_then(Value::as_u64),
            levels: strings(v.get("reasoning_levels")),
            reasoning_end: strings(v.get("controls"))
                .iter()
                .any(|c| c == "reasoning_end"),
        }
    }

    /// llama.cpp's `GET /props`.
    fn from_llama_props(v: &Value) -> Self {
        Self {
            context: v
                .pointer("/default_generation_settings/n_ctx")
                .or_else(|| v.get("n_ctx"))
                .and_then(Value::as_u64),
            levels: strings(v.pointer("/chat_template_caps/reasoning_effort_levels")),
            reasoning_end: true,
        }
    }
}

fn strings(v: Option<&Value>) -> Vec<String> {
    v.and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

async fn get_json(url: String) -> Option<Value> {
    let response = http().get(url).send().await.ok()?;
    if !response.status().is_success() {
        return None;
    }
    response.json().await.ok()
}

/// Asks the engine at `base` about the loaded model: `/v1/engine`, or
/// `/props` when llama.cpp's server is serving.
pub async fn engine_info(base: &str) -> EngineInfo {
    if let Some(v) = get_json(format!("{base}/v1/engine")).await {
        return EngineInfo::from_contract(&v);
    }
    match get_json(format!("{base}/props")).await {
        Some(v) => EngineInfo::from_llama_props(&v),
        None => EngineInfo::default(),
    }
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn log_tail(path: &Path, lines: usize) -> String {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let all: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    all[all.len().saturating_sub(lines)..].join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn engine_command_fills_in_the_model_port_and_context() {
        let engine = Engine::from_template(
            "'/opt/My Engine/bin/serve-model' serve --model {model} --port={port} --context {context}",
            None,
        )
        .unwrap();
        assert_eq!(engine.name, "serve-model");
        assert_eq!(engine.formats, ["gguf"]);
        let model = Path::new("/data/AI Models/Qwen4-35B-A3B-UD-Q4_K_M-00001-of-00002.gguf");
        assert_eq!(
            engine.argv(model, 9000),
            [
                "/opt/My Engine/bin/serve-model",
                "serve",
                "--model",
                "/data/AI Models/Qwen4-35B-A3B-UD-Q4_K_M-00001-of-00002.gguf",
                "--port=9000",
                "--context",
                "65536",
            ]
        );
        assert!(engine.loads(Path::new("/m/qwen3-0.6b.GGUF")));
        assert!(!engine.loads(Path::new("/m/model.safetensors")));
        let engine = Engine::from_template("eng {model}", Some(" .safetensors, GGUF ")).unwrap();
        assert_eq!(engine.formats, ["safetensors", "gguf"]);
        assert!(Engine::from_template("  ", None).is_none());
    }

    #[test]
    fn engine_info_reads_the_contract_and_llama_props() {
        let info = EngineInfo::from_contract(&serde_json::json!({
            "context_tokens": 65536,
            "reasoning_levels": ["low", "high", "xhigh"],
            "controls": ["reasoning_end"],
        }));
        assert_eq!(info.context, Some(65536));
        assert_eq!(info.levels, ["low", "high", "xhigh"]);
        assert!(info.reasoning_end);
        assert_eq!(
            EngineInfo::from_contract(&serde_json::json!({})),
            EngineInfo::default()
        );
        let info = EngineInfo::from_llama_props(&serde_json::json!({
            "default_generation_settings": {"n_ctx": 32768},
            "chat_template_caps": {"reasoning_effort_levels": ["low", "high"]},
        }));
        assert_eq!(info.context, Some(32768));
        assert_eq!(info.levels, ["low", "high"]);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn start_time_comes_from_proc() {
        let me = std::process::id();
        assert!(start_ticks(me).is_some_and(|t| t > 0));
        assert_eq!(start_ticks(me), start_ticks(me));
    }

    #[test]
    fn split_files_get_a_plain_label() {
        assert_eq!(
            file_label(Path::new("/m/Qwen4-35B-A3B-UD-Q4_K_M-00001-of-00002.gguf")),
            "Qwen4-35B-A3B-UD-Q4_K_M (2 files)"
        );
        assert_eq!(
            file_label(Path::new("/m/gemma-4-E4B-it-Q4_K_M.gguf")),
            "gemma-4-E4B-it-Q4_K_M"
        );
    }

    #[test]
    fn hidden_and_build_folders_are_skipped() {
        assert!(skipped_dir(".cache") && skipped_dir("node_modules") && skipped_dir("target"));
        assert!(!skipped_dir("Qwen4-35B-A3B"));
    }

    #[test]
    fn only_consilium_engine_scopes_are_signalled() {
        assert!(engine_unit("consilium-engine-8094.scope"));
        for unit in [
            "consilium-engine-.scope",
            "consilium-engine-80.service",
            "plasma-plasmashell.service",
            "consilium-engine-1;x.scope",
        ] {
            assert!(!engine_unit(unit), "{unit}");
        }
    }

    #[test]
    fn listening_sockets_are_matched_by_port_and_state() {
        let table = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode
   0: 0100007F:1F90 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 1 1 0 100 0 0 10 0
   1: 00000000:1F90 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1001        0 2 1 0 100 0 0 10 0
   2: 0100007F:1F90 0100007F:9C40 01 00000000:00000000 00:00000000 00000000  1002        0 3 1 0 100 0 0 10 0
   3: 0100007F:2BCB 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1003        0 4 1 0 100 0 0 10 0";
        assert_eq!(listening_uids(table, 8080), [1000, 1001]);
        assert_eq!(listening_uids(table, 11211), [1003]);
        assert!(listening_uids(table, 9000).is_empty());
    }

    #[test]
    fn only_memory_sizes_reach_systemd() {
        for good in ["24G", "800M", "80%", "1048576", "infinity"] {
            assert_eq!(memory_size(good).as_deref(), Some(good));
        }
        for bad in ["", "G", "24GB", "1G --property=x", "-1", "24 G", "+5G"] {
            assert_eq!(memory_size(bad), None, "{bad}");
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_listener_of_our_own_is_recognised() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        assert_eq!(listener_is_mine(port), Some(true));
        drop(listener);
    }
}
