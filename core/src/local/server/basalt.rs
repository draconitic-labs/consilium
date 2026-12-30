//! Single-file Basalt v2 and v3 containers are self-describing. Read only the section table and
//! checked JSON metadata. The server validates the tensors at load.
use super::{
    executable, file_name,
    gguf::{stamp, Stamp},
    home, Engine,
};
use aws_lc_rs::digest::{digest, SHA256};
use serde::Deserialize;
use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

#[derive(Deserialize)]
struct Metadata {
    name: String,
    gguf_kv: Layout,
    #[serde(default)]
    tensors: Tensors,
    #[serde(default)]
    checkpoint: serde_json::Value,
}

#[derive(Default, Deserialize)]
struct Tensors {
    #[serde(rename = "per_layer_token_embd.weight")]
    table: Option<serde_json::Value>,
}

#[derive(Deserialize)]
struct Layout {
    #[serde(rename = "general.architecture")]
    arch: String,
    #[serde(
        rename = "qwen4exp.context_length",
        alias = "museglimmer.context_length",
        alias = "qwen35.context_length",
        alias = "inkling2.context_length",
        alias = "mistral5.context_length",
        alias = "gemma4.context_length"
    )]
    context: u32,
    #[serde(
        default,
        rename = "qwen4exp.embedding_length",
        alias = "qwen35.embedding_length"
    )]
    width: u32,
}

pub(super) struct Pack {
    pub arch: String,
    pub family: String,
    pub profile: &'static str,
    pub name: String,
    pub format: String,
    pub context: u32,
}

fn parse(mut file: File, path: &Path) -> Option<Pack> {
    let mut header = [0; 64];
    file.read_exact(&mut header).ok()?;
    let count = u32::from_le_bytes(header[12..16].try_into().ok()?);
    let size = u64::from_le_bytes(header[16..24].try_into().ok()?);
    if &header[..8] != b"BASALTMF"
        || !matches!(u32::from_le_bytes(header[8..12].try_into().ok()?), 2 | 3)
        || header[24..26] != [0, 0]
        || !(2..=511).contains(&count)
        || file.metadata().ok()?.len() != size
    {
        return None;
    }
    let mut meta = None;
    let mut stq = false;
    let mut ranges = Vec::new();
    for _ in 0..count {
        let mut section = [0; 128];
        file.read_exact(&mut section).ok()?;
        let name = section[..64].split(|&b| b == 0).next()?;
        let start = u64::from_le_bytes(section[64..72].try_into().ok()?);
        let len = u64::from_le_bytes(section[72..80].try_into().ok()?);
        let end = start.checked_add(len)?;
        if section[112] != 0 || start == 0 || start % (2 << 20) != 0 || end > size {
            return None;
        }
        ranges.push((start, end));
        if name == b"stq" {
            stq = true;
        }
        if name == b"meta" {
            if meta.is_some() || len > 64 << 20 {
                return None;
            }
            meta = Some((start, len, section));
        }
    }
    ranges.sort_unstable();
    if ranges.windows(2).any(|r| r[0].1 > r[1].0) {
        return None;
    }
    let (offset, length, section) = meta?;
    let mut bytes = vec![0; length as usize];
    file.seek(SeekFrom::Start(offset)).ok()?;
    file.read_exact(&mut bytes).ok()?;
    if digest(&SHA256, &bytes).as_ref() != &section[80..112] {
        return None;
    }
    let m: Metadata = serde_json::from_slice(&bytes).ok()?;
    let Layout {
        arch,
        context,
        width,
    } = m.gguf_kv;
    if context == 0 {
        return None;
    }
    let (family, profile) = match (arch.as_str(), width) {
        ("qwen4exp", 2048) => ("Qwen4 35B A3B", "qwen4"),
        ("museglimmer", _) => ("Muse Glimmer 1.5 30B", "muse-glimmer"),
        ("inkling2", _) => ("Inkling 2 Mini", "inkling"),
        ("qwen35", 2560) => ("Qwen3.5 4B", "qwen35"),
        ("qwen35", 5120) => ("Qwen3.8 27B", "qwen3.8"),
        ("mistral5", _) => ("Mistral 5 Nano 95B", "mistral-5-nano"),
        ("gemma4", _) => (&*m.name, "gemma"),
        _ => return None,
    };
    let stem = path.file_stem()?.to_str()?;
    // Only the display suffix comes from the publisher's filename.
    let mut format = if stq {
        let rate = stem
            .split('-')
            .find_map(|s| s.strip_suffix("bpw")?.parse::<f32>().ok());
        rate.map_or_else(|| "STQ".to_owned(), |r| format!("STQ {r:.2} bpw"))
    } else if let Some(q) = m.checkpoint["experts"]["format"].as_str() {
        q.to_ascii_uppercase()
    } else {
        stem.split('-')
            .find(|w| matches!(*w, "NVFP4" | "MXFP4" | "MXFP8" | "F8"))
            .unwrap_or("Basalt")
            .to_owned()
    };
    if arch == "inkling2" && stem.to_ascii_lowercase().ends_with("-q8") {
        format.push_str(" + Q8");
    }
    if let Some(table) = m
        .tensors
        .table
        .and_then(|t| t["type"].as_str().map(str::to_owned))
    {
        format.push_str(&format!(" + {table} table"));
    }
    Some(Pack {
        arch,
        context,
        family: family.to_owned(),
        profile,
        name: m.name,
        format,
    })
}

pub(super) fn package(path: &Path) -> Option<Arc<Pack>> {
    if path.extension()? != "basalt" {
        return None;
    }
    type Cache = HashMap<PathBuf, (Stamp, Arc<Pack>)>;
    static CACHE: OnceLock<Mutex<Cache>> = OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    let before = stamp(path.symlink_metadata().ok()?)?;
    if let Some((s, p)) = cache.lock().ok()?.get(path) {
        if s == &before {
            return Some(p.clone());
        }
    }
    let file = File::open(path).ok()?;
    if stamp(file.metadata().ok()?)? != before {
        return None;
    }
    let pack = Arc::new(parse(file, path)?);
    if stamp(path.symlink_metadata().ok()?)? != before {
        return None;
    }
    let mut entries = cache.lock().ok()?;
    if entries.len() >= 128 {
        entries.clear()
    }
    entries.insert(path.to_owned(), (before, pack.clone()));
    Some(pack)
}

pub(super) fn binary() -> PathBuf {
    std::env::var_os("CONSILIUM_BASALT")
        .map(PathBuf::from)
        .or_else(|| super::which("basalt"))
        .unwrap_or_else(|| home().join(".local/opt/basalt/bin/basalt"))
}

pub(super) fn engine(path: &Path) -> Result<Engine, String> {
    let pack = package(path).ok_or(
        "Incomplete or unrecognized Basalt pack. Check the download and its architecture.",
    )?;
    let binary = binary();
    if !executable(&binary) {
        return Err(
            "Needs Basalt: put its bin folder on PATH or set CONSILIUM_BASALT to the program."
                .into(),
        );
    }
    // An archive that lists its models says which packs it was built for.
    let models = binary
        .canonicalize()
        .ok()
        .and_then(|p| std::fs::read_to_string(p.parent()?.join("../models.inc")).ok());
    if models.is_some_and(|m| {
        !m.lines()
            .any(|s| s == format!("BASALT_BUILT_MODEL({})", pack.arch))
    }) {
        return Err(format!(
            "This Basalt build does not include {}.",
            pack.family
        ));
    }
    let mut command = vec![
        binary.display().to_string(),
        "serve".into(),
        "{model}".into(),
        "--alias".into(),
        file_name(path),
    ];
    // Use the engine's live RAM/VRAM planner, including its desktop and
    // allocation reserves. Giving a resident-budget would disable auto sizing.
    let args = match pack.arch.as_str() {
        "qwen4exp" => "--kv int8 --ple-io direct",
        // Basalt's documented single-card STQ profile. No vision
        // encoder is needed for the local text route.
        "museglimmer" => "--kv int8 --spec 16 --vram-reserve-mib 300",
        "inkling2" => "--kv fp8",
        // Leave the desktop reserve when staging a disk-backed expert tier.
        // A cold prompt can need over 60s between heartbeats on NTFS.
        // Keep the server watchdog in line with the client's idle timeout.
        "mistral5" => "--ram-reserve-mib 4096 --stall-seconds 900",
        "qwen35" => "--kv int8 --spec 0",
        _ => "",
    };
    command.extend(
        "--host 127.0.0.1 --port {port} --gpu 0 --fit-max-tokens --max-context {context}"
            .split_whitespace()
            .chain(args.split_whitespace())
            .map(str::to_owned),
    );
    Ok(Engine {
        name: "Basalt".into(),
        command,
        formats: vec!["basalt".into()],
    })
}

// Long Qwen4 conversations can stream KV to private scratch. The resident
// ring is a placement choice, not the limit on accepted input.
pub(super) fn configure_window(engine: &mut Engine, path: &Path, context: u32) {
    if context > 65536 && package(path).is_some_and(|p| p.arch == "qwen4exp") {
        let dir = super::state_dir().join("basalt-kv");
        engine.command.extend(
            "--kv-resident 65536 --max-running 1 --conversation-cache-mib 0 --kv-disk"
                .split_whitespace()
                .map(str::to_owned),
        );
        engine.command.push(dir.display().to_string());
    }
}
