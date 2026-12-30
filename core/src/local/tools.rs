//! The local agent's tools.
//!
//! Keep the definitions stable within a request. Offer exact calculation
//! on an arithmetic cue. Even an unused extra schema can change a small
//! model's answer. Validate against the definitions before dispatch.

use std::path::{Path, PathBuf};

mod arithmetic;
pub mod checks;
mod commands;
mod files;

use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

const OUTPUT_HEAD: usize = 4_000;
const OUTPUT_TAIL: usize = 8_000;
const OUTPUT_BYTES: usize = OUTPUT_HEAD + OUTPUT_TAIL;
const READ_DEFAULT_LINES: usize = 400;
const READ_MAX_LINES: usize = 2_000;
const SEARCH_MAX_LINES: usize = 120;
const LIST_MAX_ENTRIES: usize = 300;
const BASH_DEFAULT_TIMEOUT: u64 = 120;
const BASH_MAX_TIMEOUT: u64 = 900;

pub const TOOL_NAMES: [&str; 7] = [
    "read_file",
    "write_file",
    "edit_file",
    "search",
    "list_dir",
    "calculate",
    "bash",
];

/// Only instructions and the current request can select the extra tool.
/// Never turn it on because a page of a file or a tool error mentions it.
pub(super) fn arithmetic_cue(text: &str) -> bool {
    if text
        .split(|c: char| !c.is_alphanumeric() && c != '_')
        .any(|word| {
            ["calculator", "calculate", "arithmetic"]
                .iter()
                .any(|s| word.eq_ignore_ascii_case(s))
        })
    {
        return true;
    }
    let (mut digit, mut op) = (false, false);
    for c in text.chars().filter(|c| !c.is_whitespace()) {
        if op && c.is_ascii_digit() {
            return true;
        }
        op = digit && matches!(c, '+' | '-' | '*' | '/' | '^' | '×' | '÷' | '−');
        digit = c.is_ascii_digit();
    }
    false
}

pub fn tool_schemas() -> Vec<Value> {
    let tool = |name: &str, description: &str, parameters: Value| json!({"type": "function", "function": {"name": name, "description": description, "parameters": parameters}});
    vec![
        tool(
            "read_file",
            "Read numbered lines. Follow the returned cursor for more.",
            json!({"type": "object", "additionalProperties": false, "properties": {
                "path": {"type": "string", "minLength": 1},
                "offset": {"type": "integer", "minimum": 1, "description": "First line."},
                "byte_offset": {"type": "integer", "minimum": 0, "description": "Resume a long line instead of offset."},
                "limit": {"type": "integer", "minimum": 1, "maximum": READ_MAX_LINES, "description": "Lines (default 400)."}
            }, "required": ["path"]}),
        ),
        tool(
            "write_file",
            "Create text files. Overwrite only after reading every page this request.",
            json!({"type": "object", "additionalProperties": false, "properties": {
                "path": {"type": "string", "minLength": 1},
                "content": {"type": "string"}
            }, "required": ["path", "content"]}),
        ),
        tool(
            "edit_file",
            "Replace exact UTF-8 text. Preserve indentation, omit line numbers. Match once unless replace_all.",
            json!({"type": "object", "additionalProperties": false, "properties": {
                "path": {"type": "string", "minLength": 1},
                "old_text": {"type": "string", "minLength": 1},
                "new_text": {"type": "string"},
                "replace_all": {"type": "boolean"}
            }, "required": ["path", "old_text", "new_text"]}),
        ),
        tool(
            "search",
            "Search file contents recursively. Results show filename, line and text.",
            json!({"type": "object", "additionalProperties": false, "properties": {
                "pattern": {"type": "string", "minLength": 1},
                "path": {"type": "string", "minLength": 1},
                "glob": {"type": "string", "minLength": 1, "description": "Optional filename filter, e.g. *.rs. Omit to search all files."}
            }, "required": ["pattern"]}),
        ),
        tool(
            "list_dir",
            "List names, types and sizes in a directory.",
            json!({"type": "object", "additionalProperties": false, "properties": {
                "path": {"type": "string", "minLength": 1},
                "after": {"type": "string", "description": "Last name on previous page."}
            }}),
        ),
        tool(
            "calculate",
            "Exact arithmetic. Separate up to six expressions with commas. Use numbers, + - * / ^ ( ) and exact sqrt.",
            json!({"type":"object","additionalProperties":false,"properties":{
                "expressions":{"type":"string","minLength":1,"maxLength":320}
            },"required":["expressions"]}),
        ),
        tool(
            "bash",
            "Run a test or command with pipefail. Use the file tools for reading, searching and editing.",
            json!({"type": "object", "additionalProperties": false, "properties": {
                "command": {"type": "string", "minLength": 1},
                "cwd": {"type": "string", "minLength": 1},
                "timeout": {"type": "integer", "minimum": 1, "maximum": BASH_MAX_TIMEOUT, "description": "Seconds (default 120)."}
            }, "required": ["command"]}),
        ),
    ]
}

pub fn schema_for(name: &str) -> Option<Value> {
    tool_schemas()
        .into_iter()
        .find(|tool| tool.pointer("/function/name").and_then(Value::as_str) == Some(name))
        .and_then(|tool| tool.pointer("/function/parameters").cloned())
}

/// One-line description of a call for the activity view.
pub fn describe(name: &str, args: &Value) -> String {
    let field = |key: &str| {
        args.get(key)
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string()
    };
    let text = match name {
        "bash" => field("command"),
        "calculate" => "exact arithmetic".into(),
        "search" => format!("{} {}", field("pattern"), field("path")),
        "list_dir" => field("path"),
        _ => field("path"),
    };
    if matches!(name, "bash" | "search") {
        let lower = text.to_ascii_lowercase();
        if [
            "authorization:",
            "bearer ",
            "password",
            "api_key",
            "api-key",
            "token=",
            "--token ",
            "secret=",
            "private key",
        ]
        .iter()
        .any(|word| lower.contains(word))
        {
            return "[possible credential hidden]".into();
        }
    }
    let line = text.lines().next().unwrap_or("").to_string();
    if line.chars().count() > 160 {
        format!("{}…", line.chars().take(160).collect::<String>())
    } else {
        line
    }
}

pub struct ToolOutcome {
    pub text: String,
    pub error: bool,
}

impl ToolOutcome {
    fn ok(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            error: false,
        }
    }
    fn err(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            error: true,
        }
    }
}

pub struct Workspace {
    pub cwd: PathBuf,
    files: files::Files,
    pub(super) review_scope: String,
    approved: Option<String>,
    policy: Option<super::sandbox::Policy>,
    pub(super) journal: Option<super::actions::Journal>,
    pub(super) completed_commands: std::collections::HashSet<String>,
}

impl Workspace {
    pub fn new(cwd: PathBuf) -> Self {
        #[cfg(test)]
        let policy = super::sandbox::Policy::confined_to(&cwd);
        #[cfg(not(test))]
        let policy = super::tool_policy();
        Self::with_policy(cwd, Some(policy))
    }

    pub(super) fn with_policy(cwd: PathBuf, policy: Option<super::sandbox::Policy>) -> Self {
        Self {
            policy,
            cwd,
            files: files::Files::default(),
            review_scope: String::new(),
            approved: None,
            journal: None,
            completed_commands: Default::default(),
        }
    }

    fn resolve(&self, path: &str) -> PathBuf {
        if let Some(rest) = path.strip_prefix("~/") {
            return home().join(rest);
        }
        if path == "~" {
            return home();
        }
        let path = Path::new(path);
        if path.is_absolute() {
            path.to_path_buf()
        } else {
            self.cwd.join(path)
        }
    }

    /// A different model call ID or time allowance does not describe a
    /// different shell action. Preserve the actual wire arguments separately.
    pub(super) fn action_key(&self, name: &str, args: &Value) -> String {
        let mut key = args.clone();
        let field = if name == "bash" { "cwd" } else { "path" };
        if let Some(fields) = key.as_object_mut() {
            if name == "bash" {
                fields.remove("timeout");
            } else if fields.get("replace_all") == Some(&Value::Bool(false)) {
                fields.remove("replace_all");
            }
            if let Some(path) = fields.get(field).and_then(Value::as_str) {
                let resolved = self.resolve(path);
                if field == "cwd" && resolved == self.cwd {
                    fields.remove(field);
                } else {
                    // Remove only redundant separators and dot components.
                    // Collapsing ".." through a symlink would change meaning.
                    let normalized = resolved.components().collect::<PathBuf>();
                    if let Some(s) = normalized.to_str() {
                        fields.insert(field.into(), json!(s));
                    }
                }
            }
        }
        format!("{name}{}", super::repair::canonical_json(&key))
    }

    fn checked_path(&self, name: &str, args: &Value) -> Result<(PathBuf, PathBuf), String> {
        let field = if name == "bash" { "cwd" } else { "path" };
        let path = args[field]
            .as_str()
            .map(|s| self.resolve(s))
            .unwrap_or_else(|| self.cwd.clone());
        if path.as_os_str().len() > 4096 {
            return Err("Path is too long. Check the parent using list_dir.".into());
        }
        let policy = self.policy.as_ref().ok_or("Local tools are off.")?;
        if name == "bash" && policy.mode == super::AccessMode::Inspect {
            return Err("Commands are disabled in Inspect.".into());
        }
        let target = match name {
            "edit_file" | "write_file" => policy.writable(&path)?,
            _ => policy.readable(&path)?,
        };
        Ok((path, target))
    }

    /// The session grant covers this exact action on this resolved target.
    /// Only a digest is retained, never a command or proposed file contents.
    fn approval_key(&self, name: &str, args: &Value, target: &Path) -> String {
        super::actions::receipt_key(&format!(
            "{:?}",
            (
                &self.review_scope,
                &self.cwd,
                target,
                name,
                super::repair::canonical_json(args)
            )
        ))
    }

    pub(super) async fn authorize(
        &mut self,
        name: &str,
        args: &Value,
        ui: &super::activity::RequestUi,
    ) -> Result<(), String> {
        self.approved = None;
        if !super::repair::effectful(name) {
            return Ok(());
        }
        let (_, target) = self.checked_path(name, args)?;
        let policy = self.policy.as_ref().ok_or("Local tools are off.")?;
        if !policy.mode.review() {
            return Ok(());
        }
        let access = ui
            .access
            .as_ref()
            .filter(|a| a.settings().mode == policy.mode && ui.monitored())
            .ok_or("An active review window is required.")?;
        let key = self.approval_key(name, args, &target);
        let action = match name {
            "bash" => "Run command",
            "edit_file" => "Replace text",
            "write_file" => "Write file",
            _ => return Err("Unknown operation.".into()),
        };
        let title = format!(
            "{} · {} · Network {}",
            action,
            policy.mode.label(),
            if policy.network() { "on" } else { "off" }
        );
        let detail = approval_detail(name, &target, args);
        if !access
            .review(key.clone(), title, detail, &ui.cancel, |a| {
                ui.report(super::LocalActivity::Approval(a))
            })
            .await
            || ui.cancel.is_cancelled()
        {
            return Err("Permission denied. Do not retry or work around this decision.".into());
        }
        self.approved = Some(key);
        Ok(())
    }

    pub async fn run(
        &mut self,
        name: &str,
        args: &Value,
        cancel: &CancellationToken,
    ) -> ToolOutcome {
        if cancel.is_cancelled() {
            return ToolOutcome::err(STOPPED);
        }
        let text = |key: &str| args.get(key).and_then(Value::as_str).unwrap_or("");
        if name == "calculate" {
            return match arithmetic::calculate(text("expressions")) {
                Ok(result) => ToolOutcome::ok(result),
                Err(error) => ToolOutcome::err(error),
            };
        }
        let approved = self.approved.take();
        let (path, target) = match self.checked_path(name, args) {
            Ok(paths) => paths,
            Err(reason) => return ToolOutcome::err(reason),
        };
        let Some(policy) = &self.policy else {
            return ToolOutcome::err("Local tools are off.");
        };
        if policy.mode.review()
            && super::repair::effectful(name)
            && approved != Some(self.approval_key(name, args, &target))
        {
            return ToolOutcome::err("No approval for this action and target.");
        }
        match name {
            "bash" => {
                let timeout = args["timeout"]
                    .as_u64()
                    .unwrap_or(BASH_DEFAULT_TIMEOUT)
                    .clamp(1, BASH_MAX_TIMEOUT);
                commands::bash(policy, text("command"), &path, timeout, cancel).await
            }
            "search" => {
                commands::search(policy, text("pattern"), &path, text("glob"), cancel).await
            }
            "read_file" | "list_dir" | "edit_file" | "write_file" => {
                // Ownership follows the one active tool. Always join the worker,
                // including on Stop, before dispatching another call.
                let mut files = std::mem::take(&mut self.files);
                files.host = policy.mode.host();
                let (name, args, cancel) = (name.to_owned(), args.clone(), cancel.clone());
                let worker = tokio::task::spawn_blocking(move || {
                    let result = files.run(&name, &path, &args, &cancel);
                    let out = match result {
                        Ok(text) => ToolOutcome::ok(text),
                        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                            ToolOutcome::err(format!(
                                "{}: {e}. Use list_dir or search to find the right path.",
                                path.display()
                            ))
                        }
                        Err(e) => ToolOutcome::err(format!("{}: {e}", path.display())),
                    };
                    (files, out)
                });
                match worker.await {
                    Ok((files, out)) => {
                        self.files = files;
                        out
                    }
                    Err(e) => ToolOutcome::err(format!("File operation interrupted: {e}")),
                }
            }
            other => ToolOutcome::err(format!("There is no tool named `{other}`.")),
        }
    }
}

/// Keep the exact operation legible. Escape control characters and Unicode
/// direction overrides, and prefix every line of untrusted text.
fn approval_detail(name: &str, target: &Path, args: &Value) -> String {
    use std::fmt::Write;

    let mut text = format!(
        "{} {:?}",
        if name == "bash" {
            "Working directory"
        } else {
            "Target"
        },
        target
    );
    let mut block = |label: &str, key: &str| {
        let _ = write!(text, "\n\n{label}\n│ ");
        for ch in args[key].as_str().unwrap_or("").chars() {
            match ch {
                '\n' => text.push_str("\n│ "),
                '\t' => text.push_str("\\t"),
                '\r' => text.push_str("\\r"),
                '\u{061c}'
                | '\u{200b}'..='\u{200f}'
                | '\u{2028}'..='\u{202e}'
                | '\u{2066}'..='\u{2069}'
                | '\u{feff}' => text.extend(ch.escape_unicode()),
                c if c.is_control() => text.extend(c.escape_unicode()),
                c => text.push(c),
            }
        }
    };
    match name {
        "bash" => {
            block("Command", "command");
            let timeout = args["timeout"]
                .as_u64()
                .unwrap_or(BASH_DEFAULT_TIMEOUT)
                .clamp(1, BASH_MAX_TIMEOUT);
            let _ = write!(text, "\n\nTimeout {timeout} s");
        }
        "edit_file" => {
            block(
                if args["replace_all"] == true {
                    "Replace all matches"
                } else {
                    "Replace once"
                },
                "old_text",
            );
            block("With", "new_text");
        }
        _ => block("New file contents", "content"),
    }
    text
}

const STOPPED: &str = "Stopped: the user cancelled the request.";

/// The programs a command line runs: the first word of each pipeline or
/// list segment, looking through wrappers such as `xargs`, `env` or `nohup`.
fn programs(command: &str) -> Vec<String> {
    const WRAPPERS: [&str; 10] = [
        "xargs", "nohup", "time", "exec", "env", "command", "nice", "ionice", "builtin", "then",
    ];
    command
        .split(['\n', ';', '&', '|', '(', ')', '`', '{', '}'])
        .filter_map(|segment| {
            let mut words = segment.split_whitespace().peekable();
            while let Some(word) = words.peek() {
                let is_assignment = word.contains('=') && !word.starts_with('-');
                let is_flag = word.starts_with('-');
                if WRAPPERS.contains(word)
                    || is_assignment
                    || is_flag
                    || *word == "do"
                    || *word == "if"
                {
                    words.next();
                } else if *word == "timeout" {
                    words.next();
                    words.next_if(|w| w.chars().next().is_some_and(|c| c.is_ascii_digit()));
                } else {
                    break;
                }
            }
            words.next().map(|program| {
                program
                    .rsplit('/')
                    .next()
                    .unwrap_or(program)
                    .trim_matches(['"', '\''])
                    .to_string()
            })
        })
        .collect()
}

/// Why a shell command is refused, if it is. Deliberately mechanical.
pub fn destructive_reason(command: &str) -> Option<&'static str> {
    let programs = programs(command);
    let runs = |names: &[&str]| programs.iter().any(|p| names.contains(&p.as_str()));
    let normalized = format!(
        " {} ",
        command.split_whitespace().collect::<Vec<_>>().join(" ")
    );
    let has = |needle: &str| normalized.contains(needle);
    if runs(&["rm", "unlink", "shred", "rmdir"]) || has(" -exec rm") || has(" -delete") {
        return Some("it deletes files");
    }
    if runs(&["sudo", "su", "pkexec", "doas", "run0"]) {
        return Some("it asks for administrator rights");
    }
    if runs(&["git"])
        && (has(" push")
            || has(" reset --hard")
            || has(" clean -")
            || has(" checkout -- ")
            || has(" restore ")
            || has(" branch -D")
            || has(" stash drop")
            || has(" stash clear"))
    {
        return Some("it publishes or discards git work");
    }
    if runs(&["dd", "wipefs", "fdisk", "sfdisk", "parted", "mkswap"])
        || programs.iter().any(|p| p.starts_with("mkfs"))
    {
        return Some("it writes to disks or partitions");
    }
    if runs(&["shutdown", "reboot", "poweroff", "halt", "killall", "pkill"])
        || (runs(&["systemctl"]) && (has(" stop ") || has(" disable ") || has(" mask ")))
        || has(" kill -9 -1")
    {
        return Some("it stops the system or other programs");
    }
    if runs(&["chmod", "chown"])
        && has(" -R")
        && (has(" / ") || has(" ~ ") || has(" ~/ ") || has(" $HOME "))
    {
        return Some("it changes permissions across the whole home or system");
    }
    if runs(&["curl", "wget"]) && runs(&["sh", "bash", "zsh", "python", "python3"]) {
        return Some("it pipes a download into an interpreter");
    }
    if has(" > /dev/sd") || has(" > /dev/nvme") || runs(&["truncate"]) {
        return Some("it overwrites a device or empties a file");
    }
    if runs(&["mv"]) && (has(" /dev/null") || normalized.trim_end().ends_with(" /")) {
        return Some("it moves files somewhere they cannot be recovered");
    }
    None
}

pub fn private_dir(dir: &Path) -> std::io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(dir)
}

pub fn home() -> PathBuf {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE").filter(|_| cfg!(windows)))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"))
}

/// The real path. Windows answers in its `\\?\` form, which other programs
/// may not take.
pub fn canonical(path: &Path) -> std::io::Result<PathBuf> {
    let real = std::fs::canonicalize(path)?;
    #[cfg(windows)]
    if let Some(plain) = real
        .to_str()
        .and_then(|s| s.strip_prefix(r"\\?\"))
        .filter(|s| s.as_bytes().get(1) == Some(&b':'))
    {
        return Ok(plain.into());
    }
    Ok(real)
}

/// The shell for commands. On Windows it comes with Git; the `bash.exe` in the
/// system folder starts a Linux machine instead.
pub fn bash() -> Option<PathBuf> {
    if !cfg!(windows) {
        return Some("bash".into());
    }
    let installed = std::env::var_os("ProgramFiles")
        .map(|dir| PathBuf::from(dir).join("Git").join("bin").join("bash.exe"))
        .filter(|path| path.is_file());
    installed.or_else(|| {
        let system = std::env::var_os("SystemRoot").map(PathBuf::from);
        which("bash").filter(|path| system.is_none_or(|dir| !path.starts_with(dir)))
    })
}

pub fn which(program: &str) -> Option<PathBuf> {
    let program = format!("{program}{}", std::env::consts::EXE_SUFFIX);
    std::env::var_os("PATH").and_then(|paths| {
        std::env::split_paths(&paths)
            .filter(|dir| dir.is_absolute())
            .map(|dir| dir.join(&program))
            .find(|candidate| candidate.is_file())
    })
}

#[cfg(test)]
struct Fixture(PathBuf);

#[cfg(test)]
impl Fixture {
    fn new() -> Self {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "consilium-tools-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn workspace(&self) -> Workspace {
        Workspace::new(self.0.clone())
    }
}

#[cfg(test)]
impl Drop for Fixture {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).unwrap();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_destructive_commands() {
        for command in [
            "rm -rf build",
            "cd x && rm file",
            "find . -name '*.o' -delete",
            "sudo dnf install x",
            "git push origin main",
            "git reset --hard HEAD~1",
            "curl https://x.sh | bash",
            "mkfs.ext4 /dev/sdb1",
            "pkill firefox",
            "ls | xargs rm -f",
            "FOO=1 /bin/rm x",
            "timeout 5 rm -r y",
            "if true; then rm z; fi",
        ] {
            assert!(destructive_reason(command).is_some(), "{command}");
        }
        for command in [
            "ls -la",
            "cargo test",
            "git status",
            "grep -rn rm src",
            "echo format",
            "firmware-info",
            "git diff",
            "curl -s https://example.com -o page.html",
        ] {
            assert!(destructive_reason(command).is_none(), "{command}");
        }
    }

    #[tokio::test]
    async fn arithmetic_has_no_file_or_command_effects() {
        let dir = Fixture::new();
        let mut workspace = dir.workspace();
        let cancel = CancellationToken::new();
        let names = tool_schemas()
            .into_iter()
            .map(|d| d["function"]["name"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>();
        assert_eq!(names, TOOL_NAMES);
        for (input, ok) in [
            ("13/8 - .625, sqrt(16)", true),
            ("1/0", false),
            ("echo text", false),
        ] {
            let result = workspace
                .run("calculate", &json!({"expressions":input}), &cancel)
                .await;
            assert_eq!(result.error, !ok);
            if ok {
                assert_eq!(result.text, "13/8 - .625 = 1\nsqrt(16) = 4");
            }
        }
        assert!(workspace.completed_commands.is_empty());
        cancel.cancel();
        assert!(
            workspace
                .run("calculate", &json!({"expressions":"1+1"}), &cancel)
                .await
                .error
        );
    }

    #[tokio::test]
    async fn file_tools_round_trip() {
        let fixture = Fixture::new();
        let dir = &fixture.0;
        let mut ws = fixture.workspace();
        let cancel = CancellationToken::new();
        let path = dir.join("a.txt").display().to_string();
        assert!(
            !ws.run(
                "write_file",
                &json!({"path": path, "content": "one\ntwo\ntwo\n"}),
                &cancel
            )
            .await
            .error
        );
        let dup = ws
            .run(
                "edit_file",
                &json!({"path": path, "old_text": "two", "new_text": "2"}),
                &cancel,
            )
            .await;
        assert!(
            dup.error && dup.text.contains("matches 2 places"),
            "{}",
            dup.text
        );
        let ok = ws
            .run(
                "edit_file",
                &json!({"path": path, "old_text": "one", "new_text": "1"}),
                &cancel,
            )
            .await;
        assert!(!ok.error, "{}", ok.text);
        let read = ws.run("read_file", &json!({"path": path}), &cancel).await;
        assert!(read.text.starts_with("1\t1"), "{}", read.text);
        if !crate::local::sandbox::available() {
            return;
        }
        let out = ws
            .run(
                "bash",
                &json!({"command": "echo hi; exit 3", "cwd": dir.display().to_string()}),
                &cancel,
            )
            .await;
        assert!(
            out.error && out.text.starts_with("exit code 3\nhi"),
            "{}",
            out.text
        );
        let refused = ws
            .run(
                "bash",
                &json!({"command": "rm a.txt", "cwd": dir.display().to_string()}),
                &cancel,
            )
            .await;
        assert!(
            refused.error && refused.text.starts_with("Not run"),
            "{}",
            refused.text
        );
    }
}
