//! Picker data is derived from the verified package and the selected mode.
//! Display strings are never used to recover identity or launch settings.
use super::{basalt, gguf, profile_for, Engine, LocalModel, Path, Source, DOCUMENT_PREFIX};
use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LocalDetails {
    pub family: String,
    pub edition: String,
    pub release: String,
    pub format: String,
    pub source: String,
    pub location: String,
    pub bytes: u64,
    pub parts: usize,
    pub runtime: String,
    #[serde(skip)]
    pub profile_key: String,
    pub tools: bool,
    pub loaded: bool,
    pub contexts: Vec<ContextChoice>,
    pub requested: u32,
    pub fixed_context: bool,
}

impl LocalDetails {
    pub fn sampling(&self, tools: bool, effort: &str) -> Option<crate::local::profile::Sampling> {
        profile_for(&self.profile_key).sampling(tools, Some(effort))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ContextChoice {
    pub tokens: u32,
    pub id: String,
}

/// Where a file sits, in a word or two: the program whose store holds it,
/// otherwise the drive it is on.
fn volume(path: &Path) -> String {
    let store = path
        .ancestors()
        .filter_map(|p| p.file_name()?.to_str())
        .find_map(|s| match s {
            ".ollama" | "ollama" => Some("Ollama"),
            ".lmstudio" | "lm-studio" => Some("LM Studio"),
            "huggingface" => Some("Hugging Face cache"),
            "llama.cpp" => Some("llama.cpp cache"),
            "Jan" => Some("Jan"),
            _ => None,
        });
    if let Some(store) = store {
        return store.to_owned();
    }
    let mut components = path.iter().filter_map(|s| s.to_str());
    let drive = if path.starts_with("/run/media") {
        components.nth(4)
    } else if path.starts_with("/mnt") || path.starts_with("/media") {
        components.nth(2)
    } else if path.starts_with("/Volumes") {
        components.nth(2)
    } else if path.starts_with(super::home()) {
        Some("Home")
    } else {
        None
    };
    drive.unwrap_or_default().to_owned()
}

fn release(path: &Path) -> String {
    path.ancestors()
        .take(3)
        .enumerate()
        .filter_map(|(i, p)| if i == 0 { p.file_stem() } else { p.file_name() }?.to_str())
        .flat_map(|s| s.rsplit(['-', '_']))
        .find(|t| {
            t.strip_prefix('v').is_some_and(|s| {
                s.split('.')
                    .all(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
            })
        })
        .unwrap_or_default()
        .to_owned()
}

fn family(info: &gguf::Package) -> String {
    match (info.arch.as_str(), info.width) {
        ("qwen3", 1024) if info.name.to_ascii_lowercase().contains("embedding") => {
            "Qwen3 Embedding 0.6B"
        }
        ("qwen3", 1024) => "Qwen3 0.6B",
        ("qwen3", 4096) => "Qwen3 8B",
        ("qwen35", 2560) => "Qwen3.5 4B",
        ("qwen35", 5120) => "Qwen3.8 27B",
        ("qwen4exp", 2048) => "Qwen4 35B A3B",
        ("nemochonk", 3072) => "Mistral 5 Nano 95B",
        ("nemochonk", 5632) => "Mistral 5 Flash 422B",
        ("gemma4", 2560) => "Gemma 4 E4B",
        ("inkling2_loop", 2304) => "Inkling 2 Mini",
        ("minicpm5_moe", 2048) => "MiniCPM5 15B A2.5B",
        ("muse-glimmer", 6656) => "Muse Glimmer 1.5 30B",
        _ if !info.name.is_empty() => &info.name,
        _ => &info.arch,
    }
    .to_owned()
}

fn quant(info: &gguf::Package, file: &str) -> String {
    let Some(format) = info.format else {
        return "GGUF · unspecified precision".to_owned();
    };
    let quant = match format {
        0 => "F32",
        1 => "F16",
        2 => "Q4_0",
        7 => "Q8_0",
        8 => "Q5_0",
        14 => "Q4_K_S",
        15 if file.contains("-ad-q4") => "AD-Q4_K_M",
        15 if file.contains("-ud-q4") => "UD-Q4_K_M",
        15 => "Q4_K_M",
        16 => "Q5_K_S",
        17 => "Q5_K_M",
        18 => "Q6_K",
        27 => "IQ3_M",
        29 => "IQ2_M",
        30 => "IQ4_XS",
        32 => "BF16",
        38 => "MXFP4_MOE",
        n => return format!("GGUF type {n}"),
    };
    match info.table {
        Some(t) => format!("{quant} + {t} table"),
        None => quant.to_owned(),
    }
}

#[test]
fn a_store_is_named_before_the_drive_it_is_on() {
    for (path, name) in [
        ("/home/me/.ollama/models/blobs/sha256-0", "Ollama"),
        ("/run/media/me/Models SSD/a/example.gguf", "Models SSD"),
        ("/mnt/data/example.gguf", "data"),
        ("/srv/example.gguf", ""),
    ] {
        assert_eq!(volume(Path::new(path)), name);
    }
}

#[test]
fn release_prefers_the_edition_after_the_architecture() {
    assert_eq!(
        release(Path::new(
            "v2-overlay/example_v41_1214_tuned_v2.safetensors"
        )),
        "v2"
    );
    assert_eq!(release(Path::new("Tuned-v3.1/model-Q8_0.gguf")), "v3.1");
    assert_eq!(
        release(Path::new("model-v2.0-Q4_K_M-00001-of-00002.gguf")),
        "v2.0"
    );
}

fn configured() -> Option<u32> {
    std::env::var("CONSILIUM_LOCAL_CONTEXT")
        .ok()
        .and_then(|s| s.parse::<u32>().ok())
        .filter(|n| *n > 0)
}

fn preset(id: &str) -> Option<(u32, &str)> {
    let (tokens, path) = id.strip_prefix("file:ctx:")?.split_once(':')?;
    let n = tokens.parse::<u32>().ok()?;
    (n > 0 && tokens == n.to_string()).then_some((n, path))
}

impl LocalModel {
    fn capacity(&self, ordinary: u32) -> u32 {
        if let Source::File { path, .. } = &self.source {
            if let Some(pack) = basalt::package(path) {
                return pack.context;
            }
            if let Some(p) = gguf::package(path) {
                return p.context.try_into().unwrap_or(u32::MAX);
            }
        }
        ordinary
    }
    fn default_window(&self, ordinary: u32) -> u32 {
        if self.id.starts_with(DOCUMENT_PREFIX) {
            super::DOCUMENT_CONTEXT
        } else {
            ordinary.min(self.capacity(ordinary))
        }
    }
    pub fn requested_context(&self, ordinary: u32) -> u32 {
        if !matches!(self.source, Source::File { .. }) {
            return ordinary;
        }
        configured()
            .or_else(|| preset(&self.id).map(|(n, _)| n))
            .unwrap_or_else(|| self.default_window(ordinary))
    }
    fn contexts(&self, default: u32) -> Vec<ContextChoice> {
        let Source::File { path, .. } = &self.source else {
            return vec![];
        };
        if !self.available || self.id.starts_with(DOCUMENT_PREFIX) || configured().is_some() {
            return vec![];
        }
        let limit = self.capacity(default);
        let ordinary = self.default_window(default);
        let mut sizes: Vec<u32> = std::iter::successors(Some(2048u32), |n| n.checked_mul(2))
            .take_while(|n| *n < limit)
            .chain([ordinary, limit])
            .collect();
        sizes.sort_unstable();
        sizes.dedup();
        sizes
            .into_iter()
            .map(|tokens| ContextChoice {
                tokens,
                id: if tokens == ordinary {
                    format!("file:{}", path.display())
                } else {
                    format!("file:ctx:{tokens}:{}", path.display())
                },
            })
            .collect()
    }

    // Resolve a saved window only against freshly discovered packages.
    // No path supplied by a session is ever opened here.
    pub(crate) fn bind_context(models: &mut [Self], selected: Option<&str>) -> Result<(), String> {
        let Some(id) = selected.filter(|s| s.starts_with("file:ctx:")) else {
            return Ok(());
        };
        let Some((tokens, path)) = preset(id) else {
            return Err(
                "Invalid saved local context. Choose a listed context before sending.".into(),
            );
        };
        let Some(model) = models
            .iter_mut()
            .find(|m| m.id.strip_prefix("file:") == Some(path))
        else {
            return Err("The selected local package is unavailable. Check its drive or choose another file.".into());
        };
        if !model.available {
            return Err(model.description.clone());
        }
        let profile = profile_for(&model.profile_key());
        // An explicit saved size may now be the default. The default's menu
        // ID omits its size, so validate tokens after matching the exact path.
        if !model
            .contexts(profile.context)
            .iter()
            .any(|c| c.tokens == tokens)
            || model.engine().is_none_or(|e| !e.managed())
        {
            return Err("The saved context is no longer available for this file. Check CONSILIUM_LOCAL_CONTEXT or choose a listed setting.".into());
        }
        model.id = id.to_owned();
        Ok(())
    }

    pub(in crate::local) fn engine(&self) -> Option<Engine> {
        let Source::File { path, .. } = &self.source else {
            return None;
        };
        let mut e = Engine::select(Some(path), self.id.starts_with(DOCUMENT_PREFIX))?;
        if e.managed() {
            let n = self.requested_context(profile_for(&self.profile_key()).context);
            if e.name == "Basalt" {
                basalt::configure_window(&mut e, path, n)
            } else if e.name == "Draconitic"
                && n > 65_536
                && !e.command.iter().any(|a| a == "--document-input")
            {
                // Long standard windows need the large request reader too.
                e.command.push("--document-input".into());
            }
            let context = n.to_string();
            for arg in &mut e.command {
                if arg == "{context}" {
                    arg.clone_from(&context);
                }
            }
        }
        Some(e)
    }

    pub fn details(&self) -> Option<LocalDetails> {
        let Source::File { path, bytes } = &self.source else {
            return None;
        };
        let file = path.file_stem()?.to_str()?;
        let lower = file.to_ascii_lowercase();
        let info = gguf::package(path);
        let mut parts = 1;
        let source = volume(path);
        let mut edition = if lower.contains("unbound") {
            "Unbound"
        } else if lower.contains("uncensored") {
            "Uncensored"
        } else {
            "Standard"
        };
        let (name, format) = if let Some(p) = &info {
            parts = p.parts;
            if p.arch == "gemma4" && lower.contains("-it-") {
                edition = "Instruct";
            }
            if p.name.to_ascii_lowercase().contains("embedding") {
                edition = "Embedding";
            }
            (family(p), quant(p, &lower))
        } else if let Some(pack) = basalt::package(path) {
            if pack.name.to_ascii_lowercase().contains("unbound") {
                edition = "Unbound"
            }
            (pack.family.clone(), pack.format.clone())
        } else {
            (
                file.to_owned(),
                path.extension()?.to_string_lossy().into_owned(),
            )
        };
        let profile_key = self.profile_key();
        let profile = profile_for(&profile_key);
        let runtime = self.engine().map(|e| e.name).unwrap_or_default();
        let native = runtime == "Draconitic";
        let managed = self.engine().is_some_and(|e| e.managed());
        let tools =
            self.available && (!native || matches!(profile_key.as_str(), "qwen3" | "qwen4"));
        Some(LocalDetails {
            family: name,
            edition: edition.to_owned(),
            release: basalt::package(path)
                .and_then(|p| {
                    p.name
                        .split_whitespace()
                        .find(|s| {
                            s.starts_with('v')
                                && s[1..].chars().all(|c| c.is_ascii_digit() || c == '.')
                        })
                        .map(str::to_owned)
                })
                .unwrap_or_else(|| release(path)),
            format,
            source,
            location: path.display().to_string(),
            bytes: *bytes,
            parts,
            runtime,
            profile_key,
            tools,
            loaded: self.info.is_some(),
            contexts: if managed {
                self.contexts(profile.context)
            } else {
                vec![]
            },
            requested: self.requested_context(profile.context),
            fixed_context: configured().is_some(),
        })
    }
}
