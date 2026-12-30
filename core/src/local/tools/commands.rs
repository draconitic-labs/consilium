//! Process groups and bounded previews for shell commands and recursive search.
use std::collections::VecDeque;
use std::io;
use std::path::Path;
use std::process::{ExitStatus, Stdio};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

use super::super::sandbox::{self, Policy};
use super::{
    destructive_reason, which, ToolOutcome, OUTPUT_BYTES, OUTPUT_HEAD, OUTPUT_TAIL,
    SEARCH_MAX_LINES, STOPPED,
};
use crate::child_io::ManagedChild;

// A malformed byte becomes one display byte. This keeps the byte budget and
// omission count exact even for binary command output.
fn decode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len());
    for part in bytes.utf8_chunks() {
        out.push_str(part.valid());
        for _ in part.invalid() {
            out.push('?');
        }
    }
    out
}

#[derive(Default)]
struct Preview {
    head: Vec<u8>,
    tail: VecDeque<u8>,
    total: u64,
}

impl Preview {
    fn push(&mut self, chunk: &[u8]) {
        self.total += chunk.len() as u64;
        let take = (OUTPUT_HEAD - self.head.len()).min(chunk.len());
        self.head.extend_from_slice(&chunk[..take]);
        let rest = &chunk[take..];
        let rest = &rest[rest.len().saturating_sub(OUTPUT_TAIL)..];
        let evict = (self.tail.len() + rest.len()).saturating_sub(OUTPUT_TAIL);
        self.tail.drain(..evict);
        self.tail.extend(rest);
    }

    fn render(mut self) -> String {
        // Join before decoding when nothing was lost: the split can bisect UTF-8.
        let tail = self.tail.make_contiguous();
        if self.total <= OUTPUT_BYTES as u64 {
            self.head.extend_from_slice(tail);
            return decode(&self.head);
        }
        let mut head = &self.head[..];
        if let Err(err) = std::str::from_utf8(head) {
            if err.error_len().is_none() {
                head = &head[..err.valid_up_to()];
            }
        }
        let start = tail
            .iter()
            .take(3)
            .take_while(|&&b| b & 0xc0 == 0x80)
            .count();
        let tail = &tail[start..];
        let omitted = self.total - (head.len() + tail.len()) as u64;
        let head = decode(head);
        let tail = decode(tail);
        format!(
            "{head}\n[… {omitted} of {} bytes omitted, no copy saved …]\n{tail}",
            self.total
        )
    }
}

enum Finish {
    Exited(ExitStatus),
    Truncated,
    Failed(String),
}

impl From<io::Error> for Finish {
    fn from(error: io::Error) -> Self {
        Self::Failed(format!("Could not collect command result: {error}"))
    }
}

async fn drain(
    mut stream: impl AsyncRead + Unpin,
    mut keep: impl FnMut(&[u8]) -> bool,
) -> Result<(), Finish> {
    let mut chunk = [0; 8192];
    loop {
        let n = stream.read(&mut chunk).await?;
        if n == 0 {
            return Ok(());
        }
        if !keep(&chunk[..n]) {
            return Err(Finish::Truncated);
        }
    }
}

/// Drain both pipes before reaping the leader. Even if it exits early, its
/// unreaped PID still identifies our group when a helper holds a pipe open.
async fn run(
    command: &mut Command,
    timeout: u64,
    cancel: &CancellationToken,
    collect: impl FnMut(&[u8]) -> bool,
) -> (Finish, String) {
    // Local workspace commands need the toolchain, not the credentials of
    // unrelated chat providers. They still run as the desktop user.
    for name in [
        "ANTHROPIC_API_KEY",
        "DEEPSEEK_API_KEY",
        "GEMINI_API_KEY",
        "MISTRAL_API_KEY",
        "OPENAI_API_KEY",
        "OPENAI_COMPAT_API_KEY",
        "XAI_API_KEY",
        "CONSILIUM_LOCAL_INSTRUCTIONS",
    ] {
        command.env_remove(name);
    }
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if cancel.is_cancelled() {
        return (Finish::Failed(STOPPED.into()), String::new());
    }
    let mut child = match ManagedChild::spawn(command) {
        Ok(child) => child,
        Err(error) => {
            return (
                Finish::Failed(format!(
                    "Could not start {}: {error:#}",
                    command.as_std().get_program().to_string_lossy()
                )),
                String::new(),
            )
        }
    };
    let stdout = child.take_stdout().expect("piped stdout");
    let stderr = child.take_stderr().expect("piped stderr");
    let mut diagnostics = Vec::new();
    let mut omitted = 0_u64;
    let finish = tokio::select! {
        biased;
        _ = cancel.cancelled() => Finish::Failed(STOPPED.into()),
        _ = tokio::time::sleep(Duration::from_secs(timeout)) =>
            Finish::Failed(format!("Timed out after {timeout} s. Check for partial changes before retrying.")),
        result = async {
            tokio::try_join!(
                drain(stdout, collect),
                drain(stderr, |bytes| {
                    let n = bytes.len().min(2048 - diagnostics.len());
                    diagnostics.extend_from_slice(&bytes[..n]);
                    omitted += (bytes.len() - n) as u64;
                    true
                }),
            )?;
            child.wait().await.map_err(Finish::from)
        } => result.map_or_else(|finish| finish, Finish::Exited),
    };
    if !matches!(finish, Finish::Exited(_)) {
        child.terminate().await;
    }
    let mut diagnostics = decode(&diagnostics).trim().to_string();
    if omitted > 0 {
        diagnostics.push_str(&format!("\n[… {omitted} diagnostic bytes omitted …]"));
    }
    (finish, diagnostics)
}

pub(super) async fn bash(
    policy: &Policy,
    command: &str,
    cwd: &Path,
    timeout: u64,
    cancel: &CancellationToken,
) -> ToolOutcome {
    if command.trim().is_empty() {
        return ToolOutcome::err("The command is empty.");
    }
    if let Some(reason) = destructive_reason(command).filter(|_| !policy.mode.host()) {
        return ToolOutcome::err(format!(
            "Not run: {reason}. Consilium's local harness does not run destructive commands on its own. If this step is really needed, stop and ask the user in your answer, naming the exact command."
        ));
    }
    if !cwd.is_dir() {
        return ToolOutcome::err(format!(
            "Working directory {} not found. Check its parent with list_dir.",
            cwd.display()
        ));
    }
    let Some(program) = super::bash() else {
        return ToolOutcome::err("Commands need Git for Windows, which brings bash.");
    };
    let mut shell = match policy.command(&program.to_string_lossy(), &[], cwd, true) {
        Ok(c) => c,
        Err(reason) => return ToolOutcome::err(reason),
    };
    shell
        .args(["-o", "pipefail", "-c"])
        .arg(format!("exec 2>&1\n{command}"));
    let mut preview = Preview::default();
    let (finish, stderr) = run(&mut shell, timeout, cancel, |bytes| {
        preview.push(bytes);
        true
    })
    .await;
    let mut body = preview.render();
    if !stderr.is_empty() {
        body.push_str(&stderr);
    }
    if body.trim().is_empty() {
        body = "(no output)".into();
    }
    match finish {
        Finish::Exited(status) => {
            let label = status
                .code()
                .map_or_else(|| status.to_string(), |c| format!("exit code {c}"));
            ToolOutcome {
                text: format!("{label}\n{body}"),
                error: !status.success(),
            }
        }
        Finish::Failed(error) => ToolOutcome::err(format!("{error}\n{body}")),
        Finish::Truncated => ToolOutcome::err("Output stream error."),
    }
}

pub(super) async fn search(
    policy: &Policy,
    pattern: &str,
    path: &Path,
    glob: &str,
    cancel: &CancellationToken,
) -> ToolOutcome {
    if pattern.trim().is_empty() {
        return ToolOutcome::err("The pattern is empty.");
    }
    let directory = match path.metadata() {
        Ok(meta) if meta.is_dir() => true,
        Ok(meta) if meta.is_file() => false,
        Ok(_) => return ToolOutcome::err("Search expects a regular file or directory."),
        Err(error) => {
            return ToolOutcome::err(format!(
                "Cannot search {}: {error}. Check the path with list_dir.",
                path.display()
            ))
        }
    };
    if !sandbox::available()
        && !policy.in_workspace(&super::canonical(path).unwrap_or_else(|_| path.to_owned()))
    {
        return ToolOutcome::err("Search without a sandbox is limited to the local workspace.");
    }
    let cwd = if directory { path } else { &policy.workspace };
    let program = which("rg");
    let command = match policy.command(
        program.as_ref().and_then(|p| p.to_str()).unwrap_or("grep"),
        &[],
        cwd,
        false,
    ) {
        Ok(c) => c,
        Err(reason) => return ToolOutcome::err(reason),
    };
    let mut command = match program {
        Some(_) => {
            let mut cmd = command;
            cmd.args([
                "--no-config",
                "--with-filename",
                "--line-number",
                "--no-heading",
                "--color",
                "never",
                "--max-columns",
                "300",
                "--max-columns-preview",
                "--threads",
                "2",
            ]);
            if !glob.is_empty() {
                cmd.args(["--glob", glob.trim_start_matches("./")]);
            }
            cmd
        }
        None => {
            let mut cmd = command;
            cmd.args([
                "-rnHE",
                "--binary-files=without-match",
                "--devices=skip",
                "--exclude-dir=.git",
            ]);
            if !glob.is_empty() {
                cmd.arg(format!("--include={glob}"));
            }
            cmd
        }
    };
    command.arg("-e").arg(pattern).arg("--");
    // A directory is the root for both globs and the returned relative paths.
    if directory {
        command.arg(".");
    } else {
        command.arg(path);
    }
    let mut lines = 0;
    let mut bytes = Vec::new();
    let (finish, stderr) = run(&mut command, 30, cancel, |chunk| {
        for &byte in chunk {
            if lines == SEARCH_MAX_LINES || bytes.len() == OUTPUT_BYTES {
                return false;
            }
            bytes.push(byte);
            lines += usize::from(byte == b'\n');
        }
        true
    })
    .await;
    // A cut row can misrepresent the source. Prefer complete matches, or
    // a clearly marked excerpt if the very first match alone filled the page.
    if matches!(finish, Finish::Truncated) && !bytes.ends_with(b"\n") {
        if let Some(last) = bytes.iter().rposition(|b| *b == b'\n') {
            bytes.truncate(last + 1);
        }
    }
    let mut body = decode(&bytes);
    if directory && !body.is_empty() {
        body.insert_str(
            0,
            &format!(
                "Matches under {} (file path:line number:text)\n",
                path.display()
            ),
        );
    }
    if !stderr.is_empty() {
        body.push_str(&format!("\n{stderr}"));
    }
    match finish {
        Finish::Truncated => {
            let note = if lines == 0 {
                "first matching line cut. Use read_file for more"
            } else {
                "more matches omitted. Narrow the pattern, glob or path"
            };
            ToolOutcome {
                text: format!("{}\n[… {note}.]", body.trim_end()),
                error: !stderr.is_empty(),
            }
        }
        Finish::Failed(error) => ToolOutcome::err(format!("Search failed: {error}\n{body}")),
        Finish::Exited(status) if status.code() == Some(1) && body.is_empty() => {
            let hint = if glob.is_empty() {
                "Check the pattern and directory."
            } else {
                "The glob filters filenames. Omit glob to search file contents across all names."
            };
            ToolOutcome::ok(format!("No matches in {}. {hint}", path.display()))
        }
        Finish::Exited(status) if status.success() => ToolOutcome::ok(body),
        Finish::Exited(status) => ToolOutcome::err(format!("Search failed ({status}): {body}")),
    }
}

#[cfg(test)]
mod tests {
    use super::super::Fixture;
    use super::*;

    #[tokio::test]
    async fn local_commands_leave_provider_configuration_in_the_parent() {
        let mut cmd = Command::new(super::super::bash().unwrap());
        cmd.env("XAI_API_KEY", "fixture")
            .env("CONSILIUM_LOCAL_INSTRUCTIONS", "fixture")
            .env("WORKSPACE_SETTING", "available")
            .args(["-c", "test -z \"${XAI_API_KEY+x}${CONSILIUM_LOCAL_INSTRUCTIONS+x}\" && test \"$WORKSPACE_SETTING\" = available"]);
        let (status, _) = run(&mut cmd, 2, &CancellationToken::new(), |_| true).await;
        assert!(matches!(status, Finish::Exited(s) if s.success()));
    }

    #[test]
    fn preview_accounts_for_utf8_split_at_both_cuts_and_across_chunks() {
        let text = format!(
            "{}🌏middle🌏{}",
            "a".repeat(OUTPUT_HEAD - 1),
            "z".repeat(OUTPUT_TAIL - 1)
        );
        for chunk in [1, 37, 8192, text.len()] {
            let mut preview = Preview::default();
            for bytes in text.as_bytes().chunks(chunk) {
                preview.push(bytes);
                assert!(preview.head.len() <= OUTPUT_HEAD && preview.tail.len() <= OUTPUT_TAIL);
            }
            let shown = preview.render();
            assert!(shown.starts_with("aaa") && shown.ends_with("zzz"));
            assert!(shown.contains("14 of 12012 bytes omitted"));
            assert!(!shown.contains(['�', '🌏']) && !shown.contains("middle"));
        }
        let text = format!("{}🌏", "a".repeat(OUTPUT_HEAD - 1));
        let mut preview = Preview::default();
        preview.push(text.as_bytes());
        assert_eq!(preview.render(), text);
        let mut preview = Preview::default();
        preview.push(&[0xff; 99_999]);
        assert!(preview.render().len() <= OUTPUT_BYTES + 100);
    }

    #[tokio::test]
    async fn bash_reports_pipeline_failures_and_never_spills() {
        if !sandbox::available() {
            return;
        }
        let dir = Fixture::new();
        let cancel = CancellationToken::new();
        for _ in 0..2 {
            let output = bash(
                &Policy::confined_to(&dir.0),
                "printf first; printf '%0200000d' 0 >&2; printf last; false | cat",
                &dir.0,
                3,
                &cancel,
            )
            .await;
            assert!(output.error && output.text.starts_with("exit code 1\nfirst"));
            assert!(
                output.text.ends_with("last")
                    && output.text.contains("188009 of 200009 bytes omitted")
            );
            assert!(output.text.len() < OUTPUT_BYTES + 100);
        }
        assert_eq!(std::fs::read_dir(&dir.0).unwrap().count(), 0);
    }

    #[tokio::test]
    async fn search_reports_only_bounded_results_and_distinguishes_errors() {
        if !sandbox::available() {
            return;
        }
        let dir = Fixture::new();
        let cancel = CancellationToken::new();
        let file = dir.0.join("-needle.rs");
        std::fs::write(&file, "-needle\n".repeat(30_000)).unwrap();
        std::fs::write(dir.0.join("other.md"), "-needle").unwrap();
        let many = search(
            &Policy::confined_to(&dir.0),
            "-needle",
            &dir.0,
            "*.rs",
            &cancel,
        )
        .await;
        assert!(many
            .text
            .lines()
            .next()
            .unwrap()
            .contains("file path:line number:text"));
        assert!(
            !many.error && many.text.contains("-needle.rs:120:-needle"),
            "{}",
            many.text
        );
        assert!(many.text.contains("more matches") && !many.text.contains(":121:"));
        assert!(!many.text.contains(".md:"));
        let none = search(&Policy::confined_to(&dir.0), "absent", &dir.0, "", &cancel).await;
        assert!(!none.error && none.text.contains("No matches"));
        let filtered = search(
            &Policy::confined_to(&dir.0),
            "needle",
            &dir.0,
            "needle",
            &cancel,
        )
        .await;
        assert!(!filtered.error && filtered.text.contains("Omit glob"));
        let invalid = search(&Policy::confined_to(&dir.0), "[", &dir.0, "", &cancel).await;
        assert!(
            invalid.error && invalid.text.contains("failed"),
            "{}",
            invalid.text
        );
        let one = search(
            &Policy::confined_to(&dir.0),
            "needle",
            &dir.0.join("other.md"),
            "",
            &cancel,
        )
        .await;
        assert!(!one.error && one.text.contains("other.md:1:-needle"));
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn bash_cancels_a_running_workspace_command() {
        let dir = Fixture::new();
        let policy = Policy::confined_to(&dir.0);
        let cancel = CancellationToken::new();
        let work = bash(&policy, "echo ready > started; sleep 8", &dir.0, 5, &cancel);
        let trigger = async {
            while !dir.0.join("started").exists() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            cancel.cancel();
        };
        let (out, _) = tokio::time::timeout(Duration::from_secs(3), async {
            tokio::join!(work, trigger)
        })
        .await
        .unwrap();
        assert!(out.error && out.text.contains("cancelled"));
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn stop_and_timeout_reap_the_leader_and_stop_its_pipeline() {
        use tokio::time::{sleep, timeout};
        for stop in [true, false] {
            let dir = Fixture::new();
            let cancel = CancellationToken::new();
            let pid = dir.0.join("helper.pid");
            // Exercise the host process group directly. A sandbox has its
            // own PID namespace and kills the pipeline when its leader exits.
            let mut shell = Command::new("bash");
            shell.current_dir(&dir.0).args(["-c",
                "echo $$ > shell.pid; (echo $BASHPID > helper.pid; exec sleep 8) | cat & echo ready; exit 0"]);
            let mut output = Vec::new();
            let work = run(&mut shell, if stop { 5 } else { 1 }, &cancel, |bytes| {
                output.extend_from_slice(bytes);
                true
            });
            let trigger = async {
                if stop {
                    while !std::fs::read_to_string(&pid)
                        .is_ok_and(|s| s.trim().parse::<u32>().is_ok())
                    {
                        sleep(Duration::from_millis(5)).await;
                    }
                    cancel.cancel();
                }
            };
            let (out, ()) = timeout(Duration::from_secs(3), async {
                tokio::join!(work, trigger)
            })
            .await
            .unwrap();
            let Finish::Failed(error) = out.0 else {
                panic!("pipeline exited without cancellation");
            };
            assert!(error.contains(if stop { "cancelled" } else { "Timed out" }));
            if !stop {
                assert!(decode(&output).contains("ready"));
            }
            for file in ["shell.pid", "helper.pid"] {
                let pid = std::fs::read_to_string(dir.0.join(file)).unwrap();
                let stat = format!("/proc/{}/stat", pid.trim());
                timeout(Duration::from_secs(1), async {
                    while let Ok(state) = std::fs::read_to_string(&stat) {
                        if file == "helper.pid" && state.contains(") Z ") {
                            break;
                        }
                        sleep(Duration::from_millis(5)).await;
                    }
                })
                .await
                .unwrap();
            }
        }
    }
}
