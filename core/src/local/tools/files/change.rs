//! Resolve and validate the destination before staging a complete replacement.
use std::fs::{self, Metadata, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::Value;
use tokio_util::sync::CancellationToken;

use super::super::canonical;
use super::{check, regular, same_version, settle, Files, View};

const EDIT_BYTES: usize = 16 * 1024 * 1024;
const STALE: &str =
    "File changed. Nothing written. Get fresh text with read_file and merge your change.";

fn protected(path: &Path) -> bool {
    const SYSTEM: [&str; 9] = [
        "/usr", "/etc", "/boot", "/bin", "/sbin", "/lib", "/lib64", "/var/lib", "/proc",
    ];
    SYSTEM.iter().any(|prefix| path.starts_with(prefix))
        || path.components().any(|c| c.as_os_str() == ".git")
        || path.ends_with(".env")
}

fn destination(path: &Path, host: bool) -> io::Result<PathBuf> {
    let invalid = || io::Error::other("Expected a file path. Check the parent with list_dir.");
    let mut parent = path.parent().ok_or_else(invalid)?;
    let mut missing = Vec::new();
    // Resolve existing ancestors before creating missing ones, so neither ../
    // nor a symlinked parent bypasses the normal protected-path check.
    while !parent.try_exists()? {
        missing.push(parent.file_name().ok_or_else(invalid)?);
        parent = parent.parent().ok_or_else(invalid)?;
    }
    let mut target = canonical(parent)?;
    for name in missing.into_iter().rev() {
        target.push(name);
    }
    target.push(path.file_name().ok_or_else(invalid)?);
    if !host && (protected(path) || protected(&target)) {
        return Err(io::Error::other(
            "Protected system, Git or private file. Nothing written.",
        ));
    }
    Ok(target)
}

fn snapshot(path: &Path) -> io::Result<Option<Metadata>> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    if !meta.is_file() || meta.permissions().readonly() {
        return Err(io::Error::other(
            "Expected a writable regular file. Links, directories and devices are refused.",
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.nlink() != 1 || meta.mode() & 0o7000 != 0 {
            return Err(io::Error::other(
                "Cannot safely replace a hard-linked file or one with special permission bits.",
            ));
        }
    }
    Ok(Some(meta))
}

impl Files {
    pub(super) fn change(
        &mut self,
        name: &str,
        path: &Path,
        args: &Value,
        cancel: &CancellationToken,
    ) -> io::Result<String> {
        let target = destination(path, self.host)?;
        let before = snapshot(&target)?;
        let mut complete = match (self.views.get(&target), &before) {
            (Some(view), Some(current)) if same_version(current, &view.metadata) => {
                view.seen == current.len()
            }
            (Some(_), None) => {
                self.views.remove(&target);
                return Err(io::Error::other("File removed since last read. Check the parent with list_dir before recreating it."));
            }
            (Some(_), Some(_)) => return Err(io::Error::other(STALE)),
            (None, _) => false,
        };
        let (content, summary) = if name == "edit_file" {
            let (content, count, line) = edit(&target, args, cancel)?;
            let plural = if count == 1 { "" } else { "s" };
            (
                content,
                format!(
                    "Edited {} ({count} replacement{plural}, first at line {line})",
                    path.display()
                ),
            )
        } else {
            if before.is_some() && !complete {
                return Err(io::Error::other("Existing file. Use edit_file for a targeted change, or read_file from the start through every page before overwriting."));
            }
            let content = args["content"]
                .as_str()
                .ok_or_else(|| io::Error::other("Missing text content."))?;
            let verb = if before.is_some() {
                "Overwrote"
            } else {
                "Created"
            };
            complete = true;
            (
                content.to_owned(),
                format!(
                    "{verb} {} ({} lines)",
                    path.display(),
                    content.lines().count()
                ),
            )
        };
        publish(&target, before.as_ref(), content.as_bytes(), cancel)?;
        // A verification error occurs after publication. An automatic repeat
        // could apply an edit twice, even when the write itself succeeded.
        let metadata = verify(&target, content.as_bytes()).map_err(|e| io::Error::other(format!(
            "Published but could not verify ({e}). Inspect with read_file before any further changes."
        )))?;
        let seen = if complete { metadata.len() } else { 0 };
        self.views.insert(target, View { metadata, seen });
        Ok(format!("{summary}. Verified {} bytes. Behavior untested by this edit. Check the changed rule if applicable.", content.len()))
    }
}

fn edit(
    path: &Path,
    args: &Value,
    cancel: &CancellationToken,
) -> io::Result<(String, usize, usize)> {
    let old = args["old_text"].as_str().unwrap_or("");
    let new = args["new_text"]
        .as_str()
        .ok_or_else(|| io::Error::other("Missing new_text."))?;
    if old.is_empty() {
        return Err(io::Error::other(
            "old_text is empty. Use write_file to create a file.",
        ));
    }
    if old == new {
        return Err(io::Error::other(
            "old_text and new_text are identical. Nothing changed.",
        ));
    }
    let file = regular(path)?;
    let too_large = || io::Error::other("Edit would exceed 16 MiB. Nothing written.");
    if file.metadata()?.len() > EDIT_BYTES as u64 {
        return Err(too_large());
    }
    let mut text = String::new();
    file.take((EDIT_BYTES + 1) as u64)
        .read_to_string(&mut text)?;
    if text.len() > EDIT_BYTES {
        return Err(too_large());
    }
    if text.contains('\0') {
        return Err(io::Error::other(
            "Binary file. edit_file accepts UTF-8 text.",
        ));
    }
    check(cancel)?;
    let line_at = |i: usize| text[..i].matches('\n').count() + 1;
    let Some(first) = text.find(old) else {
        let first_line = old.lines().map(str::trim).find(|s| !s.is_empty());
        let hint = if new.trim().chars().count() >= 8 && text.contains(new) {
            "new_text already occurs in this file. Verify whether the edit has already been applied.".to_string()
        } else if text.contains("\r\n") && old.contains('\n') && !old.contains("\r\n") {
            "The file contains CRLF. Use \\r\\n for these line breaks.".to_string()
        } else if let Some(pos) = first_line.and_then(|line| text.find(line)) {
            let prefix = text[..pos].rsplit('\n').next().unwrap_or("");
            if prefix.len() <= 64 && prefix.trim().is_empty() {
                format!("Line {} has indentation {prefix:?}. Copy the text exactly and omit line numbers.", line_at(pos))
            } else {
                format!(
                    "Check line {} with read_file. Copy the text exactly and omit line numbers.",
                    line_at(pos)
                )
            }
        } else {
            "Find the current text with search or read_file. Omit line numbers.".to_string()
        };
        return Err(io::Error::other(format!("old_text was not found. {hint}")));
    };
    let count = text.matches(old).count();
    // matches() is non-overlapping. A second overlapping location still
    // invalidates a request for a unique edit, e.g. "aa" within "aaa".
    if args["replace_all"] != true && text.rfind(old) != Some(first) {
        if count == 1 {
            return Err(io::Error::other(
                "old_text has overlapping matches. Include more context to make it unique.",
            ));
        }
        let lines = text
            .match_indices(old)
            .take(8)
            .map(|(i, _)| line_at(i).to_string())
            .collect::<Vec<_>>();
        return Err(io::Error::other(format!(
            "old_text matches {count} places (lines {}). Include more context or use replace_all for every match.", lines.join(", ")
        )));
    }
    let kept = text.len() - count * old.len();
    if new.len() > (EDIT_BYTES - kept) / count {
        return Err(too_large());
    }
    check(cancel)?;
    Ok((text.replace(old, new), count, line_at(first)))
}

fn publish(
    path: &Path,
    before: Option<&Metadata>,
    content: &[u8],
    cancel: &CancellationToken,
) -> io::Result<()> {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let parent = path.parent().expect("resolved file path");
    check(cancel)?;
    fs::create_dir_all(parent)?;
    if canonical(parent)? != parent {
        return Err(io::Error::other(STALE));
    }
    let tmp = parent.join(format!(
        ".consilium-{}-{}.tmp",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    if tmp == path {
        return Err(io::Error::other(
            "File name conflicts with a temporary file.",
        ));
    }
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    if before.is_some() {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&tmp)?;
    let result = (|| {
        if let Some(old) = before {
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                let staged = file.metadata()?;
                if (old.uid(), old.gid()) != (staged.uid(), staged.gid()) {
                    return Err(io::Error::other(
                        "Cannot preserve owner and group. Nothing written.",
                    ));
                }
            }
            file.set_permissions(old.permissions())?;
        }
        for chunk in content.chunks(64 * 1024) {
            check(cancel)?;
            file.write_all(chunk)?;
        }
        file.sync_all()?;
        if canonical(parent)? != parent
            || !same_version(&file.metadata()?, &fs::symlink_metadata(&tmp)?)
        {
            return Err(io::Error::other(STALE));
        }
        if let Some(old) = before {
            if !snapshot(path)?.is_some_and(|current| same_version(old, &current)) {
                return Err(io::Error::other(STALE));
            }
            check(cancel)?;
            fs::rename(&tmp, path)
        } else {
            check(cancel)?;
            // Atomic creation with no overwrite if another writer got there first.
            fs::hard_link(&tmp, path)
        }
    })();
    if result.is_err() || before.is_none() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

fn verify(path: &Path, content: &[u8]) -> io::Result<Metadata> {
    let mut file = regular(path)?;
    let meta = file.metadata()?;
    settle(&meta);
    let mut buffer = [0; 16_384];
    for chunk in content.chunks(buffer.len()) {
        file.read_exact(&mut buffer[..chunk.len()])?;
        if &buffer[..chunk.len()] != chunk {
            return Err(io::Error::other("readback differed"));
        }
    }
    if meta.len() != content.len() as u64 || !same_version(&meta, &path.metadata()?) {
        return Err(io::Error::other("file changed during verification"));
    }
    Ok(meta)
}

#[cfg(test)]
mod tests {
    use super::super::super::Fixture;
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn whole_file_writes_need_contiguous_current_pages_but_new_files_do_not() {
        let dir = Fixture::new();
        let mut ws = dir.workspace();
        let cancel = CancellationToken::new();
        let file = dir.0.join("src/a");
        let args = json!({"path":"src/a","content":"a\nb\nc"});
        let created = ws.run("write_file", &args, &cancel).await;
        assert!(!created.error && created.text.contains("Verified 5 bytes"));
        let mut ws = dir.workspace();
        let overwrite = json!({"path":"src/a","content":"updated"});
        assert!(ws.run("write_file", &overwrite, &cancel).await.error);
        for offset in [1, 3] {
            let page = json!({"path":"src/a","offset":offset,"limit":1});
            assert!(!ws.run("read_file", &page, &cancel).await.error);
            assert!(ws.run("write_file", &overwrite, &cancel).await.error);
            assert_eq!(fs::read_to_string(&file).unwrap(), "a\nb\nc");
        }
        let rest = json!({"path":"src/a","offset":2});
        assert!(!ws.run("read_file", &rest, &cancel).await.error);
        let ok = ws.run("write_file", &overwrite, &cancel).await;
        assert!(
            !ok.error && ok.text.contains("Verified 7 bytes"),
            "{}",
            ok.text
        );
        assert_eq!(fs::read_to_string(&file).unwrap(), "updated");
        fs::remove_file(&file).unwrap();
        let removed = ws.run("write_file", &args, &cancel).await;
        assert!(removed.error && removed.text.contains("removed") && !file.exists());
    }

    #[tokio::test]
    async fn stale_read_prevents_both_mutations_until_reloaded() {
        let dir = Fixture::new();
        let mut ws = dir.workspace();
        let cancel = CancellationToken::new();
        let file = dir.0.join("a");
        fs::write(&file, "old\nuser=A").unwrap();
        let read = json!({"path":"a"});
        assert!(!ws.run("read_file", &read, &cancel).await.error);
        fs::write(dir.0.join("other"), "old\nuser=B").unwrap();
        fs::rename(dir.0.join("other"), &file).unwrap();
        let edit = json!({"path":"./a","old_text":"old","new_text":"new"});
        let write = json!({"path":"a","content":"overwrite"});
        for (name, args) in [("edit_file", &edit), ("write_file", &write)] {
            let result = ws.run(name, args, &cancel).await;
            assert!(
                result.error && result.text.contains("changed"),
                "{}",
                result.text
            );
        }
        assert_eq!(fs::read_to_string(&file).unwrap(), "old\nuser=B");
        assert!(!ws.run("read_file", &read, &cancel).await.error);
        let changed = ws.run("edit_file", &edit, &cancel).await;
        assert!(!changed.error && changed.text.contains("Verified 10 bytes"));
        assert_eq!(fs::read_to_string(&file).unwrap(), "new\nuser=B");
    }

    #[tokio::test]
    async fn a_change_of_the_same_length_right_after_a_read_is_noticed() {
        let dir = Fixture::new();
        let mut ws = dir.workspace();
        let cancel = CancellationToken::new();
        let file = dir.0.join("a");
        let edit = json!({"path":"a","old_text":"user","new_text":"name"});
        for _ in 0..20 {
            fs::write(&file, "user=A").unwrap();
            let read = ws.run("read_file", &json!({"path":"a"}), &cancel).await;
            assert!(!read.error);
            fs::write(&file, "user=B").unwrap();
            let result = ws.run("edit_file", &edit, &cancel).await;
            assert!(result.error && result.text.contains("changed"));
        }
    }

    #[tokio::test]
    async fn edit_is_exact_bounded_and_preserves_unrelated_bytes() {
        let dir = Fixture::new();
        let mut ws = dir.workspace();
        let cancel = CancellationToken::new();
        let file = dir.0.join("code");
        let input = "\u{feff}prefix\r\n\tααα\r\nend\n".to_string() + &"x".repeat(500);
        fs::write(&file, &input).unwrap();
        for (old, new, all, expected) in [
            ("αα", "β", false, "overlapping"),
            ("end", "end", false, "identical"),
            ("prefix\n\tα", "other", false, "CRLF"),
            ("gone", "prefix\r\n\tααα", false, "already"),
            ("  ααα", "β", false, "indentation"),
            ("x", &"z".repeat(40_000), true, "16 MiB"),
        ] {
            let args = json!({"path":"code","old_text":old,"new_text":new,"replace_all":all});
            let out = ws.run("edit_file", &args, &cancel).await;
            assert!(out.error && out.text.contains(expected), "{}", out.text);
            assert_eq!(fs::read_to_string(&file).unwrap(), input);
        }
        let args = json!({"path":"code","old_text":"α","new_text":"","replace_all":true});
        let out = ws.run("edit_file", &args, &cancel).await;
        assert!(
            !out.error && out.text.contains("3 replacements"),
            "{}",
            out.text
        );
        assert_eq!(fs::read_to_string(file).unwrap(), input.replace('α', ""));
    }

    #[test]
    fn conflict_or_stop_before_commit_leaves_no_partial_file() {
        let dir = Fixture::new();
        let file = dir.0.join("file");
        let cancel = CancellationToken::new();
        fs::write(&file, b"old").unwrap();
        let before = fs::metadata(&file).unwrap();
        fs::write(&file, b"third party").unwrap();
        assert!(publish(&file, Some(&before), b"new", &cancel).is_err());
        assert!(publish(&file, None, b"new", &cancel).is_err());
        assert!(verify(&file, b"new").is_err());
        cancel.cancel();
        assert!(publish(&dir.0.join("new/f"), None, b"new", &cancel).is_err());
        assert_eq!(fs::read(&file).unwrap(), b"third party");
        assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 1);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn protected_paths_links_and_readonly_files_stay_intact_and_modes_survive() {
        use std::os::unix::fs::{symlink, PermissionsExt};

        let dir = Fixture::new();
        let mut ws = dir.workspace();
        let cancel = CancellationToken::new();
        let file = dir.0.join("script");
        fs::write(&file, "before").unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o750)).unwrap();
        fs::create_dir(dir.0.join(".git")).unwrap();
        symlink(dir.0.join(".git"), dir.0.join("linked")).unwrap();
        symlink(&file, dir.0.join("link")).unwrap();
        fs::hard_link(&file, dir.0.join("hard")).unwrap();
        for path in [".git/config", "linked/new/path", ".env", "link", "hard"] {
            let args = json!({"path":path,"content":"modified"});
            assert!(ws.run("write_file", &args, &cancel).await.error, "{path}");
        }
        assert_eq!(fs::read_dir(dir.0.join(".git")).unwrap().count(), 0);
        assert_eq!(fs::read_to_string(&file).unwrap(), "before");
        fs::remove_file(dir.0.join("hard")).unwrap();
        let edit = json!({"path":"script","old_text":"before","new_text":"after"});
        assert!(!ws.run("edit_file", &edit, &cancel).await.error);
        assert_eq!(
            fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o750
        );
        fs::set_permissions(&file, fs::Permissions::from_mode(0o440)).unwrap();
        let edit = json!({"path":"script","old_text":"after","new_text":"another"});
        let out = ws.run("edit_file", &edit, &cancel).await;
        assert!(out.error && out.text.contains("writable"));
        assert_eq!(fs::read_to_string(&file).unwrap(), "after");
    }
}
