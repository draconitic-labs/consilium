// Sparse files with real metadata and byte extents. No weight data is read.
use std::{fs::File, io::Write, path::Path};

fn string(b: &mut Vec<u8>, s: &str) {
    b.extend((s.len() as u64).to_le_bytes());
    b.extend(s.as_bytes());
}

pub fn fixture(path: &Path, arch: &str, part: Option<u32>, table_kind: u32) -> u64 {
    let table = part == Some(1);
    let hybrid = arch == "qwen4exp";
    let (layers, width, vocab): (u32, u32, u32) = if hybrid {
        (41, 2048, 248320)
    } else {
        (1, 256, 256)
    };
    let total: u64 = if table {
        1
    } else if hybrid {
        911
    } else {
        13
    };
    let mut meta = Vec::new();
    let mut count = 0u64;
    let mut scalar = |name: &str, n: u32| {
        string(&mut meta, name);
        meta.extend(4u32.to_le_bytes());
        meta.extend(n.to_le_bytes());
        count += 1;
    };
    if let Some(i) = part {
        scalar("split.no", i);
        scalar("split.count", 2);
        scalar("split.tensors.count", 912);
    }
    if !table {
        for (field, n) in [
            ("block_count", layers),
            ("embedding_length", width),
            ("attention.head_count", 2),
            ("attention.head_count_kv", 1),
            ("feed_forward_length", 512),
            ("context_length", 65536),
        ] {
            scalar(&format!("{arch}.{field}"), n);
        }
        scalar("tokenizer.ggml.eos_token_id", 1);
        for (k,v) in [("general.description","A deliberately long metadata prefix to put the architecture outside the first 256 bytes."),("general.type","model"),("general.architecture",arch),("general.name","Qwen3 8B"),("tokenizer.ggml.model","gpt2"),("tokenizer.ggml.pre",if hybrid{"qwen4"}else{"qwen2"}),("tokenizer.chat_template","<|im_start|>assistant\n<think>")]{
            string(&mut meta,k);
            meta.extend(8u32.to_le_bytes());
            string(&mut meta,v);
            count+=1;
        }
        for (k, t, n) in [
            ("tokens", 8u32, vocab),
            ("token_type", 4, vocab),
            ("merges", 8, 1),
        ] {
            string(&mut meta, &format!("tokenizer.ggml.{k}"));
            meta.extend(9u32.to_le_bytes());
            meta.extend(t.to_le_bytes());
            meta.extend((n as u64).to_le_bytes());
            meta.resize(meta.len() + n as usize * t as usize, 0);
            count += 1;
        }
    }
    let mut b = b"GGUF\x03\0\0\0".to_vec();
    b.extend(total.to_le_bytes());
    b.extend(count.to_le_bytes());
    b.extend(meta);
    let mut end = 0u64;
    for i in 0..total {
        let (name, kind, dims) = if table {
            (
                "per_layer_token_embd.weight".to_owned(),
                table_kind,
                vec![128, 160_003_584u64],
            )
        } else {
            match i {
                0 => (
                    "token_embd.weight".to_owned(),
                    8,
                    vec![width as u64, vocab as u64],
                ),
                1 if hybrid => ("output.weight".to_owned(), 8, vec![2048, 248320]),
                2 if hybrid => (
                    "blk.0.ffn_down_exps.weight".to_owned(),
                    8,
                    vec![512, 2048, 256],
                ),
                1 => ("output_norm.weight".to_owned(), 0, vec![256]),
                2 => ("blk.0.attn_q.weight".to_owned(), 0, vec![256, 256]),
                _ => (format!("spare.{i}"), 0, vec![8]),
            }
        };
        string(&mut b, &name);
        b.extend((dims.len() as u32).to_le_bytes());
        for dim in &dims {
            b.extend(dim.to_le_bytes());
        }
        b.extend(kind.to_le_bytes());
        b.extend(end.to_le_bytes());
        let n = dims.iter().product::<u64>();
        end += match kind {
            8 => n / 32 * 34,
            6 => n / 32 * 22,
            30 => n * 2,
            _ => n * 4,
        };
    }
    let size = ((b.len() as u64).next_multiple_of(32) + end).max(64 << 20);
    let mut file = File::create(path).unwrap();
    file.write_all(&b).unwrap();
    file.set_len(size).unwrap();
    size
}
