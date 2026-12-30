//! A dedicated test process keeps launcher configuration local to this check.
#![cfg(unix)]

use grok_chat_core::local::server::Engine;
use std::env;
use std::fs::{self, File};
use std::io::{Seek, SeekFrom, Write};
use std::path::Path;

#[path = "fixtures/gguf.rs"]
mod gguf;
use gguf::fixture;

#[test]
fn each_file_goes_to_an_engine_that_can_run_it() {
    let root =
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("picker {}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    let binary = env::current_exe().unwrap();
    env::set_var("CONSILIUM_DRACONITIC", &binary);
    env::set_var("CONSILIUM_LLAMA_SERVER", &binary);
    for key in [
        "CONSILIUM_LOCAL_ENGINE",
        "CONSILIUM_LOCAL_FORMATS",
        "CONSILIUM_LOCAL_CONTEXT",
        "CONSILIUM_BASALT",
        "CONSILIUM_AMD_EXPERTS",
    ] {
        env::remove_var(key);
    }
    // What Draconitic cannot run goes to llama-server, or nowhere when the
    // file itself is unusable.
    let unsupported = |p: &Path| {
        let engine = Engine::for_file(p);
        assert!(
            engine.is_none_or(|e| e.name == "llama-server"),
            "{}",
            p.display()
        )
    };
    for stem in ["Qwen4-35B-A3B-UD-Q4_K_M", "Qwen4-35B-A3B-Unbound-Q4_K_M"] {
        let body = root.join(format!("{stem}-00001-of-00002.gguf"));
        let table = root.join(format!("{stem}-00002-of-00002.gguf"));
        fixture(&body, "qwen4exp", Some(0), 8);
        unsupported(&body);
        fixture(&table, "qwen4exp", Some(1), 6);
        unsupported(&body);
        let bytes = fixture(&table, "qwen4exp", Some(1), 8);
        File::options()
            .write(true)
            .open(&table)
            .unwrap()
            .set_len(bytes - 1)
            .unwrap();
        unsupported(&body);
        fixture(&table, "qwen4exp", Some(1), 30);
        assert!(Engine::for_file(&body).is_some());
        fixture(&table, "qwen4exp", Some(1), 8);
        unsupported(&table);
        let len = body.metadata().unwrap().len();
        File::options()
            .write(true)
            .open(&body)
            .unwrap()
            .set_len(len - 1)
            .unwrap();
        unsupported(&body);
        fixture(&body, "qwen4exp", Some(0), 8);
        let engine = Engine::for_file(&body).unwrap();
        assert_eq!(engine.name, "Draconitic");
        let argv = engine.argv(&body, 9200);
        assert_eq!(argv[0], binary.to_string_lossy());
        assert_eq!(
            argv[1..],
            [
                "http",
                body.to_str().unwrap(),
                "--port",
                "9200",
                "--hot-prefixes",
                "--plan-positions",
                "65536"
            ]
        );
        env::set_var("CONSILIUM_MODEL_DIRS", &root);
        let local = grok_chat_core::local::LocalBackend::default();
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let list = || {
            rt.block_on(local.models())
                .into_iter()
                .filter(|m| m.id.starts_with("file:"))
                .collect::<Vec<_>>()
        };
        let files = list();
        assert_eq!(files.len(), 2);
        let details = files[0].details().unwrap();
        assert_eq!(details.family, "Qwen4 35B A3B");
        assert_eq!(details.parts, 2);
        assert_eq!(details.location, body.to_string_lossy());
        assert_eq!(files[1].requested_context(65536), 1048576);
        assert!(files[1].details().unwrap().contexts.is_empty());
        let id = details
            .contexts
            .iter()
            .find(|c| c.tokens == 4096)
            .unwrap()
            .id
            .clone();
        local.set_model(Some(id.clone()));
        let restored = list();
        assert_eq!(restored[0].id, id);
        assert_eq!(restored[0].requested_context(65536), 4096);
        assert_eq!(restored[0].details().unwrap().location, details.location);
        let saved_default = format!("file:ctx:65536:{}", body.display());
        local.set_model(Some(saved_default.clone()));
        let restored = list();
        assert_eq!(restored[0].id, saved_default);
        assert_eq!(restored[0].details().unwrap().requested, 65536);
        local.set_model(Some(format!("file:ctx:4095:{}", body.display())));
        assert_ne!(list()[0].id, local.model().unwrap());
        local.set_model(Some(id.clone()));
        env::set_var("CONSILIUM_LOCAL_CONTEXT", "8192");
        assert_ne!(list()[0].id, id);
        assert_eq!(local.model().unwrap(), id);
        env::remove_var("CONSILIUM_LOCAL_CONTEXT");
        env::remove_var("CONSILIUM_MODEL_DIRS");
        env::set_var("CONSILIUM_AMD_EXPERTS", "1");
        let accelerated = Engine::for_file(&body).unwrap().argv(&body, 9200);
        assert!(accelerated.iter().any(|arg| arg == "--amd-experts"));
        assert_eq!(accelerated.last().unwrap(), "65536");
        env::set_var("CONSILIUM_AMD_EXPERTS", "0");
        assert_eq!(Engine::for_file(&body).unwrap().argv(&body, 9200), argv);
        env::remove_var("CONSILIUM_AMD_EXPERTS");
        env::set_var("CONSILIUM_LOCAL_CONTEXT", "8192");
        assert_eq!(engine.argv(&body, 9200).last().unwrap(), "8192");
        env::remove_var("CONSILIUM_LOCAL_CONTEXT");
        env::set_var("CONSILIUM_LOCAL_ENGINE", "custom -m {model}");
        assert_eq!(Engine::for_file(&body).unwrap().name, "custom");
        env::set_var("CONSILIUM_LOCAL_FORMATS", "bin");
        assert!(!Engine::for_file(&body).unwrap().loads(&body));
        env::set_var("CONSILIUM_LOCAL_ENGINE", "'unterminated");
        assert!(Engine::for_file(&body).is_none());
        env::remove_var("CONSILIUM_LOCAL_ENGINE");
        env::remove_var("CONSILIUM_LOCAL_FORMATS");
        env::set_var("CONSILIUM_DRACONITIC", root.join("missing"));
        unsupported(&body);
        env::set_var("CONSILIUM_DRACONITIC", &binary);
        let mut invalid = File::create(&body).unwrap();
        invalid
            .write_all(b"GGUF\x03\0\0\0general.name...qwen4exp")
            .unwrap();
        invalid.set_len(64 << 20).unwrap();
        assert!(Engine::for_file(&body).is_none());
    }
    let ordinary = root.join("example-Q8_0.gguf");
    fixture(&ordinary, "llama", None, 8);
    let engine = Engine::for_file(&ordinary).unwrap();
    assert_eq!(engine.name, "llama-server");
    let argv = engine.argv(&ordinary, 9200);
    assert!(argv
        .windows(2)
        .any(|a| a[0] == "-m" && Path::new(&a[1]) == ordinary));
    assert!(argv.windows(2).any(|a| a == ["--port", "9200"]));
    fs::remove_file(ordinary).unwrap();
    unsupported(&root.join("Qwen3.8-27B.gguf"));
    unsupported(&root.join("Inkling-2-Mini.gguf"));
    unsupported(&root.join("gemma-4-E4B-it-Q4_K_M.gguf"));
    let pack = root.join("Muse-Glimmer-1.5-30B-Unbound-STQ.basalt");
    unsupported(&pack);
    let qwen = root.join("Qwen4-35B-A3B-Unbound-NVFP4-PLE-Q8_0.basalt");
    unsupported(&qwen);
    env::set_var("CONSILIUM_BASALT", &binary);
    // An engine override still requires a valid pack. The architecture
    // comes from the checked section, never from the filename.
    unsupported(&pack);
    unsupported(&qwen);
    fn basalt(path: &Path, arch: &str, width: u32, limit: u32) {
        let meta = serde_json::to_vec(&serde_json::json!({
            "name":"test",
            "gguf_kv":{"general.architecture":arch,format!("{arch}.embedding_length"):width,
            format!("{arch}.context_length"):limit}
        }))
        .unwrap();
        let mut f = File::create(path).unwrap();
        let mut header = [0u8; 320];
        header[..8].copy_from_slice(b"BASALTMF");
        header[8..12].copy_from_slice(&2u32.to_le_bytes());
        header[12..16].copy_from_slice(&2u32.to_le_bytes());
        header[16..24].copy_from_slice(&(64u64 << 20).to_le_bytes());
        header[64..68].copy_from_slice(b"gguf");
        header[128..136].copy_from_slice(&(2u64 << 20).to_le_bytes());
        header[136..144].copy_from_slice(&(2u64 << 20).to_le_bytes());
        header[192..196].copy_from_slice(b"meta");
        header[256..264].copy_from_slice(&(4u64 << 20).to_le_bytes());
        header[264..272].copy_from_slice(&(meta.len() as u64).to_le_bytes());
        let hash = aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, &meta);
        header[272..304].copy_from_slice(hash.as_ref());
        f.write_all(&header).unwrap();
        f.seek(SeekFrom::Start(4 << 20)).unwrap();
        f.write_all(&meta).unwrap();
        f.set_len(64 << 20).unwrap();
    }
    basalt(&pack, "museglimmer", 6656, 1_048_576);
    basalt(&qwen, "qwen4exp", 2048, 1_048_576);
    assert_eq!(Engine::for_file(&pack).unwrap().name, "Basalt");
    let reference = Engine::for_file(&qwen).unwrap().argv(&qwen, 9200);
    assert!(reference
        .windows(2)
        .any(|args| args == ["--ple-io", "direct"]));
    assert!(!reference
        .iter()
        .any(|s| s == "--resident-budget-gib" || s == "--ram-reserve-mib"));
    // The two Qwen sizes share an architecture. Identify the actual
    // package by its checked metadata and offer its full declared window.
    let small = root.join("renamed.basalt");
    basalt(&small, "qwen35", 2560, 262_144);
    let nano = root.join("nano.basalt");
    basalt(&nano, "mistral5", 4096, 1_048_576);
    let unknown = root.join("Qwen3.5-4B.basalt");
    basalt(&unknown, "qwen35", 1234, 262_144);
    unsupported(&unknown);
    env::set_var("CONSILIUM_MODEL_DIRS", &root);
    let backend = grok_chat_core::local::LocalBackend::default();
    let models = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(backend.models());
    env::remove_var("CONSILIUM_MODEL_DIRS");
    for (path, family, initial, capacity) in [
        (&small, "Qwen3.5 4B", 16_384, 262_144),
        (&nano, "Mistral 5 Nano 95B", 65_536, 1_048_576),
    ] {
        let id = format!("file:{}", path.display());
        let model = models.iter().find(|m| m.id == id).unwrap();
        let d = model.details().unwrap();
        assert_eq!(d.runtime, "Basalt");
        assert_eq!(d.family, family);
        assert!(d.tools);
        assert_eq!(d.requested, initial);
        assert_eq!(d.contexts.last().unwrap().tokens, capacity);
        let argv = Engine::for_file(path).unwrap().argv(path, 9200);
        assert!(argv.iter().any(|s| s == "--fit-max-tokens"));
        assert!(!argv.iter().any(|s| s == "--resident-budget-gib"));
    }
    File::options()
        .write(true)
        .open(&qwen)
        .unwrap()
        .set_len(63 << 20)
        .unwrap();
    unsupported(&qwen);
    assert!(!reference.iter().any(|s| s == "--amd-experts"));
    unsupported(&root.join("Muse-Glimmer-1.5-30B-Unbound-IQ3_M.gguf"));
    fs::remove_dir_all(root).unwrap();
}
