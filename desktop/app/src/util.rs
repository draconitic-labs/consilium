//! Small things the app needs that wisp and std do not have.

use crate::app::{Attachment, Msg};
use crate::backend::{RequestEvent, StreamEvent, WindowEvent};
use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use wisp::Proxy;

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// A random version-4 style id for chats and requests.
pub fn uuid() -> String {
    static N: AtomicU64 = AtomicU64::new(0);
    let state = RandomState::new();
    let mut a = state.build_hasher();
    a.write_u64(N.fetch_add(1, Ordering::Relaxed));
    a.write_u128(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0),
    );
    let x = a.finish();
    let mut b = state.build_hasher();
    b.write_u64(x ^ 0x9e37_79b9_7f4a_7c15);
    let y = b.finish();
    format!(
        "{:08x}-{:04x}-4{:03x}-{:04x}-{:012x}",
        x >> 32,
        (x >> 16) & 0xffff,
        x & 0xfff,
        (y >> 48) & 0x3fff | 0x8000,
        y & 0xffff_ffff_ffff
    )
}

/// Streamed events come in small pieces; batch them for about 25 ms so the
/// window rebuilds a few dozen times a second, not once per token.
pub fn forward_events(rx: Receiver<WindowEvent>, proxy: Proxy<Msg>) {
    while let Some(batch) = next_batch(&rx) {
        proxy.send(Msg::Events(batch));
    }
}

fn next_batch(rx: &Receiver<WindowEvent>) -> Option<Vec<WindowEvent>> {
    let mut batch = vec![rx.recv().ok()?];
    let until = Instant::now() + Duration::from_millis(25);
    // A zero-time receive still succeeds while the queue stays full. Yield
    // to the window at the deadline or after a burst of very small deltas.
    while batch.len() < 256
        && matches!(
            batch.last(),
            Some(WindowEvent::Reply(RequestEvent::Chat {
                event: StreamEvent::Token(_) | StreamEvent::Thought(_),
                ..
            }))
        )
    {
        let wait = until.checked_duration_since(Instant::now());
        let Some(event) = wait.and_then(|t| rx.recv_timeout(t).ok()) else {
            break;
        };
        batch.push(event);
    }
    Some(batch)
}

/// Grok's headless agent sometimes opens a chat reply with a line about
/// checking the workspace. Up to two such leading lines are dropped, as the
/// old window did; when nothing else is left the reply stays as written.
pub fn strip_preamble(text: &str) -> String {
    const VERBS: [&str; 11] = [
        "checking",
        "inspecting",
        "picking up",
        "continuing",
        "auditing",
        "verifying",
        "scanning",
        "reviewing",
        "looking at",
        "looking into",
        "let me",
    ];
    const NOUNS: [&str; 10] = [
        "workspace",
        "recent",
        "terminal",
        "project",
        "in progress",
        "working on",
        "left off",
        "continu",
        "context",
        "state",
    ];
    let is_preamble = |line: &str| {
        let l = line.trim().to_lowercase();
        l.is_empty()
            || (VERBS
                .iter()
                .any(|v| l.starts_with(v) && !l[v.len()..].starts_with(char::is_alphanumeric))
                && NOUNS.iter().any(|n| l.contains(n)))
    };
    let lines: Vec<&str> = text.split('\n').collect();
    let mut start = 0;
    while start < lines.len() && start < 2 && is_preamble(lines[start]) {
        start += 1;
    }
    let rest = lines[start..].join("\n").trim().to_string();
    if rest.is_empty() {
        text.to_string()
    } else {
        rest
    }
}

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub fn base64(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let n = (c[0] as u32) << 16
            | (*c.get(1).unwrap_or(&0) as u32) << 8
            | *c.get(2).unwrap_or(&0) as u32;
        out.push(B64[(n >> 18) as usize & 63] as char);
        out.push(B64[(n >> 12) as usize & 63] as char);
        out.push(if c.len() > 1 {
            B64[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if c.len() > 2 {
            B64[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

const MAX_FILES: usize = 12;
const MAX_TOTAL: u64 = 24 * 1024 * 1024;
const MAX_IMAGE: u64 = 20 * 1024 * 1024;
const MAX_TEXT: u64 = 512 * 1024;

/// The long document worker measures encoded requests against its own
/// byte ceiling, including templates, instructions, escaping and history.
pub fn read_attachments(
    paths: Vec<PathBuf>,
    have: usize,
    mut bytes: u64,
    document: bool,
) -> Vec<Result<Attachment, String>> {
    let mut out = Vec::new();
    let mut count = have;
    for p in paths {
        let name = p
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| p.display().to_string());
        let r = (|| {
            if count >= MAX_FILES {
                return Err(format!(
                    "{name}: one message takes at most {MAX_FILES} files."
                ));
            }
            let size = std::fs::metadata(&p)
                .map_err(|e| format!("{name}: {e}"))?
                .len();
            if bytes + size > MAX_TOTAL {
                return Err(format!(
                    "{name}: files on one message may be at most 24 MB together."
                ));
            }
            let ext = p
                .extension()
                .map(|e| e.to_string_lossy().to_lowercase())
                .unwrap_or_default();
            let mime = match ext.as_str() {
                "png" => Some("image/png"),
                "jpg" | "jpeg" => Some("image/jpeg"),
                "webp" => Some("image/webp"),
                "gif" => Some("image/gif"),
                _ => None,
            };
            if let Some(mime) = mime {
                if size > MAX_IMAGE {
                    return Err(format!("{name}: images may be at most 20 MB."));
                }
                let data = read_at_most(&p, size).map_err(|e| format!("{name}: {e}"))?;
                return Ok(Attachment {
                    kind: "image".into(),
                    name: name.clone(),
                    mime: mime.into(),
                    size,
                    data: base64(&data),
                });
            }
            let max_text = if document { 4 * 1024 * 1024 } else { MAX_TEXT };
            if size > max_text {
                return Err(format!(
                    "{name}: text files may be at most {} KiB.",
                    max_text / 1024
                ));
            }
            let data = read_at_most(&p, size).map_err(|e| format!("{name}: {e}"))?;
            let text = String::from_utf8(data)
                .map_err(|_| format!("{name} is neither text nor an image Consilium can send."))?;
            Ok(Attachment {
                kind: "text".into(),
                name: name.clone(),
                mime: "text/plain".into(),
                size,
                data: text,
            })
        })();
        if let Ok(a) = &r {
            count += 1;
            bytes += a.size;
        }
        out.push(r);
    }
    out
}

/// How long ago, as the old list said it: now, 5m, 3h, 2d.
pub fn rel_time(ms: u64) -> String {
    let d = now_ms().saturating_sub(ms);
    match d {
        _ if d < 60_000 => "now".into(),
        _ if d < 3_600_000 => format!("{}m", d / 60_000),
        _ if d < 86_400_000 => format!("{}h", d / 3_600_000),
        _ => format!("{}d", d / 86_400_000),
    }
}

/// Which group a chat's time falls in, by the local calendar day.
pub fn day_group(ms: u64, utc_offset_s: i64) -> &'static str {
    let day = |t: u64| (t as i64 / 1000 + utc_offset_s).div_euclid(86_400);
    let ago = day(now_ms()) - day(ms);
    match ago {
        ..=0 => "Today",
        1 => "Yesterday",
        2..=6 => "Previous 7 days",
        7..=29 => "Previous 30 days",
        _ => "Older",
    }
}

/// The local time zone's offset from UTC, in seconds, as `date` reports it.
pub fn utc_offset() -> i64 {
    let out = std::process::Command::new("date").arg("+%z").output();
    let s = out
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default();
    if s.len() != 5 {
        return 0;
    }
    let sign = if s.starts_with('-') { -1 } else { 1 };
    let h: i64 = s[1..3].parse().unwrap_or(0);
    let m: i64 = s[3..5].parse().unwrap_or(0);
    sign * (h * 3600 + m * 60)
}

/// The desktop's "reduce motion": KDE's animation speed at zero, or GNOME's
/// animations turned off.
pub fn motion_reduced() -> bool {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default();
    let kde = std::fs::read_to_string(home.join(".config/kdeglobals")).unwrap_or_default();
    let kde_off = kde
        .lines()
        .any(|l| l.trim().replace(' ', "") == "AnimationDurationFactor=0");
    let gnome_off = std::process::Command::new("gsettings")
        .args(["get", "org.gnome.desktop.interface", "enable-animations"])
        .output()
        .ok()
        .is_some_and(|o| String::from_utf8_lossy(&o.stdout).trim() == "false");
    kde_off || gnome_off
}

/// A path with the home folder written as `~`.
pub fn short_path(p: &str) -> String {
    match std::env::var("HOME") {
        Ok(h) if !h.is_empty() && p.starts_with(&h) => format!("~{}", &p[h.len()..]),
        _ => p.to_string(),
    }
}

/// Reads a file that was checked to be under `limit`, and refuses it if it
/// grew past that since.
fn read_at_most(path: &std::path::Path, limit: u64) -> std::io::Result<Vec<u8>> {
    use std::io::Read;
    let mut data = Vec::new();
    std::fs::File::open(path)?
        .take(limit + 1)
        .read_to_end(&mut data)?;
    if data.len() as u64 > limit {
        return Err(std::io::Error::other("the file grew past the size limit"));
    }
    Ok(data)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queued_bursts_yield_before_a_terminal_event_without_losing_tokens() {
        let (tx, rx) = std::sync::mpsc::channel();
        for i in 0..500 {
            tx.send(WindowEvent::Reply(RequestEvent::Chat {
                request_id: "a".into(),
                event: StreamEvent::Token(i.to_string()),
            }))
            .unwrap();
        }
        tx.send(WindowEvent::Reply(RequestEvent::Chat {
            request_id: "a".into(),
            event: StreamEvent::Finished,
        }))
        .unwrap();
        drop(tx);
        let batches: Vec<_> = std::iter::from_fn(|| next_batch(&rx)).collect();
        assert!(batches.len() > 1);
        assert_eq!(batches.iter().map(Vec::len).sum::<usize>(), 501);
        assert!(matches!(
            batches.last().unwrap().last(),
            Some(WindowEvent::Reply(RequestEvent::Chat {
                event: StreamEvent::Finished,
                ..
            }))
        ));
    }

    #[test]
    fn base64_matches_known_values() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn preamble_is_dropped_but_never_everything() {
        assert_eq!(
            strip_preamble("Checking the workspace and recent activity.\nHello."),
            "Hello."
        );
        assert_eq!(
            strip_preamble("Checking the workspace state."),
            "Checking the workspace state."
        );
        assert_eq!(
            strip_preamble("Checkingly fine.\nok"),
            "Checkingly fine.\nok"
        );
    }

    #[test]
    fn only_document_profiles_read_large_text_attachments() {
        use std::io::Write;
        let path = std::env::temp_dir().join(format!("{}.txt", uuid()));
        let mut file = std::fs::File::create_new(&path).unwrap();
        let text = " a".repeat(1_001_472);
        file.write_all(text.as_bytes()).unwrap();
        let read = |document| {
            read_attachments(vec![path.clone()], 0, 0, document)
                .pop()
                .unwrap()
        };
        let ordinary = read(false);
        let document = read(true);
        file.set_len(4 * 1024 * 1024 + 1).unwrap();
        let oversized = read(true);
        drop(file);
        std::fs::remove_file(path).unwrap();
        assert!(ordinary.is_err());
        assert_eq!(document.unwrap().data, text);
        assert!(oversized.is_err());
    }

    #[test]
    fn ids_differ() {
        let (a, b) = (uuid(), uuid());
        assert_ne!(a, b);
        assert_eq!(a.len(), 36);
    }

    #[test]
    fn day_groups() {
        let now = now_ms();
        assert_eq!(day_group(now, 0), "Today");
        assert_eq!(day_group(now - 86_400_000, 0), "Yesterday");
        assert_eq!(day_group(now - 3 * 86_400_000, 0), "Previous 7 days");
        assert_eq!(day_group(now - 90 * 86_400_000, 0), "Older");
    }
}
