//! Finding local models and running the engine that serves them.
//!
//! A model server that is already running (Ollama, LM Studio, llama-server,
//! vLLM and others) is found on the usual local ports or in
//! `CONSILIUM_LOCAL_ENDPOINTS`. For a model file on disk, Consilium starts an
//! engine itself, one model at a time, and reuses it across app restarts:
//! `llama-server` for GGUF files, Basalt for its own packs, or the command in
//! `CONSILIUM_LOCAL_ENGINE`. Every engine is spoken to over a small HTTP
//! contract: `/v1/models` and streaming `/v1/chat/completions`, plus the
//! optional `/v1/engine`.

mod basalt;
mod catalog;
pub use catalog::{ContextChoice, LocalDetails};
mod gguf;
#[cfg(test)]
#[path = "../../tests/fixtures/gguf.rs"]
mod gguf_test;
mod process;

use std::collections::HashSet;
use std::fs::{self, File, TryLockError};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use super::profile::profile_for;
use super::tools::{canonical, home, which};
use super::LocalActivity;

/// Ports checked for a server started by hand, with the programs that use
/// them unless told otherwise.
const COMMON_PORTS: [(u16, &str); 10] = [
    (11434, "Ollama"),
    (1234, "LM Studio"),
    (8080, "llama-server"),
    (1337, "Jan"),
    (8000, "vLLM"),
    (5001, "KoboldCpp"),
    (5000, "text-generation-webui"),
    (4891, "GPT4All"),
    (8081, ""),
    (8888, ""),
];
const PROBE_TIMEOUT: Duration = Duration::from_millis(700);
const LOAD_TIMEOUT: Duration = Duration::from_secs(30 * 60);
/// Smaller files are tokenizer or vocabulary stubs, not models. Low enough
/// for small test models such as SmolLM2-135M.
const MIN_MODEL_BYTES: u64 = 64 * 1024 * 1024;
/// File types an engine loads unless `CONSILIUM_LOCAL_FORMATS` says otherwise.
const ENGINE_FORMATS: &str = "gguf";
/// How `llama-server` is started: as many layers and experts on the GPU as
/// fit (`--fit on`) and a q8_0 KV cache (q4 KV degrades tool calls).
const LLAMA_SERVER_ARGS: &str = "-m {model} --host 127.0.0.1 --port {port} -c {context} --jinja --fit on -fa on -ctk q8_0 -ctv q8_0 -np 1 --no-webui";
pub(super) const LLAMA: &str = "llama-server";
pub const DOCUMENT_PREFIX: &str = "file:long:";
const DOCUMENT_CONTEXT: u32 = 1_048_576;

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

/// A finite no-swap scope isolates the worker from the desktop. The
/// engine sees its allowance and prices the actual program and context.
fn scope_memory(available: Option<u64>, requested: Option<&str>) -> String {
    requested
        .and_then(|s| memory_size(s.trim()))
        .or_else(|| available.map(|n| format!("{n}M")))
        .unwrap_or_else(|| "infinity".into())
}

fn available_mib() -> Option<u64> {
    fs::read_to_string("/proc/meminfo")
        .ok()?
        .lines()
        .find_map(|line| line.strip_prefix("MemAvailable:"))?
        .split_whitespace()
        .next()?
        .parse::<u64>()
        .ok()
        .map(|n| n / 1024)
}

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
    /// Default engine for provider availability and additional file types.
    pub fn configured() -> Option<Self> {
        Self::select(None, false)
    }

    pub(super) fn basalt_installed() -> bool {
        executable(&basalt::binary())
    }

    /// Use the same per-file choice for the picker, Automatic and send.
    pub fn for_file(path: &Path) -> Option<Self> {
        Self::select(Some(path), false)
    }

    pub(super) fn select(path: Option<&Path>, document: bool) -> Option<Self> {
        if let Ok(template) = std::env::var("CONSILIUM_LOCAL_ENGINE") {
            if !template.trim().is_empty() {
                return Self::from_template(
                    &template,
                    std::env::var("CONSILIUM_LOCAL_FORMATS").ok().as_deref(),
                );
            }
        }
        if let Some(pack) = path.filter(|p| p.extension().is_some_and(|e| e == "basalt")) {
            return basalt::engine(pack).ok();
        }
        // Draconitic runs only when it is named; its format checks are exact.
        if let Some(engine) = path.and_then(|p| Self::draconitic(p, document)) {
            return Some(engine);
        }
        if document || path.is_some_and(|p| gguf::package(p).is_none_or(|g| g.blocked.is_some())) {
            return None;
        }
        Self::llama_server()
    }

    fn draconitic(path: &Path, document: bool) -> Option<Self> {
        let binary = draconitic_path().filter(|p| executable(p))?;
        let gguf = gguf::package(path).filter(|p| p.blocked.is_none() && p.native.is_none())?;
        let hybrid = gguf.arch == "qwen4exp";
        if document && !hybrid {
            return None;
        }
        let mut command: Vec<String> = [
            binary.to_str()?,
            "http",
            "{model}",
            "--port",
            "{port}",
            "--hot-prefixes",
        ]
        .map(String::from)
        .into();
        // A document request aims at the architectural maximum. Let the
        // worker advertise the live grant even if it is smaller.
        if document {
            command.extend(["--program", "native", "--document-input"].map(String::from));
        }
        if hybrid && std::env::var("CONSILIUM_AMD_EXPERTS").as_deref() == Ok("1") {
            command.push("--amd-experts".into());
        }
        if !matches!(gguf.arch.as_str(), "qwen3" | "qwen4exp") {
            // The runtime chooses the projection subset after measuring its
            // device, scratch and desktop allowance.
            command.extend(["--device", "cuda", "--program", "offload"].map(String::from));
        } else if !document {
            command.extend(["--plan-positions", "{context}"].map(String::from));
        }
        Some(Self {
            name: "Draconitic".into(),
            command,
            formats: vec!["gguf".into()],
        })
    }

    fn llama_server() -> Option<Self> {
        let mut command = vec![llama_server_path()?.display().to_string()];
        command.extend(LLAMA_SERVER_ARGS.split_whitespace().map(str::to_string));
        if let Ok(extra) = std::env::var("CONSILIUM_LLAMA_ARGS") {
            command.extend(shlex::split(&extra).unwrap_or_default());
        }
        Some(Self {
            name: LLAMA.into(),
            command,
            formats: vec!["gguf".into()],
        })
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

    pub fn loads(&self, path: &Path) -> bool {
        if matches!(self.name.as_str(), "Draconitic" | LLAMA) {
            return gguf::package(path).is_some_and(|p| p.blocked.is_none());
        }
        path.extension()
            .map(|e| e.to_string_lossy().to_ascii_lowercase())
            .is_some_and(|e| self.formats.contains(&e))
    }

    /// Consilium wrote this command itself, so it can choose the window.
    pub(super) fn managed(&self) -> bool {
        matches!(self.name.as_str(), "Draconitic" | "Basalt" | LLAMA)
    }

    /// The command that serves `model_path` on `port`.
    pub fn argv(&self, model_path: &Path, port: u16) -> Vec<String> {
        let context = std::env::var("CONSILIUM_LOCAL_CONTEXT")
            .ok()
            .and_then(|v| v.parse::<u32>().ok())
            .unwrap_or_else(|| {
                if self.managed() {
                    profile_for(&file_profile_key(model_path)).context
                } else {
                    profile_for(&model_path.to_string_lossy()).context
                }
            });
        let model = model_path.display().to_string();
        self.command
            .iter()
            .map(|arg| {
                if arg == &file_name(model_path) {
                    return arg.clone();
                }
                arg.replace("{port}", &port.to_string())
                    .replace("{context}", &context.to_string())
                    .replace("{model}", &model)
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
    /// Stable file, document profile, or loopback server id.
    pub id: String,
    pub name: String,
    pub description: String,
    pub source: Source,
    /// Loaded or launchable with the selected engine.
    pub available: bool,
    /// Negotiated capabilities of a single-model loopback endpoint.
    pub(super) info: Option<EngineInfo>,
}

impl LocalModel {
    /// Both the picker preview and an Automatic send use the same order.
    pub fn automatic(models: &[Self]) -> Option<&Self> {
        // Only use a managed file for an automatic agent session. In
        // particular, a process on a well-known port is never a default.
        models
            .iter()
            .filter(|m| {
                m.available
                    && !m.id.starts_with(DOCUMENT_PREFIX)
                    && matches!(m.source, Source::File { .. })
            })
            .min_by_key(|m| m.info.is_none())
    }

    pub fn catalog_context(&self, default: u32) -> Option<u64> {
        let requested = self.requested_context(default);
        self.available.then(|| {
            self.info.as_ref().map_or(u64::from(requested), |info| {
                info.window(requested, matches!(self.source, Source::File { .. }))
            })
        })
    }

    /// The name used to pick a model profile.
    pub fn profile_key(&self) -> String {
        if let Some(family) = self
            .info
            .as_ref()
            .and_then(|info| info.chat_family.as_deref())
        {
            return family.to_owned();
        }
        match &self.source {
            Source::Endpoint { model, .. } => model.clone(),
            Source::File { path, .. } => file_profile_key(path),
        }
    }
}

/// A saved selection may no longer be in the catalog. Never open an
/// unverified path while previewing instructions before discovery.
pub(super) fn file_profile_hint(path: &Path) -> String {
    file_name(path)
}

fn file_profile_key(path: &Path) -> String {
    if let Some(pack) = basalt::package(path) {
        pack.profile.to_owned()
    } else if let Some(info) = gguf::package(path) {
        info.profile(&file_name(path)).to_owned()
    } else {
        file_name(path)
    }
}

pub(super) fn local_http() -> reqwest::ClientBuilder {
    reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
}

fn http() -> reqwest::Client {
    local_http()
        .connect_timeout(PROBE_TIMEOUT)
        .timeout(Duration::from_secs(5))
        .build()
        .expect("http client")
}

fn loopback(base: &str) -> bool {
    use url::{Host, Url};
    let Ok(url) = Url::parse(base) else {
        return false;
    };
    matches!(url.scheme(), "http" | "https")
        && url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && url.fragment().is_none()
        && match url.host() {
            Some(Host::Ipv4(ip)) => ip.is_loopback(),
            Some(Host::Ipv6(ip)) => ip.is_loopback(),
            Some(Host::Domain("localhost")) => true,
            _ => false,
        }
}

/// The program behind a local server: what it calls itself in the model list,
/// otherwise the one that normally uses this port.
fn program(base: &str, owned_by: Option<&str>) -> Option<&'static str> {
    match owned_by {
        Some("library") => return Some("Ollama"),
        Some("llamacpp") => return Some(LLAMA),
        Some("basalt") => return Some("Basalt"),
        Some("vllm") => return Some("vLLM"),
        Some("koboldcpp") => return Some("KoboldCpp"),
        _ => {}
    }
    let port: u16 = base.rsplit_once(':')?.1.parse().ok()?;
    COMMON_PORTS
        .iter()
        .find(|(p, name)| *p == port && !name.is_empty())
        .map(|(_, name)| *name)
}

/// Running engines first, then local files. Discovery works before engine setup.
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
        .filter(|s| loopback(s))
        .collect();
    for (port, _) in COMMON_PORTS {
        if Some(port) != managed_port {
            bases.push(format!("http://127.0.0.1:{port}"));
        }
    }
    let mut seen = HashSet::new();
    bases.retain(|base| seen.insert(base.clone()));
    let probes = bases.into_iter().map(|base| {
        let client = client.clone();
        async move {
            let response = client
                .get(format!("{base}/v1/models"))
                .timeout(PROBE_TIMEOUT)
                .send()
                .await
                .ok()?;
            if !response.status().is_success() {
                return None;
            }
            let body: Value = response.json().await.ok()?;
            let rows = body.get("data")?.as_array()?;
            let program = program(&base, rows.first().and_then(|m| m["owned_by"].as_str()));
            let mut ids: Vec<String> = rows
                .iter()
                .filter_map(|m| m.get("id").and_then(Value::as_str).map(str::to_string))
                .filter(|id| chats(id))
                .collect();
            // Models this computer runs come before the ones it forwards.
            ids.sort_by_key(|id| forwarded(id));
            let info = if ids.len() == 1 {
                tokio::time::timeout(PROBE_TIMEOUT, get_json(format!("{base}/v1/engine")))
                    .await
                    .ok()
                    .flatten()
                    .map(|v| EngineInfo::from_contract(&v))
            } else {
                None
            };
            Some((base, program, ids, info))
        }
    });
    for (base, program, ids, info) in futures::future::join_all(probes)
        .await
        .into_iter()
        .flatten()
    {
        let host = base
            .trim_start_matches("http://")
            .trim_start_matches("https://")
            .to_string();
        for model in ids {
            if model.is_empty() || !seen.insert(format!("{base}#{model}")) {
                continue;
            }
            let profile = profile_for(
                info.as_ref()
                    .and_then(|i| i.chat_family.as_deref())
                    .unwrap_or(&model),
            );
            models.push(LocalModel {
                available: true,
                info: info.clone(),
                id: format!("{base}#{model}"),
                name: model.clone(),
                description: match program {
                    Some(name) if forwarded(&model) => {
                        format!("{name} at {host} · answers come from its cloud")
                    }
                    Some(name) => format!("{name} at {host} · {} profile", profile.label),
                    None => format!("Server at {host} · {} profile", profile.label),
                },
                source: Source::Endpoint {
                    base_url: base.clone(),
                    model,
                },
            });
        }
    }
    models.extend(discover_files().await);
    models
}

/// Servers list every model they hold, also the ones that only make vectors.
fn chats(id: &str) -> bool {
    let id = id.to_ascii_lowercase();
    !["embed", "rerank", "bge-", "all-minilm", "whisper"]
        .iter()
        .any(|s| id.contains(s))
}

/// Ollama lists cloud models beside local ones, named `…-cloud` or `…:cloud`.
fn forwarded(id: &str) -> bool {
    id.ends_with("-cloud") || id.ends_with(":cloud")
}

pub(super) fn unavailable_reason(path: &Path) -> String {
    if path.extension().is_some_and(|e| e == "basalt") {
        basalt::engine(path)
            .err()
            .unwrap_or_else(|| "Check the Basalt installation.".into())
    } else if let Some(reason) = gguf::package(path).and_then(|p| p.blocked) {
        reason
    } else if llama_server_path().is_none() {
        "Needs llama-server on PATH to run this file.".into()
    } else {
        "Check the local engine command and that the file is complete.".into()
    }
}

pub(super) async fn discover_files() -> Vec<LocalModel> {
    let mut models = Vec::new();
    let engine = Engine::configured();
    let mut formats = engine
        .as_ref()
        .map(|e| e.formats.clone())
        .unwrap_or_default();
    if std::env::var("CONSILIUM_LOCAL_ENGINE").map_or(true, |s| s.trim().is_empty()) {
        formats.push("basalt".into());
    }
    let files = tokio::task::spawn_blocking(move || {
        scan_model_files(model_dirs(), &formats)
            .into_iter()
            .map(|(path, bytes, label)| (Engine::for_file(&path), path, bytes, label))
            // Ollama serves its own store. Its blobs are only worth listing
            // when another engine can open them.
            .filter(|(engine, path, _, _)| engine.is_some() || path.extension().is_some())
            .collect::<Vec<_>>()
    })
    .await
    .unwrap_or_default();
    let mut documents = Vec::new();
    for (engine, path, bytes, stem) in files {
        let active = engine.as_ref().filter(|e| e.loads(&path));
        let support = match active {
            Some(e) => format!("{} · loads on send", e.name),
            None => unavailable_reason(&path),
        };
        let gb = bytes as f64 / 1e9;
        if active.is_some_and(|e| match e.name.as_str() {
            "Draconitic" => gguf::package(&path).is_some_and(|p| p.arch == "qwen4exp"),
            "Basalt" => basalt::package(&path)
                .is_some_and(|p| p.arch == "qwen4exp" && p.context >= DOCUMENT_CONTEXT),
            _ => false,
        }) {
            documents.push(LocalModel {
                id: format!("{DOCUMENT_PREFIX}{}", path.display()),
                available: true,
                name: format!("1M · {stem} · {}", active.unwrap().name),
                description: support.clone(),
                source: Source::File {
                    path: path.clone(),
                    bytes,
                },
                info: None,
            });
        }
        let size = if gb < 0.1 {
            format!("{:.0} MB", gb * 1000.0)
        } else {
            format!("{gb:.1} GB")
        };
        models.push(LocalModel {
            id: format!("file:{}", path.display()),
            info: None,
            available: active.is_some(),
            name: if let Some(engine) = active {
                format!("{stem} · {size} · {}", engine.name)
            } else {
                format!("{stem} · {size}")
            },
            description: support,
            source: Source::File { path, bytes },
        });
    }
    models.extend(documents);
    // Keep launchable and document profiles reachable before archive entries.
    models.sort_by_key(|model| !model.available);
    models
}

/// Folders searched for model files: `CONSILIUM_MODEL_DIRS` (separated like
/// PATH), or the usual places: `~/models`, `~/Models`, and the stores of
/// llama.cpp, Hugging Face, LM Studio, Jan and Ollama.
pub fn model_dirs() -> Vec<PathBuf> {
    if let Ok(dirs) = std::env::var("CONSILIUM_MODEL_DIRS") {
        return std::env::split_paths(&dirs)
            .filter(|d| d.is_dir())
            .collect();
    }
    let from = |key: &str| {
        std::env::var_os(key)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
    };
    let mut dirs: Vec<PathBuf> = [
        "models",
        "Models",
        ".cache/llama.cpp",
        "Library/Caches/llama.cpp",
        "AppData/Local/llama.cpp",
        ".lmstudio/models",
        ".cache/lm-studio/models",
        ".local/share/Jan/data/llamacpp/models",
        "AppData/Roaming/Jan/data/llamacpp/models",
        "Library/Application Support/Jan/data/llamacpp/models",
    ]
    .iter()
    .map(|dir| home().join(dir))
    .collect();
    dirs.push(from("OLLAMA_MODELS").unwrap_or_else(|| home().join(".ollama/models")));
    dirs.push(from("HF_HUB_CACHE").unwrap_or_else(|| {
        from("HF_HOME")
            .unwrap_or_else(|| home().join(".cache/huggingface"))
            .join("hub")
    }));
    dirs.extend(from("LLAMA_CACHE"));
    dirs.into_iter().filter(|d| d.is_dir()).collect()
}

/// Folders no search goes into: hidden ones and build output.
fn skipped_dir(name: &str) -> bool {
    name.starts_with('.') || matches!(name, "node_modules" | "target")
}

/// The Draconitic executable, when `CONSILIUM_DRACONITIC` names one.
fn draconitic_path() -> Option<PathBuf> {
    std::env::var_os("CONSILIUM_DRACONITIC")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
}

fn executable(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        path.metadata()
            .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    path.is_file()
}

fn regular_size(path: &Path) -> Option<u64> {
    let meta = path.metadata().ok()?;
    (meta.is_file() && meta.len() > 0).then_some(meta.len())
}

// Follow only complete model layers referenced by a local Ollama manifest.
// A tag is a display hint. Admission still checks the actual GGUF header.
fn ollama_entry(manifest: &Path) -> Option<(PathBuf, u64, String)> {
    fn metadata(path: &Path) -> Option<Value> {
        let m = path.symlink_metadata().ok()?;
        if !m.is_file() || m.len() > 65536 {
            return None;
        }
        serde_json::from_reader(File::open(path).ok()?.take(65536)).ok()
    }
    let root = manifest
        .ancestors()
        .skip(1)
        .take(8)
        .find(|p| p.ends_with("manifests"))?;
    let blobs = root.parent()?.join("blobs");
    if !blobs.symlink_metadata().ok()?.is_dir() {
        return None;
    }
    let blob = |entry: &Value| {
        let digest = entry["digest"].as_str()?.strip_prefix("sha256:")?;
        (digest.len() == 64 && digest.bytes().all(|c| c.is_ascii_hexdigit()))
            .then(|| blobs.join(format!("sha256-{digest}")))
    };
    let data = metadata(manifest)?;
    let layer = data["layers"]
        .as_array()?
        .iter()
        .find(|l| l["mediaType"] == "application/vnd.ollama.image.model")?;
    let path = blob(layer)?;
    let package = gguf::package(&path)?;
    let bytes = package.bytes;
    if bytes < MIN_MODEL_BYTES || bytes != layer["size"].as_u64()? {
        return None;
    }
    let config = blob(&data["config"]).and_then(|p| metadata(&p));
    let quant = config
        .as_ref()
        .and_then(|c| c["file_type"].as_str())
        .filter(|s| s.len() <= 32 && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))
        .unwrap_or("");
    let family = file_name(manifest.parent()?);
    let tag = file_name(manifest);
    let name = match package.name.as_str() {
        "Qwen3 8B" => "Qwen3-8B".to_owned(),
        "" if family.starts_with("qwen") => {
            format!("Qwen{}-{}", &family[4..], tag.to_ascii_uppercase())
        }
        "" => format!("{family} {tag}"),
        s => s.to_owned(),
    };
    Some((path, bytes, format!("{name} {quant} (Ollama GGUF)")))
}

// Prefer the matching numbered shard. A separately distributed BF16 table
// must have a matching family stem and be unique within the same directory.
fn table_for(path: &Path, stem: &str) -> Option<PathBuf> {
    let numbered = path.with_file_name(format!("{stem}-00002-of-00002.gguf"));
    if numbered.symlink_metadata().is_ok() {
        return Some(numbered);
    }
    let mut table = None;
    for entry in fs::read_dir(path.parent()?).ok()? {
        let entry = entry.ok()?;
        let name = entry.file_name();
        let Some(prefix) = name
            .to_str()
            .and_then(|s| s.strip_suffix("-engram-BF16.gguf_file"))
        else {
            continue;
        };
        if stem
            .strip_prefix(prefix)
            .is_some_and(|s| s.is_empty() || s.starts_with('-'))
            && entry.file_type().ok()?.is_file()
        {
            if table.is_some() {
                return None;
            }
            table = Some(entry.path());
        }
    }
    table
}

/// The split suffix is always five digits on each side of "-of-".
fn split_name(stem: &str) -> Option<(&str, u32, u32)> {
    let (head, total) = stem.rsplit_once("-of-")?;
    let (name, part) = head.rsplit_once('-')?;
    let digits = |s: &str| s.len() == 5 && s.bytes().all(|b| b.is_ascii_digit());
    if !digits(part) || !digits(total) {
        return None;
    }
    Some((name, part.parse().ok()?, total.parse().ok()?))
}

/// Split models are launched via the first shard, only after all parts arrive.
fn model_bytes(path: &Path, formats: &[String]) -> Option<u64> {
    let stem = path.file_stem()?.to_str()?;
    let extension = path.extension()?.to_str()?;
    let gguf = extension.eq_ignore_ascii_case("gguf");
    if !gguf && !formats.iter().any(|f| extension.eq_ignore_ascii_case(f)) {
        return None;
    }
    let lower = stem.to_ascii_lowercase();
    if lower.starts_with('.')
        || lower.starts_with("lora")
        || lower.starts_with("mtp-")
        || lower.starts_with("dflash-")
        || [
            "mmproj",
            "projector",
            "adapter",
            "-lora",
            "draft",
            "rerank",
            "vocab",
            "tokenizer",
            ".part",
            ".tmp",
            ".incomplete",
        ]
        .iter()
        .any(|s| lower.contains(s))
    {
        return None;
    }
    let bytes = if gguf {
        gguf::package(path)?.bytes
    } else if let Some((name, part, count)) = split_name(stem) {
        if part != 1 || !(1..=64).contains(&count) {
            return None;
        }
        let mut sum = 0u64;
        for i in 1..=count {
            let shard = path.with_file_name(format!("{name}-{i:05}-of-{count:05}.{extension}"));
            sum = sum.checked_add(regular_size(&shard)?)?;
        }
        sum
    } else {
        regular_size(path)?
    };
    (bytes >= MIN_MODEL_BYTES).then_some(bytes)
}

fn scan_model_files(dirs: Vec<PathBuf>, formats: &[String]) -> Vec<(PathBuf, u64, String)> {
    let mut found = Vec::new();
    let mut visited = HashSet::new();
    let mut stack: Vec<_> = dirs
        .into_iter()
        .filter_map(|d| canonical(&d).ok())
        .map(|d| (d, 0))
        .collect();
    while let Some((dir, depth)) = stack.pop() {
        if !visited.insert(dir.clone()) {
            continue;
        }
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() && depth < 16 && !skipped_dir(&entry.file_name().to_string_lossy()) {
                stack.push((path, depth + 1));
            } else if path.to_str().is_some()
                // Hugging Face's cache keeps each file as a link to a blob.
                && (kind.is_file()
                    || kind.is_symlink() && path.metadata().is_ok_and(|m| m.is_file()))
            {
                if let Some(entry) = ollama_entry(&path) {
                    found.push(entry);
                } else if let Some(bytes) = model_bytes(&path, formats) {
                    let label = file_label(&path);
                    found.push((path, bytes, label));
                }
            }
        }
    }
    // Models with a tuned profile first, then by size: bigger is usually the
    // main model, not a draft or a test file.
    let rank = |path: &Path| match profile_for(&file_name(path)).family {
        super::profile::Family::Generic => 1,
        _ => 0,
    };
    found.sort_by_cached_key(|(path, bytes, _)| {
        (rank(path), std::cmp::Reverse(*bytes), path.clone())
    });
    // Multiple tags can reference one blob. Two different files may have
    // the same name and byte count, so retain their distinct selectable IDs.
    let mut seen = HashSet::new();
    found.retain(|(path, _, _)| seen.insert(canonical(path).unwrap_or_else(|_| path.clone())));
    found
}

// Some releases reuse the exact shard names and even round to the same size.
// A directory such as v1.4-Q4_K_M-Q8-engram supplies the missing version.
fn release_version(path: &Path) -> Option<&str> {
    let version = path.parent()?.file_name()?.to_str()?.split('-').next()?;
    let (major, minor) = version.strip_prefix('v')?.split_once('.')?;
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    (digits(major) && digits(minor)).then_some(version)
}

fn file_label(path: &Path) -> String {
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    if let Some((name, _, total)) = split_name(stem) {
        if let Some(version) = release_version(path).filter(|v| !name.split('-').any(|s| s == *v)) {
            return format!("{version} {name} ({total} files)");
        }
        return format!("{name} ({total} files)");
    }
    stem.to_string()
}

/// llama.cpp's server: `CONSILIUM_LLAMA_SERVER`, `llama-server` on PATH, or
/// where Homebrew puts it, which a desktop launcher's PATH leaves out.
pub fn llama_server_path() -> Option<PathBuf> {
    std::env::var_os("CONSILIUM_LLAMA_SERVER")
        .map(PathBuf::from)
        .filter(|p| p.is_file())
        .or_else(|| which(LLAMA))
        .or_else(|| {
            [
                "/opt/homebrew/bin/llama-server",
                "/usr/local/bin/llama-server",
                "/home/linuxbrew/.linuxbrew/bin/llama-server",
            ]
            .iter()
            .map(PathBuf::from)
            .chain([home().join(".local/bin/llama-server")])
            .find(|p| executable(p))
        })
}

pub(super) fn state_dir() -> PathBuf {
    home().join(".cache/consilium")
}

fn lock_file(name: &str) -> Result<File, String> {
    let dir = state_dir();
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    File::options()
        .create(true)
        // Windows cannot lock a file that is only open for appending.
        .read(true)
        .append(true)
        .open(dir.join(name))
        .map_err(|e| format!("Cannot open {name}: {e}"))
}

fn acquired(result: Result<(), TryLockError>) -> Result<bool, String> {
    match result {
        Ok(()) => Ok(true),
        Err(TryLockError::WouldBlock) => Ok(false),
        Err(TryLockError::Error(e)) => Err(e.to_string()),
    }
}

#[derive(Clone)]
enum Client {
    Idle,
    Waiting,
    Used(ServerRecord),
}

static CLIENT: Mutex<Client> = Mutex::new(Client::Idle);

pub(super) fn shutdown(keep: bool) {
    let client = CLIENT.lock().unwrap().clone();
    if matches!(client, Client::Idle) {
        return;
    }
    let Ok(requests) = lock_file("local-requests.lock") else {
        return;
    };
    let Ok(model) = lock_file("local-server.lock") else {
        return;
    };
    // A simultaneous exit must not finish cleanup while we are still
    // publishing the request. Never upgrade a shared lock in place.
    if requests.try_lock_shared().is_err() || model.try_lock_shared().is_err() {
        return;
    }
    let Ok(Some(record)) = ServerRecord::load() else {
        return;
    };
    // Record this client's intent before testing for the last active request.
    // A cancelled waiter can finish this release, but cannot initiate one.
    let owner = matches!(client, Client::Used(previous) if previous == record);
    let pending = record.pending_stop();
    if owner {
        if keep {
            let _ = fs::remove_file(pending);
            return;
        }
        let _ = File::create_new(&pending);
    }
    drop(requests);
    if !keep && (owner || pending.exists()) {
        record.stop();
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
    /// When it started, so a reused pid is never taken for it.
    pub started: u64,
    /// The systemd scope holding it and anything it spawned.
    pub unit: Option<String>,
}

// Block I/O is actual work, not a byte offset into the weight file.
fn disk_reads(stats: &str) -> Option<u64> {
    stats
        .split_whitespace()
        .filter_map(|field| field.strip_prefix("rbytes="))
        .try_fold(0u64, |sum, value| sum.checked_add(value.parse().ok()?))
}

fn systemctl_kill(unit: &str, signal: &str) -> bool {
    std::process::Command::new("systemctl")
        .args(["--user", "kill", "--signal", signal, unit])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

impl ServerRecord {
    fn pending_stop(&self) -> PathBuf {
        state_dir().join(format!("local-{}-{}.stop", self.pid, self.started))
    }

    pub fn base_url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    fn load() -> Result<Option<Self>, String> {
        match fs::read_to_string(state_dir().join("local-server.json")) {
            Ok(text) => serde_json::from_str(&text)
                .map(Some)
                .map_err(|e| format!("Invalid local-server.json: {e}")),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.to_string()),
        }
    }

    fn save(&self, dir: &Path) -> Result<(), String> {
        // Catalog readers don't take the startup lock.
        let pending = dir.join("local-server.json.tmp");
        let text = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        fs::write(&pending, text)
            .and_then(|()| fs::rename(&pending, dir.join("local-server.json")))
            .map_err(|e| format!("Cannot save local-server.json: {e}"))
    }

    fn alive(&self) -> bool {
        process::started(self.pid) == Some(self.started)
    }

    /// Draconitic verifies large shards before starting HTTP. While it does,
    /// include its children and exclude disk reads from other applications.
    fn startup_reads(&self) -> Option<u64> {
        let unit = self.unit.as_deref()?;
        let group = fs::read_to_string(format!("/proc/{}/cgroup", self.pid)).ok()?;
        let path = Path::new(group.lines().find_map(|line| line.strip_prefix("0::/"))?);
        if path.file_name()?.to_str()? != unit || !self.alive() {
            return None;
        }
        let stats =
            fs::read_to_string(Path::new("/sys/fs/cgroup").join(path).join("io.stat")).ok()?;
        disk_reads(&stats)
    }

    /// SIGTERM, or SIGKILL when `kill`, to the whole scope when there is one.
    fn signal(&self, kill: bool) {
        if let Some(unit) = &self.unit {
            if systemctl_kill(unit, if kill { "SIGKILL" } else { "SIGTERM" }) {
                return;
            }
        }
        #[cfg(target_os = "linux")]
        {
            // systemd-run can still be registering its scope. Bind the PID
            // first, then recheck the start time before signalling this task.
            use rustix::process::{pidfd_open, pidfd_send_signal, Pid, PidfdFlags, Signal};
            let Some(pid) = i32::try_from(self.pid).ok().and_then(Pid::from_raw) else {
                return;
            };
            if let Ok(fd) = pidfd_open(pid, PidfdFlags::empty()) {
                if self.alive() {
                    let _ = pidfd_send_signal(fd, if kill { Signal::KILL } else { Signal::TERM });
                }
            }
        }
        #[cfg(all(unix, not(target_os = "linux")))]
        unsafe {
            // SAFETY: plain signal to a pid we started and just checked.
            libc::kill(
                self.pid as i32,
                if kill { libc::SIGKILL } else { libc::SIGTERM },
            );
        }
        // A console program without a window has nothing gentler to answer.
        #[cfg(windows)]
        {
            let _ = kill;
            process::end(self.pid);
        }
    }

    pub fn stop(&self) {
        let Ok(requests) = lock_file("local-requests.lock") else {
            return;
        };
        if requests.try_lock().is_ok() && Self::load().ok().flatten().as_ref() == Some(self) {
            let _ = self.stop_locked();
        }
    }

    async fn stop_for_change(&self) -> Result<(), String> {
        let record = self.clone();
        tokio::task::spawn_blocking(move || record.stop_locked())
            .await
            .map_err(|e| e.to_string())?
    }

    // Called with exclusive access to the model or all managed requests.
    fn stop_locked(&self) -> Result<(), String> {
        for (kill, seconds) in [(false, 10), (true, 2)] {
            if !self.alive() {
                break;
            }
            self.signal(kill);
            let deadline = Instant::now() + Duration::from_secs(seconds);
            while self.alive() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(100));
            }
        }
        if self.alive() {
            return Err("The previous local engine is still running.".into());
        }
        self.forget_locked()
    }

    fn forget_locked(&self) -> Result<(), String> {
        if Self::load()?.as_ref() == Some(self) {
            let _ = fs::remove_file(self.pending_stop());
            fs::remove_file(state_dir().join("local-server.json")).map_err(|e| e.to_string())?;
        }
        Ok(())
    }
}

/// The record of a ready engine Consilium started earlier, if any.
pub async fn running_server() -> Option<ServerRecord> {
    let record = ServerRecord::load().ok()??;
    if !record.alive() {
        return None;
    }
    ready(&record).await.then_some(record)
}

/// Basalt serves the catalog while weights are still loading. Check the
/// actual alias and load state before any conversation or tool schema is sent.
async fn ready(record: &ServerRecord) -> bool {
    let base = record.base_url();
    match http()
        .get(format!("{base}/v1/models"))
        .timeout(Duration::from_secs(3))
        .send()
        .await
    {
        Ok(response) if response.status().is_success() => {
            if record.command.get(1).is_some_and(|a| a == "serve")
                && record.model_path.extension().is_some_and(|e| e == "basalt")
            {
                let Ok(data) = response.json::<Value>().await else {
                    return false;
                };
                let row = &data["data"][0];
                return data["data"].as_array().is_some_and(|m| m.len() == 1)
                    && row["id"] == file_name(&record.model_path)
                    && row["owned_by"] == "basalt"
                    && row["status"]["value"] == "loaded";
            }
            if record
                .command
                .first()
                .is_some_and(|program| Some(PathBuf::from(program)) == draconitic_path())
                && record.command.get(1).is_some_and(|v| v == "http")
            {
                let expected = file_name(&record.model_path);
                return response.json::<Value>().await.is_ok_and(|v| {
                    v["data"]
                        .as_array()
                        .is_some_and(|entries| entries.len() == 1 && entries[0]["id"] == expected)
                });
            }
            true
        }
        Ok(_) => false,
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
    acquire_server(
        engine,
        model_path,
        progress,
        &CancellationToken::new(),
        &|_| {},
    )
    .await
    .map(|server| server.record)
}

/// App exit requires no pending or active send. Replacing a model requires
/// no active turn. Both locks are released by the OS if a client exits.
pub(super) struct ManagedServer {
    pub record: ServerRecord,
    _requests: File,
    _model: File,
}

pub(super) async fn acquire_server(
    engine: &Engine,
    model_path: &Path,
    progress: &(dyn Fn(String) + Sync),
    cancel: &CancellationToken,
    starting: &(dyn Fn(LocalActivity) + Sync),
) -> Result<ManagedServer, String> {
    let requests = lock_file("local-requests.lock")?;
    let model = lock_file("local-server.lock")?;
    {
        let mut client = CLIENT.lock().unwrap();
        if matches!(*client, Client::Idle) {
            *client = Client::Waiting;
        }
    }
    let mut pending = false;
    let mut announced = false;
    let mut launched = None;
    loop {
        if cancel.is_cancelled() && launched.is_none() {
            return Err("Cancelled".into());
        }
        pending = pending || acquired(requests.try_lock_shared())?;
        if pending && acquired(model.try_lock_shared())? {
            let current = ServerRecord::load()?;
            // A launch already received a successful readiness response.
            // Only trust that response if we reacquired the same worker.
            let just_loaded = launched.take() == current;
            if let Some(record) = &current {
                if record.model_path == model_path
                    && record.command == engine.argv(model_path, record.port)
                    && record.alive()
                    && (just_loaded
                        || tokio::select! {
                            _ = cancel.cancelled() => return Err("Cancelled".into()),
                            ok = ready(record) => ok,
                        })
                {
                    *CLIENT.lock().unwrap() = Client::Used(record.clone());
                    return Ok(ManagedServer {
                        record: record.clone(),
                        _requests: requests,
                        _model: model,
                    });
                }
            }
            // Don't upgrade a shared lock in place. A peer may have finished
            // a launch while we were unlocked, so recheck before stopping.
            model.unlock().map_err(|e| e.to_string())?;
            if acquired(model.try_lock())? {
                if cancel.is_cancelled() {
                    return Err("Cancelled".into());
                }
                if ServerRecord::load()? == current {
                    if let Some(record) = current {
                        progress(format!(
                            "Stopping the local engine for {}…\n",
                            file_name(&record.model_path)
                        ));
                        record.stop_for_change().await?;
                    }
                    if cancel.is_cancelled() {
                        return Err("Cancelled".into());
                    }
                    starting(LocalActivity::Starting);
                    launched = Some(launch(engine, model_path, progress, cancel, starting).await?);
                }
                model.unlock().map_err(|e| e.to_string())?;
                continue;
            }
        }
        if !announced {
            progress("Waiting for the local engine…\n".into());
            announced = true;
        }
        tokio::select! {
            _ = cancel.cancelled() => return Err("Cancelled".into()),
            _ = tokio::time::sleep(Duration::from_millis(50)) => (),
        }
    }
}

/// Keep the child from executing either systemd-run or the engine until a
/// subsequent client can identify it. Losing the writer before the rename
/// closes the socket and aborts the launch, including after SIGKILL.
#[cfg(unix)]
fn spawn_registered(
    mut process: std::process::Command,
    publish: impl FnOnce(u32) -> Result<(), String>,
) -> Result<(), String> {
    use std::io::Write;
    use std::os::unix::{io::AsRawFd, net::UnixStream, process::CommandExt};

    let (mut owner, gate) = UnixStream::pair().map_err(|e| e.to_string())?;
    let owner_fd = owner.as_raw_fd();
    // SAFETY: both descriptors are live across fork. Run only async-signal-safe
    // calls in the child. Close its duplicate writer so owner loss gives EOF.
    unsafe {
        process.pre_exec(move || {
            libc::close(owner_fd);
            let fd = gate.as_raw_fd();
            let pid = libc::getpid().to_ne_bytes();
            let mut permit = 0u8;
            if libc::write(fd, pid.as_ptr().cast(), pid.len()) != pid.len() as isize
                || libc::read(fd, (&raw mut permit).cast(), 1) != 1
                || permit != 1
            {
                return Err(std::io::Error::from_raw_os_error(libc::ECANCELED));
            }
            Ok(())
        });
    }
    // Command::spawn waits for exec. Use the waiting thread for spawn too.
    // Even a child killed before exec can be returned as a successful spawn.
    let (tx, rx) = std::sync::mpsc::channel();
    let name = process.get_program().to_string_lossy().into_owned();
    std::thread::Builder::new()
        .spawn(move || {
            let child = process.spawn();
            drop(process); // Drop the gate even on failure before the hook.
            match child {
                Ok(mut child) => {
                    let _ = tx.send(Ok(()));
                    let _ = child.wait();
                }
                Err(e) => {
                    let _ = tx.send(Err(format!("Could not start {name}: {e}")));
                }
            }
        })
        .map_err(|e| e.to_string())?;
    let mut pid = [0; 4];
    let registration = if owner.read_exact(&mut pid).is_ok() {
        publish(u32::from_ne_bytes(pid))
            .and_then(|()| owner.write_all(&[1]).map_err(|e| e.to_string()))
    } else {
        // Failure before the hook. Return the original spawn error below.
        Ok(())
    };
    drop(owner);
    let result = rx.recv().map_err(|_| "Local engine launch failed")?;
    registration?;
    result
}

#[cfg(windows)]
fn spawn_registered(
    mut process: std::process::Command,
    publish: impl FnOnce(u32) -> Result<(), String>,
) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let name = process.get_program().to_string_lossy().into_owned();
    let mut child = process
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(|e| format!("Could not start {name}: {e}"))?;
    if let Err(error) = publish(child.id()) {
        let _ = child.kill();
        let _ = child.wait();
        return Err(error);
    }
    Ok(())
}

async fn launch(
    engine: &Engine,
    model_path: &Path,
    progress: &(dyn Fn(String) + Sync),
    cancel: &CancellationToken,
    starting: &(dyn Fn(LocalActivity) + Sync),
) -> Result<ServerRecord, String> {
    let port = free_port();
    let command = engine.argv(model_path, port);
    let program = PathBuf::from(&command[0]);
    let program = canonical(&program).unwrap_or(program);
    let log_path = state_dir().join(format!("engine-{port}.log"));
    std::fs::create_dir_all(state_dir()).map_err(|e| e.to_string())?;
    let log = std::fs::File::create(&log_path)
        .map_err(|e| format!("Cannot create {}: {e}", log_path.display()))?;
    let log_err = log.try_clone().map_err(|e| e.to_string())?;

    if engine.name == "Basalt" && command.iter().any(|s| s == "--kv-disk") {
        let dir = state_dir().join("basalt-kv");
        let mut builder = std::fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder
            .recursive(true)
            .create(&dir)
            .map_err(|e| format!("Cannot prepare private Basalt document cache: {e}"))?;
        if !dir.symlink_metadata().is_ok_and(|m| m.is_dir()) {
            return Err("Expected a private directory for Basalt document storage.".into());
        }
    }
    // Builds without an rpath find their libraries next to the program.
    let lib_dir = program.parent().map(Path::to_path_buf).unwrap_or_default();
    let library_path = match std::env::var("LD_LIBRARY_PATH") {
        Ok(existing) if !existing.is_empty() => format!("{}:{existing}", lib_dir.display()),
        _ => lib_dir.display().to_string(),
    };
    let memory_max = scope_memory(
        available_mib(),
        std::env::var("CONSILIUM_LOCAL_MEMORY_MAX").ok().as_deref(),
    );
    let unit = format!("consilium-engine-{port}.scope");
    let (mut process, unit) = match which("systemd-run") {
        Some(systemd_run) if std::env::var("CONSILIUM_LOCAL_NO_SCOPE").is_err() => {
            let mut c = std::process::Command::new(systemd_run);
            if engine.name == "Draconitic" && memory_max != "infinity" {
                c.env("DRACONITIC_SCOPED_CHAT", "1");
            }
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
    let native = engine.name == "Draconitic";
    if (native || engine.name == "Basalt") && std::env::var_os("CUDA_DEVICE_ORDER").is_none() {
        process.env("CUDA_DEVICE_ORDER", "PCI_BUS_ID");
    }
    if native && std::env::var_os("RAYON_NUM_THREADS").is_none() {
        process.env("RAYON_NUM_THREADS", "6");
    }
    process
        .args(&command[1..])
        .env("LD_LIBRARY_PATH", library_path)
        .stdin(std::process::Stdio::null())
        .stdout(log)
        .stderr(log_err);
    let dir = state_dir();
    let mut saved = None;
    if let Err(error) = spawn_registered(process, |pid| {
        let record = ServerRecord {
            pid,
            port,
            model_path: model_path.to_path_buf(),
            command,
            started: process::started(pid).ok_or("Cannot identify local engine")?,
            unit,
        };
        record.save(&dir)?;
        saved = Some(record);
        if cancel.is_cancelled() {
            return Err("Cancelled".into());
        }
        Ok(())
    }) {
        if let Some(record) = &saved {
            record.forget_locked()?;
        }
        return Err(error);
    }
    let record = saved.ok_or("Local engine did not register")?;

    progress(format!(
        "Starting {} for {} on port {port} (log: {}).\n",
        engine.name,
        file_name(model_path),
        log_path.display()
    ));
    let started = Instant::now();
    let mut last_note = Instant::now();
    let mut last_read = 0;
    loop {
        let probe = async {
            tokio::time::sleep(Duration::from_millis(800)).await;
            if engine.name == "Basalt" {
                if let Some(health) = get_json(format!("{}/health", record.base_url())).await {
                    if health["service"] == "basalt" && health["loading"] == true {
                        if let Some(pct) = health["percent"]
                            .as_f64()
                            .filter(|n| (0.0..=100.0).contains(n))
                        {
                            starting(LocalActivity::LoadPercent(pct.round() as u8));
                        }
                        return false;
                    }
                }
            } else if engine.name == "Draconitic" {
                if let Some(bytes) = record.startup_reads().filter(|&n| n > last_read) {
                    starting(LocalActivity::LoadBytes(bytes));
                    last_read = bytes;
                }
            }
            ready(&record).await
        };
        let loaded = tokio::select! {
            biased;
            _ = cancel.cancelled() => {
                record.stop_for_change().await?;
                return Err("Cancelled".into());
            }
            loaded = probe => loaded,
        };
        if loaded && record.alive() {
            progress(format!(
                "Model loaded in {} s.\n",
                started.elapsed().as_secs()
            ));
            return Ok(record);
        }
        if !record.alive() {
            record.stop_for_change().await?;
            return Err(load_failure(&engine.name, &log_path));
        }
        if started.elapsed() > LOAD_TIMEOUT {
            record.stop_for_change().await?;
            return Err(format!(
                "{} did not finish loading the selected model in 30 minutes. Check the drive or try a smaller model.",
                engine.name
            ));
        }
        if last_note.elapsed() > Duration::from_secs(10) {
            last_note = Instant::now();
            progress(format!(
                "Still loading ({} s)…\n",
                started.elapsed().as_secs()
            ));
        }
    }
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
    /// Negotiated extensions. Ordinary OpenAI-compatible servers need none.
    pub chat_family: Option<String>,
    pub program_key: Option<[u8; 32]>,
    pub count_tokens: bool,
    /// Managed Basalt handles tokenization and answer fitting together.
    pub basalt: bool,
    pub prefill_progress: bool,
    pub accelerator: Option<String>,
    pub primary: Option<&'static str>,
    pub hot_prefixes: bool,
    pub request_bytes: Option<usize>,
}

impl EngineInfo {
    pub(super) fn accelerator(v: &Value) -> Option<String> {
        let name = match (v["vendor_id"].as_u64()?, v["device_id"].as_u64()?) {
            (0x1002, 0x7360) => "AMD Navi 12 (BC-160 class)",
            (0x1002, 0x66a1) => "AMD Vega 20 (MI50 class)",
            (0x1002, _) => "AMD Vulkan",
            _ => "Vulkan",
        };
        let layers = v["layers"].as_u64().filter(|n| (1..=40).contains(n))?;
        let gib = v["device_heap_bytes"].as_u64().filter(|n| *n > 0)? as f64 / 1073741824.0;
        let unit = if layers == 1 { "layer" } else { "layers" };
        let mut summary = format!("{name} · {layers} routed {unit} · {gib:.1} GiB");
        if let (Some(launches), Some(evictions)) = (
            v["launches"].as_u64().filter(|n| *n > 0),
            v["evictions"].as_u64(),
        ) {
            summary.push_str(&format!(
                "\nWorker total · {launches} dispatches · {evictions} weight evictions"
            ));
        }
        Some(summary)
    }

    pub(super) fn routed_progress(&self, v: &Value) -> Option<String> {
        let other = Self::accelerator(v)?;
        Some(match self.primary {
            Some(primary) => format!("{primary} + {other}"),
            None => other,
        })
    }

    pub(super) fn measured_accelerators(work: &Value) -> Option<String> {
        let cuda = &work["cuda"];
        let other = Self::accelerator(&work["vulkan"]);
        let Some(bytes) = cuda["weight_bytes"].as_u64().filter(|n| *n > 0) else {
            return other;
        };
        let gib = 1073741824.0;
        let mut summary = format!("CUDA · {:.1} GiB of weights", bytes as f64 / gib);
        if let Some(expert) = cuda["expert_weight_bytes"]
            .as_u64()
            .filter(|n| *n > 0 && *n <= bytes)
        {
            summary.push_str(&format!(" · {:.1} GiB expert weights", expert as f64 / gib));
        }
        if let Some(evicted) = cuda["evictions"].as_u64().filter(|n| *n > 0) {
            summary.push_str(&format!(" · {evicted} evictions to date"));
        }
        if let Some(amd) = other {
            summary.push('\n');
            summary.push_str(&amd);
        }
        Some(summary)
    }

    fn basalt_accelerator(row: &Value) -> String {
        let mut name = "Basalt · NVIDIA CUDA".to_owned();
        if let Some(kv @ ("int8" | "fp8" | "fp16" | "bf16" | "nvfp4" | "int4")) =
            row["basalt"]["kv"].as_str()
        {
            name.push_str(&format!(" · {} KV cache", kv.to_ascii_uppercase()));
        }
        name
    }

    /// Consilium's engine contract: `GET /v1/engine`.
    fn from_contract(v: &Value) -> Self {
        // A reported empty primary CUDA stage means CPU execution, even
        // when a second device handles routed experts. Absent data is unknown.
        let primary = match v["device_stats"].get(0) {
            Some(Value::Object(_)) => Some("CUDA"),
            Some(Value::Null) if v["program_key"].is_array() => Some("CPU"),
            _ => None,
        };
        Self {
            context: v.get("context_tokens").and_then(Value::as_u64),
            levels: strings(v.get("reasoning_levels")),
            reasoning_end: strings(v.get("controls"))
                .iter()
                .any(|c| c == "reasoning_end"),
            chat_family: v["chat_family"]
                .as_str()
                .filter(|f| {
                    matches!(
                        *f,
                        "qwen3"
                            | "qwen35"
                            | "qwen38"
                            | "qwen4"
                            | "nemochonk"
                            | "gemma4"
                            | "minicpm5_moe"
                            | "muse-glimmer"
                            | "inkling2_loop"
                    )
                })
                .map(String::from),
            program_key: serde_json::from_value(v["program_key"].clone()).ok(),
            count_tokens: v["chat_token_count"] == true,
            basalt: false,
            primary,
            accelerator: match (primary, Self::accelerator(&v["vulkan"])) {
                (Some(name), Some(other)) => Some(format!("{name} + {other}")),
                (Some(name), None) => Some(name.into()),
                (None, other) => other,
            },
            prefill_progress: strings(v.get("controls"))
                .iter()
                .any(|c| c == "prefill_progress"),
            hot_prefixes: v["hot_prefixes"] == true,
            request_bytes: v["max_request_bytes"]
                .as_u64()
                .and_then(|x| usize::try_from(x).ok()),
        }
    }

    /// Compatibility metadata for an explicitly selected external server.
    fn from_llama_props(v: &Value) -> Self {
        Self {
            context: v
                .pointer("/default_generation_settings/n_ctx")
                .or_else(|| v.get("n_ctx"))
                .and_then(Value::as_u64),
            levels: strings(v.pointer("/chat_template_caps/reasoning_effort_levels")),
            reasoning_end: true,
            ..Self::default()
        }
    }

    /// Draconitic advertises a capacity ceiling independent of the working
    /// window selected at launch. Never assume a million-token desktop.
    pub(super) fn window(&self, default: u32, managed: bool) -> u64 {
        if self.program_key.is_some() && self.context == Some(0) {
            return 0;
        }
        let configured = managed
            .then(|| {
                std::env::var("CONSILIUM_LOCAL_CONTEXT")
                    .ok()
                    .and_then(|s| s.parse::<u32>().ok())
                    .filter(|n| *n > 0)
            })
            .flatten();
        let preferred = u64::from(configured.unwrap_or(default));
        let ceiling = self.context.filter(|n| *n > 0).unwrap_or(preferred);
        if self.program_key.is_some() {
            ceiling.min(preferred)
        } else {
            ceiling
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
/// `/props` from an external server that implements the older API.
pub async fn engine_info(base: &str) -> EngineInfo {
    if let Some(v) = get_json(format!("{base}/v1/engine")).await {
        return EngineInfo::from_contract(&v);
    }
    if let Some(v) = get_json(format!("{base}/v1/models")).await {
        let row = &v["data"][0];
        if row["owned_by"] == "basalt"
            && row["status"]["value"] == "loaded"
            && v["data"].as_array().is_some_and(|m| m.len() == 1)
        {
            return EngineInfo {
                context: row["context_length"].as_u64(),
                levels: strings(row.pointer("/reasoning/supported_efforts")),
                reasoning_end: true,
                accelerator: Some(EngineInfo::basalt_accelerator(row)),
                ..EngineInfo::default()
            };
        }
    }
    match get_json(format!("{base}/props")).await {
        Some(v) => EngineInfo::from_llama_props(&v),
        None => EngineInfo::default(),
    }
}

pub(super) fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

// A worker can write arbitrary text. Recognize common causes from a bounded
// tail, keeping model storage IDs and raw log lines out of the transcript.
fn load_failure(engine: &str, path: &Path) -> String {
    use std::io::{Seek, SeekFrom};

    let mut bytes = Vec::new();
    if let Ok(mut file) = File::open(path) {
        const LIMIT: u64 = 8192;
        if let Ok(meta) = file.metadata() {
            let _ = file.seek(SeekFrom::Start(meta.len().saturating_sub(LIMIT)));
        }
        let _ = file.take(LIMIT).read_to_end(&mut bytes);
    }
    let log = String::from_utf8_lossy(&bytes);
    let hint = if log.contains("invalid argument") || log.contains("unknown argument") {
        "This engine does not know an option Consilium passes. Update it, then retry."
    } else if log.contains("unknown model architecture") {
        "This engine is too old for the model. Update it, then retry."
    } else if log.contains("host memory") || log.contains("host capacity") {
        "Free some RAM or choose a smaller model, then retry."
    } else if log.contains("CUDA_ERROR_OUT_OF_MEMORY")
        || log.contains("needs more CUDA room")
        || log.contains("unable to allocate")
        || (log.contains("--max-context") && log.contains("MiB available"))
    {
        "Free GPU memory, lower the requested context or choose a smaller quantization, then retry."
    } else {
        "Check that the file is complete and the engine can start, then retry."
    };
    let mut message = format!("{engine} stopped while loading the selected model. {hint}");
    if !log.trim().is_empty() {
        message.push_str(&format!("\nEngine log · {}", path.display()));
    }
    message
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startup_disk_activity_counts_only_bytes_read_across_devices() {
        let stats = "251:0\n259:4 rbytes=321 wbytes=100 rios=4\n259:0 rbytes=79 dbytes=74";
        assert_eq!(disk_reads(stats), Some(400));
        assert_eq!(disk_reads("rbytes=unknown"), None);
        assert_eq!(disk_reads(&format!("rbytes={} rbytes=1", u64::MAX)), None);
        assert_eq!(disk_reads("wbytes=12"), Some(0));
    }

    #[test]
    fn served_lists_leave_out_vector_models_and_mark_forwarded_ones() {
        for id in ["qwen3:8b", "llama3.2:latest", "openai/gpt-oss-20b", "gemma"] {
            assert!(chats(id) && !forwarded(id), "{id}");
        }
        for id in ["nomic-embed-text:latest", "bge-m3", "embeddinggemma:300m"] {
            assert!(!chats(id), "{id}");
        }
        assert!(forwarded("gpt-oss:120b-cloud") && forwarded("glm-5:cloud"));
    }

    #[test]
    fn launch_errors_offer_recovery_and_leave_diagnostics_in_the_log() {
        use std::io::Write;
        let path = std::env::temp_dir().join(format!("consilium-load-{}.log", std::process::id()));
        let mut file = File::create_new(&path).unwrap();
        let empty = load_failure("Draconitic", &path);
        assert!(empty.contains("complete") && !empty.contains("log"));
        writeln!(file, "private diagnostic: host capacity").unwrap();
        let host = load_failure("Draconitic", &path);
        assert!(host.contains("RAM") && !host.contains("private diagnostic"));
        writeln!(file, "{} CUDA_ERROR_OUT_OF_MEMORY", "x".repeat(8192)).unwrap();
        let gpu = load_failure("Draconitic", &path);
        fs::remove_file(path).unwrap();
        assert!(gpu.contains("GPU memory") && gpu.contains("Engine log"));
    }

    #[test]
    fn accelerator_labels_show_only_recognized_formats_and_measured_bytes() {
        use serde_json::json;
        let kv = |v: &str| EngineInfo::basalt_accelerator(&json!({"basalt":{"kv":v}}));
        assert_eq!(kv("fp8"), "Basalt · NVIDIA CUDA · FP8 KV cache");
        assert_eq!(kv("value from a worker"), "Basalt · NVIDIA CUDA");
        let mut stats =
            json!({"cuda":{"weight_bytes":0,"expert_weight_bytes":4294967296_u64,"evictions":3}});
        assert_eq!(EngineInfo::measured_accelerators(&stats), None);
        stats["cuda"]["weight_bytes"] = json!(2147483648_u64);
        assert_eq!(
            EngineInfo::measured_accelerators(&stats).unwrap(),
            "CUDA · 2.0 GiB of weights · 3 evictions to date"
        );
    }

    #[test]
    fn accelerator_labels_require_measured_layers_and_memory() {
        assert!(EngineInfo::accelerator(&Value::Null).is_none());
        for (id, name) in [(0x7360, "BC-160"), (0x66a1, "MI50")] {
            let mut v = serde_json::json!({"vendor_id":0x1002, "device_id":id, "layers":9, "device_heap_bytes":5368709120_u64});
            let summary = EngineInfo::accelerator(&v).unwrap();
            assert!(summary.contains(name) && summary.contains("9 routed layers · 5.0 GiB"));
            v["launches"] = 2048.into();
            assert_eq!(EngineInfo::accelerator(&v).unwrap(), summary);
            v["evictions"] = 0.into();
            assert!(EngineInfo::accelerator(&v)
                .unwrap()
                .contains("2048 dispatches · 0 weight evictions"));
            v["device_heap_bytes"] = 0.into();
            assert!(EngineInfo::accelerator(&v).is_none());
            v["device_heap_bytes"] = 5368709120_u64.into();
            v["layers"] = 0.into();
            assert!(EngineInfo::accelerator(&v).is_none());
        }
    }

    #[test]
    fn engine_command_fills_in_the_model_port_and_context() {
        let engine = Engine::from_template(
            "'/run/media/me/Data Disk/engine/target/release/draconitic' serve --model {model} --port={port} --context {context}",
            None,
        )
        .unwrap();
        assert_eq!(engine.name, "draconitic");
        assert_eq!(engine.formats, ["gguf"]);
        let model = Path::new(
            "/run/media/me/Data Disk/AI/Models/Qwen4-35B-A3B-UD-Q4_K_M-00001-of-00002.gguf",
        );
        assert_eq!(
            engine.argv(model, 9000),
            [
                "/run/media/me/Data Disk/engine/target/release/draconitic",
                "serve",
                "--model",
                "/run/media/me/Data Disk/AI/Models/Qwen4-35B-A3B-UD-Q4_K_M-00001-of-00002.gguf",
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
        assert!(info.accelerator.is_none());
        let cuda =
            EngineInfo::from_contract(&serde_json::json!({"device_stats":[{"launches":0},null]}));
        assert_eq!(cuda.accelerator.as_deref(), Some("CUDA"));
        let route = serde_json::json!({"vendor_id":0x1002,"device_id":0x7360,"layers":18,"device_heap_bytes":8100000000_u64});
        let fallback = EngineInfo::from_contract(&serde_json::json!({
            "program_key":vec![0;32],"device_stats":[null,null],"vulkan":route
        }));
        assert!(fallback
            .accelerator
            .as_deref()
            .unwrap()
            .starts_with("CPU + AMD"));
        assert_eq!(fallback.routed_progress(&route), fallback.accelerator);
        assert!(cuda
            .routed_progress(&route)
            .unwrap()
            .starts_with("CUDA + AMD"));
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

    #[test]
    fn native_window_distinguishes_planning_and_actual_capacity() {
        let mut info = EngineInfo::from_contract(&serde_json::json!({
            "program_key":vec![1;32],"chat_token_count":true,
            "chat_family":"qwen3","context_tokens":1048576,"hot_prefixes":true,
            "max_request_bytes":1048576
        }));
        assert_eq!(info.window(65536, false), 65536);
        assert!(info.count_tokens && info.hot_prefixes);
        assert_eq!(info.chat_family.as_deref(), Some("qwen3"));
        assert_eq!(info.request_bytes, Some(1048576));
        info.context = Some(8192);
        assert_eq!(info.window(65536, false), 8192);
        info.context = Some(0);
        assert_eq!(info.window(65536, false), 0);
        assert_eq!(EngineInfo::default().window(65536, false), 65536);
    }

    #[test]
    fn a_running_process_has_one_start_time() {
        let me = std::process::id();
        assert!(process::started(me).is_some_and(|t| t > 0));
        assert_eq!(process::started(me), process::started(me));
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
    fn distinguish_releases_with_identical_shard_names() {
        let file = "Qwen4-35B-A3B-Unbound-Q4_K_M-00001-of-00002.gguf";
        for release in ["v1.0", "v1.4"] {
            let dir = format!("/m/{release}-Q4_K_M-Q8-engram");
            assert_eq!(
                file_label(&Path::new(&dir).join(file)),
                format!("{release} Qwen4-35B-A3B-Unbound-Q4_K_M (2 files)")
            );
        }
        assert_eq!(
            file_label(Path::new("/m/v1.4/model-v1.4-Q4-00001-of-00002.gguf")),
            "model-v1.4-Q4 (2 files)"
        );
        assert_eq!(
            file_label(Path::new("/m/vision.1/model-Q4-00001-of-00002.gguf")),
            "model-Q4 (2 files)"
        );
    }

    #[test]
    fn discovery_requires_finished_weights_and_complete_splits() {
        use super::gguf_test::fixture;
        use std::fs::{self, File};
        let root = std::env::temp_dir().join(format!("consilium-models-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let root = canonical(&root).unwrap();
        let dir = root.join("Data Disk/AI/Models/Draconitic/test/quant");
        fs::create_dir_all(&dir).unwrap();
        let write = |path: &Path| {
            fixture(path, "qwen3", None, 8);
        };
        let qwen = "publisher_Qwen3.8-27B-Q4_K_M.gguf";
        let inkling = "Inkling-2-Mini-Unbound-v3.1-Q8_0.gguf";
        let first = dir.join("Qwen4-35B-A3B-Unbound-Q4_K_M-00001-of-00002.gguf");
        let second = dir.join("Qwen4-35B-A3B-Unbound-Q4_K_M-00002-of-00002.gguf");
        for name in [
            qwen,
            inkling,
            "mmproj.gguf",
            "lora.gguf",
            "adapter.gguf",
            "draft.gguf",
            ".hidden.gguf",
        ] {
            write(&dir.join(name));
        }
        write(&root.join(qwen));
        let body = fixture(&first, "qwen4exp", Some(0), 8);
        let table = fixture(&second.with_extension("gguf.part"), "qwen4exp", Some(1), 8);
        #[cfg(unix)]
        std::os::unix::fs::symlink(&first, dir.join("alias.gguf")).unwrap();
        File::create(&second)
            .unwrap()
            .set_len(MIN_MODEL_BYTES)
            .unwrap();
        let scan = || {
            scan_model_files(vec![root.clone(), dir.clone()], &[])
                .into_iter()
                .map(|(path, bytes, _)| (path, bytes))
                .collect::<Vec<_>>()
        };
        let mut expected = vec![
            (dir.join(inkling), MIN_MODEL_BYTES),
            (dir.join(qwen), MIN_MODEL_BYTES),
            (root.join(qwen), MIN_MODEL_BYTES),
        ];
        assert_eq!(scan(), expected);
        fs::rename(second.with_extension("gguf.part"), &second).unwrap();
        expected.insert(0, (first, body + table));
        assert_eq!(scan(), expected);
        assert_eq!(file_label(&dir.join(qwen)), "publisher_Qwen3.8-27B-Q4_K_M");
        assert_eq!(profile_for(&file_label(&dir.join(qwen))).label, "Qwen 3.8");
        assert_eq!(
            profile_for(&file_label(&dir.join(inkling))).label,
            "Inkling 2 Mini"
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_managed_scope_follows_live_memory_or_an_explicit_budget() {
        assert_eq!(scope_memory(Some(5632), None), "5632M");
        assert_eq!(scope_memory(Some(9440), None), "9440M");
        assert_eq!(scope_memory(Some(24800), None), "24800M");
        assert_eq!(scope_memory(Some(24800), Some("8G")), "8G");
        assert_eq!(scope_memory(Some(24800), Some("invalid")), "24800M");
        assert_eq!(scope_memory(None, Some("infinity")), "infinity");
    }

    #[test]
    fn ollama_requires_a_complete_blob_and_its_actual_architecture() {
        use super::gguf_test::fixture;
        let root = std::env::temp_dir().join(format!("consilium-tags-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let root = canonical(&root).unwrap();
        let blobs = root.join("custom-store/blobs");
        let tags = root.join("custom-store/manifests/registry.ollama.ai/library/qwen3");
        fs::create_dir_all(&blobs).unwrap();
        fs::create_dir_all(&tags).unwrap();
        let hash = "c".repeat(64);
        let blob = blobs.join(format!("sha256-{hash}"));
        let write = |arch: &str, size: u64| {
            fixture(&blob, arch, None, 8);
            File::options()
                .write(true)
                .open(&blob)
                .unwrap()
                .set_len(size)
                .unwrap();
        };
        let manifest = serde_json::json!({"layers":[{"digest":format!("sha256:{hash}"),
            "size":MIN_MODEL_BYTES,"mediaType":"application/vnd.ollama.image.model"}]});
        for tag in ["8b", "latest"] {
            fs::write(tags.join(tag), manifest.to_string()).unwrap();
        }
        let scan = || scan_model_files(vec![root.clone()], &[]);
        write("qwen3", MIN_MODEL_BYTES - 1);
        assert!(scan().is_empty());
        write("qwen35", MIN_MODEL_BYTES);
        assert_eq!(scan().len(), 1);
        assert!(gguf::package(&blob).unwrap().native.is_some());
        write("qwen3", MIN_MODEL_BYTES);
        assert_eq!(scan()[0].0, blob);
        assert!(gguf::package(&blob).unwrap().native.is_none());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn only_local_model_servers_are_probed() {
        assert!(loopback("http://127.0.0.1:11434"));
        assert!(loopback("http://localhost:8000"));
        assert!(loopback("http://[::1]:8080"));
        assert!(!loopback("https://example.org"));
        assert!(!loopback("http://localhost@example.org"));
        assert!(!loopback("file:///tmp/weights"));
    }

    #[test]
    fn hidden_and_build_folders_are_not_searched() {
        assert!(skipped_dir(".cache") && skipped_dir("target"));
        assert!(!skipped_dir("Qwen"));
    }

    #[test]
    fn a_running_server_is_named_by_itself_and_then_by_its_port() {
        let at = |port, by| program(&format!("http://127.0.0.1:{port}"), by);
        assert_eq!(at(11434, Some("library")), Some("Ollama"));
        assert_eq!(at(8080, Some("basalt")), Some("Basalt"));
        assert_eq!(at(1234, Some("organization_owner")), Some("LM Studio"));
        assert_eq!(at(8081, None), None);
        assert_eq!(at(9999, None), None);
    }
}
