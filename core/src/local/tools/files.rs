//! Bounded text pages and request-local evidence for safe file changes.
mod change;

use std::collections::{BTreeSet, HashMap};
use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::Value;
use tokio_util::sync::CancellationToken;

use super::{LIST_MAX_ENTRIES, OUTPUT_BYTES, READ_DEFAULT_LINES, READ_MAX_LINES, STOPPED};

#[derive(Default)]
pub(super) struct Files {
    pub(super) host: bool,
    views: HashMap<PathBuf, View>,
}

struct View {
    metadata: Metadata,
    // Only contiguous pages from the beginning count towards a whole-file read.
    seen: u64,
}

fn same_version(a: &Metadata, b: &Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if (a.dev(), a.ino(), a.ctime(), a.ctime_nsec())
            != (b.dev(), b.ino(), b.ctime(), b.ctime_nsec())
        {
            return false;
        }
    }
    a.len() == b.len() && a.modified().is_ok_and(|t| b.modified().ok() == Some(t))
}

/// File times advance in steps of up to 16 ms. Contents read after a step has
/// passed belong to this time, and the next change is sure to get another one.
fn settle(metadata: &Metadata) {
    const STEP: Duration = Duration::from_millis(20);
    let age = metadata.modified().ok().and_then(|t| t.elapsed().ok());
    if let Some(rest) = age.and_then(|age| STEP.checked_sub(age)) {
        std::thread::sleep(rest);
    }
}

fn check(cancel: &CancellationToken) -> io::Result<()> {
    if cancel.is_cancelled() {
        return Err(io::Error::other(STOPPED));
    }
    Ok(())
}

fn regular(path: &Path) -> io::Result<File> {
    let invalid = || io::Error::other("Expected a regular file. Use list_dir for a directory.");
    if !path.metadata()?.is_file() {
        return Err(invalid());
    }
    let mut open = OpenOptions::new();
    open.read(true);
    #[cfg(unix)]
    {
        // A FIFO swapped in after the metadata check must not pin a worker.
        use std::os::unix::fs::OpenOptionsExt;
        open.custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW);
    }
    let file = open.open(path)?;
    if !file.metadata()?.is_file() {
        return Err(invalid());
    }
    Ok(file)
}

impl Files {
    pub(super) fn run(
        &mut self,
        name: &str,
        path: &Path,
        args: &Value,
        cancel: &CancellationToken,
    ) -> io::Result<String> {
        check(cancel)?;
        match name {
            "read_file" => self.read(&super::canonical(path)?, args, cancel),
            "list_dir" => list(path, args["after"].as_str().unwrap_or(""), cancel),
            "edit_file" | "write_file" => self.change(name, path, args, cancel),
            _ => unreachable!("file operation was selected by Workspace"),
        }
    }

    fn read(
        &mut self,
        path: &Path,
        args: &Value,
        cancel: &CancellationToken,
    ) -> io::Result<String> {
        let file = regular(path)?;
        let metadata = file.metadata()?;
        settle(&metadata);
        let mut reader = BufReader::new(file);
        let offset = args["offset"].as_u64().unwrap_or(1);
        let byte = args["byte_offset"].as_u64();
        let limit = args["limit"]
            .as_u64()
            .unwrap_or(READ_DEFAULT_LINES as u64)
            .clamp(1, READ_MAX_LINES as u64);
        let start = if let Some(byte) = byte {
            reader.seek(SeekFrom::Start(byte))?
        } else {
            skip_lines(&mut reader, offset, cancel)?
        };
        check(cancel)?;
        let mut window = Vec::with_capacity(OUTPUT_BYTES + 1);
        reader
            .take((OUTPUT_BYTES + 1) as u64)
            .read_to_end(&mut window)?;
        if window.is_empty() && (start > 0 || offset > 1) {
            return Err(io::Error::other(if byte.is_some() {
                format!(
                    "byte_offset is past the end of this {}-byte file.",
                    metadata.len()
                )
            } else {
                format!("File has only {} lines.", offset - 1)
            }));
        }
        if window.contains(&0) {
            return Err(io::Error::other(
                "Binary file. read_file accepts UTF-8 text.",
            ));
        }
        let more = window.len() > OUTPUT_BYTES;
        let text = match std::str::from_utf8(&window) {
            Ok(text) => text,
            Err(e) if more && e.error_len().is_none() => {
                std::str::from_utf8(&window[..e.valid_up_to()]).unwrap()
            }
            Err(e) => {
                return Err(io::Error::other(format!(
                    "Invalid UTF-8 at byte {}. Use the exact byte_offset from the previous page.",
                    start + e.valid_up_to() as u64
                )))
            }
        };

        let mut out = String::new();
        let mut consumed = 0;
        let mut next_line = offset;
        let mut use_bytes = byte.is_some();
        for raw in text.split_inclusive('\n').take(limit as usize) {
            let label = if byte.is_some() {
                format!("byte {}\t", start + consumed as u64)
            } else {
                format!("{next_line}\t")
            };
            let line = raw
                .strip_suffix("\r\n")
                .or_else(|| raw.strip_suffix('\n'))
                .unwrap_or(raw);
            if (more && !raw.ends_with('\n'))
                || out.len() + label.len() + line.len() + 1 > OUTPUT_BYTES
            {
                if out.is_empty() {
                    let cut = line.floor_char_boundary(OUTPUT_BYTES - label.len() - 1);
                    out.push_str(&label);
                    out.push_str(&line[..cut]);
                    out.push('\n');
                    consumed = cut;
                    use_bytes = true;
                }
                break;
            }
            out.push_str(&label);
            out.push_str(line);
            if raw.ends_with('\n') {
                out.push('\n');
            }
            consumed += raw.len();
            next_line += 1;
        }
        let end = start + consumed as u64;
        if consumed < window.len() {
            let cursor = if use_bytes {
                format!("byte_offset={end}")
            } else {
                format!("offset={next_line}")
            };
            out.push_str(&format!("… Continue read_file with {cursor}."));
        }
        if window.is_empty() {
            out.push_str("Empty file.");
        }
        if text.contains("\r\n") {
            out.push_str("\n[CRLF present. Use \\r\\n for these line breaks in edit_file.]");
        }
        if !same_version(&metadata, &path.metadata()?) {
            return Err(io::Error::other(
                "Changed while reading. Use read_file again.",
            ));
        }
        let prior = self
            .views
            .get(path)
            .filter(|v| same_version(&metadata, &v.metadata))
            .map_or(0, |v| v.seen);
        let seen = if start <= prior {
            prior.max(end)
        } else {
            prior
        };
        self.views.insert(path.to_owned(), View { metadata, seen });
        Ok(out)
    }
}

fn skip_lines(
    reader: &mut impl BufRead,
    offset: u64,
    cancel: &CancellationToken,
) -> io::Result<u64> {
    let mut line = 1;
    let mut bytes = 0;
    let mut partial = false;
    while line < offset {
        check(cancel)?;
        let chunk = reader.fill_buf()?;
        if chunk.is_empty() {
            let count = line - 1 + u64::from(partial);
            return Err(io::Error::other(format!("File has only {count} lines.")));
        }
        let mut n = chunk.len();
        for (i, &b) in chunk.iter().enumerate() {
            if b == b'\n' {
                line += 1;
                if line == offset {
                    n = i + 1;
                    break;
                }
            }
        }
        partial = chunk[n - 1] != b'\n';
        reader.consume(n);
        bytes += n as u64;
    }
    Ok(bytes)
}

fn list(path: &Path, after: &str, cancel: &CancellationToken) -> io::Result<String> {
    // Keep only the next page, even in a directory with millions of entries.
    let mut names = BTreeSet::new();
    let mut remaining = 0;
    let mut skipped = 0;
    for entry in fs::read_dir(path)? {
        check(cancel)?;
        let Ok(name) = entry?.file_name().into_string() else {
            skipped += 1;
            continue;
        };
        if name.as_str() <= after {
            continue;
        }
        remaining += 1;
        names.insert(name);
        if names.len() > LIST_MAX_ENTRIES {
            names.pop_last();
        }
    }
    let mut out = format!("{} ({remaining} entries)\n", path.display());
    let mut last = String::new();
    for name in names {
        check(cancel)?;
        let suffix = match fs::symlink_metadata(path.join(&name)) {
            Ok(meta) if meta.is_dir() => "/".to_string(),
            Ok(meta) if meta.is_symlink() => "  [link]".to_string(),
            Ok(meta) if meta.is_file() => format!("  {} B", meta.len()),
            Ok(_) => "  [special]".to_string(),
            Err(_) => "  [unavailable]".to_string(),
        };
        let shown = if name.chars().any(char::is_control) {
            Value::String(name.clone()).to_string()
        } else {
            name.clone()
        };
        if out.len() + shown.len() + suffix.len() + 3 > OUTPUT_BYTES {
            break;
        }
        out.push_str(&format!("  {shown}{suffix}\n"));
        remaining -= 1;
        last = name;
    }
    if remaining > 0 {
        out.push_str(&format!(
            "… {remaining} more entries. Continue list_dir with after={}.",
            Value::String(last)
        ));
    }
    if skipped > 0 {
        out.push_str(&format!("\n[{skipped} non-UTF-8 filenames skipped.]"));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::super::Fixture;
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn paged_read_keeps_complete_lines_and_the_actual_path() {
        let dir = Fixture::new();
        let mut ws = dir.workspace();
        let cancel = CancellationToken::new();
        fs::write(
            dir.0.join(" spaced "),
            format!("{}\r\n{}\nlast", "a".repeat(8_000), "b".repeat(6_000)),
        )
        .unwrap();
        let read = ws
            .run("read_file", &json!({"path":" spaced "}), &cancel)
            .await;
        assert!(!read.error && read.text.contains("offset=2") && !read.text.contains("bbb"));
        assert!(read.text.contains("CRLF") && read.text.len() < OUTPUT_BYTES);
        let read = ws
            .run(
                "read_file",
                &json!({"path":" spaced ","offset":2,"limit":1}),
                &cancel,
            )
            .await;
        assert!(
            read.text.contains("2\tbbb")
                && read.text.contains("offset=3")
                && !read.text.contains("last")
        );
        let read = ws
            .run("read_file", &json!({"path":" spaced ","offset":3}), &cancel)
            .await;
        assert_eq!(read.text, "3\tlast");
        let read = ws
            .run(
                "read_file",
                &json!({"path":" spaced ","offset":i64::MAX}),
                &cancel,
            )
            .await;
        assert!(read.error && read.text.contains("only 3 lines"));
    }

    #[tokio::test]
    async fn giant_line_can_be_reassembled_without_utf8_loss_or_skips() {
        let dir = Fixture::new();
        let mut ws = dir.workspace();
        let cancel = CancellationToken::new();
        let path = dir.0.join("long.txt");
        let original = "🌏é".repeat(25_000);
        fs::write(&path, &original).unwrap();
        let mut args = json!({"path":"long.txt"});
        let mut seen = String::new();
        for _ in 0..20 {
            let out = ws.run("read_file", &args, &cancel).await;
            assert!(!out.error && out.text.len() <= OUTPUT_BYTES + 100);
            let fragment = out.text.lines().next().unwrap().split_once('\t').unwrap().1;
            assert!(!fragment.contains('�') && !fragment.is_empty());
            seen.push_str(fragment);
            if seen.len() == original.len() {
                assert!(!out.text.contains("byte_offset="));
                break;
            }
            assert!(out.text.contains(&format!("byte_offset={}.", seen.len())));
            args["byte_offset"] = json!(seen.len());
        }
        assert_eq!(seen, original);
        let invalid = ws
            .run(
                "read_file",
                &json!({"path":"long.txt","byte_offset":1}),
                &cancel,
            )
            .await;
        assert!(invalid.error && invalid.text.contains("UTF-8"));
    }

    #[tokio::test]
    async fn directory_cursor_is_sorted_and_byte_bounded() {
        let dir = Fixture::new();
        let mut ws = dir.workspace();
        let cancel = CancellationToken::new();
        for i in (0..310).rev() {
            File::create(dir.0.join(format!("{i:03}"))).unwrap();
        }
        let page = ws.run("list_dir", &json!({}), &cancel).await;
        assert!(page.text.contains("  000  0 B") && page.text.contains("after=\"299\""));
        assert!(!page.text.contains("  300  0 B"));
        let rest = ws.run("list_dir", &json!({"after": "299"}), &cancel).await;
        assert!(rest.text.contains("  300  0 B") && !rest.text.contains("more entries"));
        for i in 0..100 {
            File::create(dir.0.join(format!("file-{i:03}-{}", "x".repeat(210)))).unwrap();
        }
        let page = ws.run("list_dir", &json!({"after":"309"}), &cancel).await;
        assert!(page.text.len() <= OUTPUT_BYTES + 350 && page.text.contains("after=\"file-"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn rejects_binary_data_and_special_files_without_opening_a_fifo() {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;

        let dir = Fixture::new();
        let mut ws = dir.workspace();
        let cancel = CancellationToken::new();
        fs::write(dir.0.join("binary"), b"\0abc").unwrap();
        let pipe = CString::new(dir.0.join("fifo").as_os_str().as_bytes()).unwrap();
        // SAFETY: pipe is a NUL-terminated path in our isolated fixture.
        assert_eq!(unsafe { libc::mkfifo(pipe.as_ptr(), 0o600) }, 0);
        for path in ["binary", "fifo", "."] {
            let out = ws.run("read_file", &json!({"path":path}), &cancel).await;
            assert!(out.error, "{path}");
        }
        let out = ws
            .run("search", &json!({"path":"fifo","pattern":"test"}), &cancel)
            .await;
        assert!(out.error && out.text.contains("regular file"));
    }
}
