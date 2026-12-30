//! Gives the Windows program its icon and version details. The linker takes a
//! compiled resource file as it is, so this writes one: the icon's pictures
//! (RT_ICON), the list that groups them (RT_GROUP_ICON) and RT_VERSION.

use std::{env, fs, path::Path};

fn main() {
    let icon = "../icons/cluster/consilium.ico";
    println!("cargo::rerun-if-changed={icon}");
    println!("cargo::rerun-if-changed=build.rs");
    if env::var("CARGO_CFG_TARGET_ENV").as_deref() != Ok("msvc") {
        return;
    }
    let ico = fs::read(icon).expect("the icon");
    let version = env::var("CARGO_PKG_VERSION").unwrap();
    let mut res = Vec::new();
    // An empty entry marks the file as 32-bit resources.
    entry(&mut res, 0, 0, &[]);
    let word = |at: usize| u16::from_le_bytes([ico[at], ico[at + 1]]);
    let long = |at: usize| u32::from_le_bytes(ico[at..at + 4].try_into().unwrap()) as usize;
    let count = usize::from(word(4));
    let mut group = ico[..6].to_vec();
    for i in 0..count {
        let row = 6 + i * 16;
        let (size, offset) = (long(row + 8), long(row + 12));
        let id = (i + 1) as u16;
        entry(&mut res, 3, id, &ico[offset..offset + size]);
        group.extend_from_slice(&ico[row..row + 12]);
        group.extend_from_slice(&id.to_le_bytes());
    }
    entry(&mut res, 14, 1, &group);
    entry(&mut res, 16, 1, &version_info(&version));
    let out = Path::new(&env::var("OUT_DIR").unwrap()).join("consilium.res");
    fs::write(&out, res).expect("the resource file");
    println!("cargo::rustc-link-arg-bins={}", out.display());
}

fn entry(res: &mut Vec<u8>, kind: u16, id: u16, data: &[u8]) {
    res.extend_from_slice(&(data.len() as u32).to_le_bytes());
    res.extend_from_slice(&32u32.to_le_bytes());
    for n in [0xffff, kind, 0xffff, id] {
        res.extend_from_slice(&n.to_le_bytes());
    }
    res.extend_from_slice(&0u32.to_le_bytes()); // data version
    let (flags, language) = if kind == 0 {
        (0u16, 0u16)
    } else {
        (0x1030, 0x409)
    };
    res.extend_from_slice(&flags.to_le_bytes());
    res.extend_from_slice(&language.to_le_bytes());
    res.extend_from_slice(&[0; 8]); // version, characteristics
    res.extend_from_slice(data);
    pad(res);
}

fn pad(b: &mut Vec<u8>) {
    b.resize(b.len().next_multiple_of(4), 0);
}

fn wide(s: &str) -> Vec<u8> {
    s.encode_utf16()
        .chain([0])
        .flat_map(u16::to_le_bytes)
        .collect()
}

/// One node of a version resource: lengths, name, value, then its children.
fn node(key: &str, text: bool, value: &[u8], children: &[Vec<u8>]) -> Vec<u8> {
    let units = if text { value.len() / 2 } else { value.len() };
    let mut b = vec![0, 0];
    b.extend_from_slice(&(units as u16).to_le_bytes());
    b.extend_from_slice(&u16::from(text).to_le_bytes());
    b.extend_from_slice(&wide(key));
    pad(&mut b);
    b.extend_from_slice(value);
    for child in children {
        pad(&mut b);
        b.extend_from_slice(child);
    }
    let len = b.len() as u16;
    b[..2].copy_from_slice(&len.to_le_bytes());
    b
}

fn version_info(version: &str) -> Vec<u8> {
    let part = |i: usize| -> u32 {
        let n = version.split(['.', '-']).nth(i);
        n.and_then(|n| n.parse().ok()).unwrap_or(0)
    };
    let (high, low) = (part(0) << 16 | part(1), part(2) << 16);
    let fixed: Vec<u8> = [
        0xfeef_04bd,
        0x1_0000,
        high,
        low,
        high,
        low,
        0x3f,
        0,
        0x4_0004,
        1,
        0,
        0,
        0,
    ]
    .into_iter()
    .flat_map(u32::to_le_bytes)
    .collect();
    let strings: Vec<_> = [
        ("CompanyName", "Draconitic Labs"),
        ("FileDescription", "Consilium"),
        ("FileVersion", version),
        ("InternalName", "consilium"),
        ("LegalCopyright", "Apache License 2.0"),
        ("OriginalFilename", "consilium.exe"),
        ("ProductName", "Consilium"),
        ("ProductVersion", version),
    ]
    .iter()
    .map(|(k, v)| node(k, true, &wide(v), &[]))
    .collect();
    let table = node("040904b0", true, &[], &strings);
    let text = node("StringFileInfo", true, &[], &[table]);
    let language = node("Translation", false, &[0x09, 0x04, 0xb0, 0x04], &[]);
    let vars = node("VarFileInfo", true, &[], &[language]);
    node("VS_VERSION_INFO", false, &fixed, &[text, vars])
}
