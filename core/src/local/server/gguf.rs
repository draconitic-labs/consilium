//! Bounded GGUF directory inspection. Never map the payload during discovery.
//! The engine checks the files and binds every tensor at launch.
use super::{split_name, table_for};
use std::collections::{HashMap, HashSet};
use std::fs::{File, Metadata};
use std::io::{BufReader, Read};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

const MAX_HEADER: u64 = 64 << 20;

struct Reader {
    file: BufReader<File>,
    left: u64,
}

impl Reader {
    fn take(&mut self, buf: &mut [u8]) -> Option<()> {
        self.left = self.left.checked_sub(buf.len() as u64)?;
        self.file.read_exact(buf).ok()
    }
    fn int(&mut self, n: usize) -> Option<u64> {
        let mut b = [0; 8];
        self.take(&mut b[..n])?;
        Some(u64::from_le_bytes(b))
    }
    fn skip(&mut self, n: u64) -> Option<()> {
        self.left = self.left.checked_sub(n)?;
        self.file.seek_relative(n as i64).ok()
    }
    fn text(&mut self, max: u64) -> Option<String> {
        let len = self.int(8)?;
        if len > max {
            return None;
        }
        let mut buf = vec![0; len as usize];
        self.take(&mut buf)?;
        String::from_utf8(buf).ok()
    }
}

fn width(kind: u64) -> Option<usize> {
    match kind {
        0 | 1 | 7 => Some(1),
        2 | 3 => Some(2),
        4..=6 => Some(4),
        10..=12 => Some(8),
        _ => None,
    }
}

#[derive(Default)]
struct Header {
    size: u64,
    numbers: HashMap<String, u64>,
    strings: HashMap<String, String>,
    tensors: HashMap<String, ([u64; 4], u32)>,
    unsupported: Option<u32>,
    pooling: bool,
}

impl Header {
    fn number(&self, key: &str) -> u64 {
        self.numbers.get(key).copied().unwrap_or_default()
    }
    fn text(&self, key: &str) -> &str {
        self.strings.get(key).map_or("", String::as_str)
    }
    fn parse(file: File, size: u64) -> Option<Self> {
        let mut r = Reader {
            file: BufReader::with_capacity(64 << 10, file),
            left: MAX_HEADER.min(size),
        };
        let mut magic = [0; 8];
        r.take(&mut magic)?;
        if &magic[..4] != b"GGUF" || !matches!(magic[4..], [2 | 3, 0, 0, 0]) {
            return None;
        }
        let count = r.int(8)?;
        let fields = r.int(8)?;
        if !(1..=32768).contains(&count) || fields > 8192 {
            return None;
        }
        let mut h = Self {
            size,
            ..Self::default()
        };
        let mut keys = HashSet::new();
        for _ in 0..fields {
            let key = r.text(256)?;
            if !keys.insert(key.clone()) {
                return None;
            }
            h.pooling |= key.ends_with(".pooling_type");
            match r.int(4)? {
                8 if matches!(
                    key.as_str(),
                    "general.architecture"
                        | "general.name"
                        | "general.type"
                        | "tokenizer.ggml.pre"
                        | "tokenizer.ggml.model"
                        | "tokenizer.chat_template"
                ) =>
                {
                    let max = if key == "tokenizer.chat_template" {
                        1 << 20
                    } else {
                        1024
                    };
                    h.strings.insert(key, r.text(max)?);
                }
                8 => {
                    let len = r.int(8)?;
                    r.skip(len)?;
                }
                9 => {
                    let kind = r.int(4)?;
                    let n = r.int(8)?;
                    if n > 2_000_000 {
                        return None;
                    }
                    if kind == 8 {
                        for _ in 0..n {
                            let len = r.int(8)?;
                            r.skip(len)?;
                        }
                    } else {
                        r.skip(n * width(kind)? as u64)?;
                    }
                    if matches!(
                        (key.as_str(), kind),
                        ("tokenizer.ggml.tokens" | "tokenizer.ggml.merges", 8)
                            | ("tokenizer.ggml.token_type", 4 | 5)
                    ) {
                        h.numbers.insert(key, n);
                    }
                }
                t => {
                    let value = r.int(width(t)?)?;
                    if matches!(t, 0..=5 | 10 | 11) {
                        h.numbers.insert(key, value);
                    }
                }
            }
        }
        let alignment = h.numbers.get("general.alignment").copied().unwrap_or(32);
        if !alignment.is_power_of_two() || alignment > 65536 {
            return None;
        }
        let mut extents = Vec::new();
        for _ in 0..count {
            let name = r.text(256)?;
            let rank = r.int(4)? as usize;
            if name.is_empty() || !(1..=4).contains(&rank) {
                return None;
            }
            let mut dims = [1; 4];
            for dim in &mut dims[..rank] {
                *dim = r.int(8)?;
                if *dim == 0 {
                    return None;
                }
            }
            let kind = r.int(4)? as u32;
            let offset = r.int(8)?;
            if offset % alignment != 0 || h.tensors.insert(name, (dims, kind)).is_some() {
                return None;
            }
            let (block, bytes) = match kind {
                0 => (1, 4),
                1 | 30 => (1, 2),
                2 => (32, 18),
                6 => (32, 22),
                8 => (32, 34),
                12 => (256, 144),
                13 => (256, 176),
                14 => (256, 210),
                21 => (256, 110),
                23 => (256, 136),
                39 => (32, 17),
                // Keep an unsupported format selectable for its explanation.
                _ => {
                    h.unsupported = Some(kind);
                    extents.push((offset, offset.checked_add(1)?));
                    continue;
                }
            };
            if dims[0] % block != 0 {
                return None;
            }
            let elements = dims.into_iter().try_fold(1u64, u64::checked_mul)?;
            extents.push((
                offset,
                offset.checked_add((elements / block).checked_mul(bytes)?)?,
            ));
        }
        let start = (MAX_HEADER.min(size) - r.left).next_multiple_of(alignment);
        let payload = size.checked_sub(start)?;
        extents.sort_unstable();
        if extents.last()?.1 > payload || extents.windows(2).any(|w| w[0].1 > w[1].0) {
            return None;
        }
        Some(h)
    }
}

// The same file is consulted for discovery, the picker, tool support and
// launch. A replacement (even with identical length and mtime) invalidates it.
#[derive(PartialEq)]
pub(super) struct Stamp {
    len: u64,
    modified: std::time::SystemTime,
    #[cfg(unix)]
    identity: (u64, u64, i64, i64),
}
pub(super) fn stamp(m: Metadata) -> Option<Stamp> {
    #[cfg(unix)]
    use std::os::unix::fs::MetadataExt;
    m.is_file().then_some(Stamp {
        len: m.len(),
        modified: m.modified().ok()?,
        #[cfg(unix)]
        identity: (m.dev(), m.ino(), m.ctime(), m.ctime_nsec()),
    })
}
fn header(path: &Path) -> Option<Arc<Header>> {
    type Entries = HashMap<PathBuf, (Stamp, Arc<Header>)>;
    static CACHE: OnceLock<Mutex<Entries>> = OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    let before = stamp(path.metadata().ok()?)?;
    if let Some((s, h)) = cache.lock().ok()?.get(path) {
        if s == &before {
            return Some(h.clone());
        }
    }
    let file = File::open(path).ok()?;
    if stamp(file.metadata().ok()?)? != before {
        return None;
    }
    let h = Arc::new(Header::parse(file, before.len)?);
    if stamp(path.metadata().ok()?)? != before {
        return None;
    }
    let mut entries = cache.lock().ok()?;
    if entries.len() >= 128 {
        entries.clear();
    }
    if h.tensors.len() <= 4096 && h.text("tokenizer.chat_template").len() <= 65536 {
        entries.insert(path.to_owned(), (before, h.clone()));
    }
    Some(h)
}

pub(super) struct Package {
    pub arch: String,
    pub name: String,
    pub width: u64,
    pub context: u64,
    pub format: Option<u64>,
    pub table: Option<&'static str>,
    pub parts: usize,
    pub bytes: u64,
    /// Why no engine can chat with it.
    pub blocked: Option<String>,
    /// Why Draconitic in particular cannot run it.
    pub native: Option<String>,
}

impl Package {
    /// The name a model profile is chosen by. An architecture without a
    /// profile of its own may still be recognized by its file name.
    pub fn profile<'a>(&'a self, file: &'a str) -> &'a str {
        match (self.arch.as_str(), self.width) {
            ("qwen4exp", _) => "qwen4",
            ("qwen35", 5120) => "qwen38",
            (
                "qwen3" | "qwen35" | "nemochonk" | "muse-glimmer" | "inkling2_loop" | "gemma4"
                | "minicpm5_moe",
                _,
            ) => &self.arch,
            _ => file,
        }
    }
}

pub(super) fn package(path: &Path) -> Option<Package> {
    let first = header(path)?;
    let arch = first.text("general.architecture");
    if matches!(arch, "" | "clip" | "llava" | "whisper")
        || matches!(
            first.text("general.type"),
            "adapter" | "projector" | "imatrix"
        )
        || first.number("split.no") != 0
    {
        return None;
    }
    let mut parts = vec![first.clone()];
    let count = first.number("split.count").max(1);
    if let Some((stem, number, total)) = split_name(path.file_stem()?.to_str()?) {
        if number != 1 || !(1..=64).contains(&total) || count != u64::from(total) {
            return None;
        }
        for i in 2..=total {
            let sibling = if arch == "qwen4exp" && total == 2 {
                table_for(path, stem)?
            } else {
                path.with_file_name(format!(
                    "{stem}-{i:05}-of-{total:05}.{}",
                    path.extension()?.to_str()?
                ))
            };
            parts.push(header(&sibling)?);
        }
    } else if count != 1 {
        return None;
    }
    let bytes = parts.iter().try_fold(0u64, |n, p| n.checked_add(p.size))?;
    let num = |key: &str| first.number(&format!("{arch}.{key}"));
    let width = num("embedding_length");
    let layers = num("block_count");
    let vocab = first.number("tokenizer.ggml.tokens");
    let table = parts
        .get(1)
        .and_then(|h| h.tensors.get("per_layer_token_embd.weight"))
        .and_then(|(dims, k)| match (dims, k) {
            ([128, 160_003_584, 1, 1], 8) => Some("Q8_0"),
            ([128, 160_003_584, 1, 1], 30) => Some("BF16"),
            _ => None,
        });
    let mut result = Package {
        arch: arch.to_owned(),
        name: first.text("general.name").to_owned(),
        width,
        context: num("context_length"),
        format: first.numbers.get("general.file_type").copied(),
        table,
        parts: parts.len(),
        bytes,
        blocked: None,
        native: None,
    };
    // True of every engine.
    let chat = || -> Result<(), String> {
        if first.pooling || result.name.to_ascii_lowercase().contains("embedding") {
            return Err(
                "Embedding model · for vector search only. Choose a chat model to send messages."
                    .into(),
            );
        }
        if !matches!(first.text("general.type"), "" | "model") {
            return Err("This package is not a standalone chat model.".into());
        }
        if count > 1 {
            let n = parts.iter().map(|p| p.tensors.len() as u64).sum::<u64>();
            let mut names = HashSet::new();
            for (i, h) in parts.iter().enumerate() {
                // A separately published BF16 token table has its own split
                // metadata. Its name and layout still bind.
                let separate = arch == "qwen4exp"
                    && i == 1
                    && table == Some("BF16")
                    && h.number("split.count") == 1
                    && h.number("split.no") == 0;
                if !(separate
                    || (h.number("split.no") == i as u64
                        && h.number("split.count") == count
                        && h.number("split.tensors.count") == n))
                    || h.tensors.keys().any(|name| !names.insert(name))
                {
                    return Err(
                        "Mismatched shards. Keep all parts of the same release together.".into(),
                    );
                }
            }
        }
        Ok(())
    };
    // Draconitic binds exact layouts only.
    let native = || -> Result<(), String> {
        if let Some(k) = parts.iter().find_map(|p| p.unsupported) {
            return Err(format!(
                "Draconitic needs support for GGUF tensor type {k} in this {arch} package."
            ));
        }
        let (pre, marker) = match arch {
            "qwen3" => ("qwen2", "<|im_start|>"),
            "qwen35" => ("qwen35", "<|im_start|>"),
            "qwen4exp" => ("qwen4", "<|im_start|>"),
            "nemochonk" => ("tekken-num3", "[INST]"),
            "muse-glimmer" => ("llama4", "<|message|>"),
            "inkling2_loop" => ("inkling2", "<|message_model|>"),
            "gemma4" => ("", "<|turn>"),
            "minicpm5_moe" => ("minicpm5", "<|im_start|>"),
            _ => {
                return Err(format!(
                    "Draconitic needs a decoder for the {arch} architecture."
                ))
            }
        };
        if !first.text("tokenizer.chat_template").contains(marker) {
            return Err(format!(
                "No compatible {arch} chat template. Choose a chat or instruct release."
            ));
        }
        let tokenizer = if arch == "gemma4" { "gemma4" } else { "gpt2" };
        if first.text("tokenizer.ggml.model") != tokenizer
            || first.text("tokenizer.ggml.pre") != pre
            || vocab == 0
            || first.number("tokenizer.ggml.token_type") != vocab
            || first.number("tokenizer.ggml.merges") == 0
            || first
                .numbers
                .get("tokenizer.ggml.eos_token_id")
                .is_none_or(|&v| v >= vocab)
        {
            return Err(format!("Incompatible {arch} tokenizer. A complete {tokenizer} vocabulary and chat controls are required."));
        }
        if !matches!(arch, "qwen4exp" | "nemochonk") && first.numbers.contains_key("split.count") {
            return Err(format!(
                "Choose a single-file {arch} release for Draconitic."
            ));
        }
        if first
            .numbers
            .get("general.quantization_version")
            .is_some_and(|&v| v != 2)
        {
            return Err(format!(
                "This {arch} quantization version needs a newer reader."
            ));
        }
        let n = parts.iter().map(|p| p.tensors.len() as u64).sum::<u64>();
        let has = |name: &str, d: [u64; 4]| {
            parts
                .iter()
                .any(|h| h.tensors.get(name).is_some_and(|t| t.0 == d))
        };
        let rows = if arch == "inkling2_loop" {
            201024
        } else {
            vocab
        };
        if arch == "qwen4exp"
            && (table.is_none() || parts[0].tensors.len() != 911 || parts[1].tensors.len() != 1)
        {
            return Err(
                "Qwen4 requires a matching Q8_0 or BF16 token table with the supported body."
                    .into(),
            );
        }
        // The reader can recognize more encodings than each expert kernel can execute.
        let banks = |expected, up: &[u32], down: &[u32]| {
            let mut seen = 0;
            for (key, (_, kind)) in parts.iter().flat_map(|p| &p.tensors) {
                if !key.ends_with("_exps.weight") {
                    continue;
                }
                let allowed = if key.ends_with(".ffn_down_exps.weight") {
                    down
                } else {
                    up
                };
                if !allowed.contains(kind) {
                    return false;
                }
                seen += 1;
            }
            seen == expected
        };
        let compatible = match (arch, layers, width, vocab, n) {
            ("qwen3", 1..=1024, 1.., _, _) => {
                let heads = num("attention.head_count");
                let kv = num("attention.head_count_kv");
                let d = num("attention.key_length");
                let d = if d == 0 {
                    width.checked_div(heads).unwrap_or(0)
                } else {
                    d
                };
                kv > 0
                    && heads > 0
                    && heads % kv == 0
                    && d > 0
                    && d % 2 == 0
                    && num("feed_forward_length") > 0
                    && (n == 11 * layers + 2 || n == 11 * layers + 3)
                    && has(
                        "blk.0.attn_q.weight",
                        [width, heads.saturating_mul(d), 1, 1],
                    )
            }
            ("qwen35", 32, 2560, 248320, 834) => has("blk.0.ssm_conv1d.weight", [4, 8192, 1, 1]),
            ("qwen35", 65, 5120, 248320, 866) => has("blk.0.ssm_conv1d.weight", [4, 10240, 1, 1]),
            ("qwen4exp", 41, 2048, 248320, 912) => {
                has("blk.0.ffn_down_exps.weight", [512, 2048, 256, 1])
            }
            ("gemma4", 42, 2560, 262144, 720) => has("blk.0.attn_q.weight", [2560, 2048, 1, 1]),
            ("minicpm5_moe", 28, 2048, 130560, 418) => {
                has("blk.3.ffn_up_exps.weight", [2048, 512, 160, 1])
                    && banks(27 * 3, &[8, 12, 13, 14], &[8, 12, 13, 14])
            }
            ("muse-glimmer", 52, 6656, 202048, 731) => {
                has("blk.0.attn_gate.weight", [6656, 4096, 1, 1])
            }
            ("inkling2_loop", 24, 2304, 200058, 704) => {
                has("blk.0.ffn_gate_up_exps.weight", [2304, 2304, 128, 1])
                    && banks(24 * 2, &[8, 12], &[6, 8])
            }
            ("nemochonk", 40, 3072, 262144, 1048) => {
                count == 2
                    && num("attention.indexer.top_k") == 2048
                    && banks(28 * 2, &[39], &[39])
                    && has("blk.3.ffn_up_exps.weight", [768, 4096, 512, 1])
            }
            ("nemochonk", 52, 5632, 262144, 1348) => {
                count == 6
                    && num("attention.indexer.top_k") == 2048
                    && banks(36 * 2, &[39], &[39])
                    && has("blk.3.ffn_up_exps.weight", [1536, 7168, 512, 1])
            }
            _ => false,
        };
        let tied = arch == "gemma4"
            || arch == "qwen35" && width == 2560
            || arch == "qwen3" && n == 11u64.saturating_mul(layers).saturating_add(2);
        if !compatible
            || result.context == 0
            || !has("token_embd.weight", [width, rows, 1, 1])
            || (!tied && !has("output.weight", [width, rows, 1, 1]))
            || (arch != "qwen4exp" && !has("output_norm.weight", [width, 1, 1, 1]))
        {
            return Err(format!("Draconitic does not support this {arch} tensor layout ({layers} layers, width {width})."));
        }
        Ok(())
    };
    result.blocked = chat().err();
    result.native = native().err();
    Some(result)
}
