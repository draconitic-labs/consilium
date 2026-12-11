//! Live view of the coding agents running on this machine outside Consilium.
//!
//! Claude Code and Codex already record everything Consilium needs:
//! - every Claude Code session keeps `~/.claude/sessions/<pid>.json` current
//!   (name, busy/idle status, session id, working folder and inbox socket) and
//!   appends its conversation to `~/.claude/projects/<folder>/<session>.jsonl`;
//! - Codex threads append to `~/.codex/sessions/.../rollout-*.jsonl`, held
//!   open by the process (or app-server daemon) that runs them.
//!
//! Consilium only reads those files. Messages go back to an agent three ways:
//! typed into the Konsole tab that runs it (Konsole's D-Bus `sendText`,
//! exactly as if typed at the keyboard, which Konsole allows only when the
//! user turns it on), for Claude Code delivered to the session's
//! cross-session inbox socket as a message from another session, and for
//! Codex sent through its app-server daemon. Discovery reads `/proc`, so the
//! view finds agents on Linux only.

use std::collections::HashMap;
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::Serialize;
use serde_json::Value;

const TAIL_BYTES: u64 = 2 * 1024 * 1024;
const MAX_READ_BYTES: u64 = 4 * 1024 * 1024;
const MAX_EVENTS: usize = 300;
const TEXT_LIMIT: usize = 6000;
const TOOL_OUTPUT_LIMIT: usize = 900;
const SUBAGENT_RECENT: Duration = Duration::from_secs(20 * 60);
const BUSY_WINDOW: Duration = Duration::from_secs(20);
const TERMINAL_CACHE: Duration = Duration::from_secs(4);
const MAX_SEND_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AgentInfo {
    pub id: String,
    /// `claude` or `codex`.
    pub kind: String,
    pub name: String,
    /// `busy`, `idle`, `waiting` (Claude's own states), or `done`.
    pub status: String,
    pub cwd: String,
    pub pid: Option<u32>,
    pub session_id: Option<String>,
    pub parent_id: Option<String>,
    pub model: Option<String>,
    pub started_ms: Option<u64>,
    pub updated_ms: Option<u64>,
    /// Konsole tab title when Consilium can type into the agent's terminal.
    pub terminal: Option<String>,
    /// Claude Code cross-session inbox is available.
    pub inbox: bool,
    /// Konsole accepts typed input for this agent's tab. Konsole refuses it
    /// unless "Enable the security sensitive parts of the DBus API" is on.
    pub can_type: bool,
    /// Codex's app-server daemon can take a message for this thread.
    pub codex_thread: bool,
    pub has_transcript: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct FeedEvent {
    /// `user`, `assistant`, `thinking`, `tool`, `tool_result`, `message`, `system`.
    pub kind: String,
    pub text: String,
    /// Tool name for `tool` events.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub error: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Feed {
    pub events: Vec<FeedEvent>,
    /// Byte offset to pass back for the next incremental read.
    pub cursor: u64,
    /// The read started from the end of a long transcript.
    pub tail: bool,
    pub reset: bool,
}

#[derive(Debug, Clone)]
struct KonsoleRef {
    service: String,
    session: u32,
    title: String,
    can_type: bool,
}

#[derive(Debug, Clone)]
struct AgentRecord {
    info: AgentInfo,
    transcript: Option<PathBuf>,
    format: TranscriptFormat,
    konsole: Option<KonsoleRef>,
    #[cfg_attr(not(unix), allow(dead_code))]
    socket: Option<PathBuf>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TranscriptFormat {
    Claude,
    Codex,
}

#[derive(Default)]
pub struct AgentsState {
    records: Mutex<HashMap<String, AgentRecord>>,
    terminals: Mutex<Option<(Instant, HashMap<u32, KonsoleRef>)>>,
}

impl AgentsState {
    pub fn list(&self) -> Vec<AgentInfo> {
        let terminals = self.terminal_map();
        let mut records = discover_claude(&terminals);
        records.extend(discover_codex(&terminals));
        let mut infos: Vec<AgentInfo> = records.iter().map(|record| record.info.clone()).collect();
        // Newest session first, by start time: a stable order, so a card does
        // not move under the pointer each time an agent does something.
        infos.sort_by(|a, b| {
            let a_key = (
                a.parent_id.is_some(),
                std::cmp::Reverse(a.started_ms),
                &a.id,
            );
            let b_key = (
                b.parent_id.is_some(),
                std::cmp::Reverse(b.started_ms),
                &b.id,
            );
            a_key.cmp(&b_key)
        });
        *self.records.lock().expect("agents lock poisoned") = records
            .into_iter()
            .map(|record| (record.info.id.clone(), record))
            .collect();
        infos
    }

    fn record(&self, id: &str) -> Result<AgentRecord, String> {
        if let Some(record) = self.records.lock().expect("agents lock poisoned").get(id) {
            return Ok(record.clone());
        }
        self.list();
        self.records
            .lock()
            .expect("agents lock poisoned")
            .get(id)
            .cloned()
            .ok_or_else(|| "That agent is no longer running.".to_string())
    }

    pub fn feed(&self, id: &str, cursor: Option<u64>) -> Result<Feed, String> {
        let record = self.record(id)?;
        let Some(path) = record.transcript else {
            return Ok(Feed {
                events: vec![FeedEvent::system(
                    "No transcript is linked to this agent yet. Use the Terminal tab.",
                )],
                cursor: 0,
                tail: false,
                reset: true,
            });
        };
        read_feed(&path, record.format, cursor)
    }

    pub fn screen(&self, id: &str) -> Result<String, String> {
        let record = self.record(id)?;
        let konsole = record.konsole.ok_or_else(|| {
            "This agent is not running in a Konsole tab Consilium can read.".to_string()
        })?;
        qdbus(&[
            &konsole.service,
            &format!("/Sessions/{}", konsole.session),
            "org.kde.konsole.Session.getAllDisplayedText",
            "true",
        ])
    }

    /// Types `text` into the agent's terminal and presses Enter.
    pub fn type_into_terminal(&self, id: &str, text: &str, submit: bool) -> Result<String, String> {
        validate_send_text(text)?;
        let konsole = self.typing_target(id)?;
        let path = format!("/Sessions/{}", konsole.session);
        if !text.is_empty() {
            // Bracketed paste keeps a multi-line message in the input box
            // instead of submitting it at the first newline. Both Claude Code
            // and Codex enable bracketed paste in their terminal UIs.
            let pasted = format!("\x1b[200~{}\x1b[201~", terminal_safe(text));
            qdbus(&[
                &konsole.service,
                &path,
                "org.kde.konsole.Session.sendText",
                &pasted,
            ])
            .map_err(konsole_input_error)?;
        }
        if submit {
            std::thread::sleep(Duration::from_millis(180));
            qdbus(&[
                &konsole.service,
                &path,
                "org.kde.konsole.Session.sendText",
                "\r",
            ])
            .map_err(konsole_input_error)?;
        }
        Ok(format!("Typed into {}.", konsole.title))
    }

    /// Sends one named key (Enter, Escape, arrows, digits) to the terminal.
    /// Escape on a Codex thread interrupts its turn through the daemon when
    /// the terminal cannot be typed into.
    pub fn press_key(&self, id: &str, key: &str) -> Result<String, String> {
        let sequence = match key {
            "enter" => "\r",
            "escape" => "\x1b",
            "up" => "\x1b[A",
            "down" => "\x1b[B",
            "tab" => "\t",
            "shift-tab" => "\x1b[Z",
            "1" | "2" | "3" | "4" | "y" | "n" => key,
            _ => return Err(format!("Unsupported key: {key}")),
        };
        let record = self.record(id)?;
        if key == "escape" && record.info.codex_thread && !record.info.can_type {
            return self.interrupt_codex(id);
        }
        let konsole = self.typing_target(id)?;
        qdbus(&[
            &konsole.service,
            &format!("/Sessions/{}", konsole.session),
            "org.kde.konsole.Session.sendText",
            sequence,
        ])
        .map(|_| String::new())
        .map_err(konsole_input_error)
    }

    fn typing_target(&self, id: &str) -> Result<KonsoleRef, String> {
        let record = self.record(id)?;
        let konsole = record.konsole.ok_or_else(|| {
            "This agent is not running in a Konsole tab Consilium can reach.".to_string()
        })?;
        if !konsole.can_type {
            return Err(konsole_input_error(String::new()));
        }
        // Once the agent exits, its tab's shell takes the keys, and typed
        // text would run as a command there.
        let path = format!("/Sessions/{}", konsole.session);
        let read = |method: &str| {
            qdbus(&[&konsole.service, &path, method])
                .ok()
                .and_then(|value| value.trim().parse::<i64>().ok())
        };
        let alive = record
            .info
            .pid
            .is_none_or(|pid| Path::new(&format!("/proc/{pid}")).exists());
        match (
            alive,
            read("org.kde.konsole.Session.foregroundProcessId"),
            read("org.kde.konsole.Session.processId"),
        ) {
            (true, Some(foreground), Some(shell)) if foreground > 0 && foreground != shell => {
                Ok(konsole)
            }
            _ => Err("Not typed: the agent is no longer in the foreground of its Konsole tab, so the text would reach the shell.".to_string()),
        }
    }

    /// Sends `text` to a Codex thread through the app-server daemon. The
    /// turn shows in the thread's terminal as if it had been typed there.
    pub fn send_codex(&self, id: &str, text: &str) -> Result<String, String> {
        validate_send_text(text)?;
        if text.trim().is_empty() {
            return Err("Write a message first.".to_string());
        }
        let thread = self.codex_thread_id(id)?;
        codex_send(&thread, text)
    }

    pub fn interrupt_codex(&self, id: &str) -> Result<String, String> {
        let thread = self.codex_thread_id(id)?;
        codex_interrupt(&thread)
    }

    fn codex_thread_id(&self, id: &str) -> Result<String, String> {
        let record = self.record(id)?;
        if record.info.kind != "codex" {
            return Err("That agent is not a Codex thread.".to_string());
        }
        record
            .info
            .session_id
            .ok_or_else(|| "No Codex thread is linked to this agent yet.".to_string())
    }

    /// Delivers `text` to a Claude Code session's inbox as a cross-session
    /// message. Claude sees it as coming from another session, so it cannot
    /// approve permission prompts; a session that bypasses permissions shows
    /// an approval dialog in its terminal before it reads the message.
    #[cfg(unix)]
    pub fn send_inbox_message(&self, id: &str, text: &str) -> Result<String, String> {
        use std::io::Write;
        use std::os::unix::net::UnixStream;

        validate_send_text(text)?;
        if text.trim().is_empty() {
            return Err("Write a message first.".to_string());
        }
        let record = self.record(id)?;
        let socket = record
            .socket
            .ok_or_else(|| "This agent has no cross-session inbox.".to_string())?;
        // The session's token goes only to a socket this user made.
        own_socket(&socket)?;
        let session_id = record.info.session_id.clone().unwrap_or_default();
        let mut stream = UnixStream::connect(&socket)
            .map_err(|error| format!("Could not connect to the inbox: {error}"))?;
        stream
            .set_read_timeout(Some(Duration::from_millis(2500)))
            .map_err(|error| error.to_string())?;
        let mut frames = String::new();
        if let Some(token) = record.info.pid.and_then(peer_token) {
            frames.push_str(&serde_json::json!({ "type": "auth", "token": token }).to_string());
            frames.push('\n');
        }
        let msg_id = random_uuid();
        // Claude Code adds its own cross-session framing. This note gives no
        // reply address on purpose: Consilium is not a session, it reads the
        // transcript, so a SendMessage reply would only reach the wrong place.
        let body = format!(
            "(Sent from the Consilium desktop app on this computer. Consilium is not a Claude session and has no inbox; it shows this session's transcript, so answer here rather than with SendMessage.)\n\n{text}"
        );
        let frame = serde_json::json!({
            "msgV": 1,
            "msg_id": msg_id,
            "type": "user",
            "message": { "role": "user", "content": body },
            "priority": "next",
            "session_id": session_id,
        });
        frames.push_str(&frame.to_string());
        frames.push('\n');
        stream
            .write_all(frames.as_bytes())
            .map_err(|error| format!("Could not write to the inbox: {error}"))?;
        let _ = stream.shutdown(std::net::Shutdown::Write);

        let mut receipts = String::new();
        let _ = BufReader::new(stream).read_line(&mut receipts);
        let status = serde_json::from_str::<Value>(receipts.trim())
            .ok()
            .and_then(|value| {
                value
                    .get("status")
                    .and_then(Value::as_str)
                    .map(str::to_string)
            });
        Ok(match status.as_deref() {
            Some("delivered") => "Delivered to the session's inbox.".to_string(),
            Some("held") => {
                "The session is holding the message: approve it in its terminal.".to_string()
            }
            Some(other) => format!("The session answered: {other}."),
            None => "Sent to the session's inbox.".to_string(),
        })
    }

    #[cfg(not(unix))]
    pub fn send_inbox_message(&self, _id: &str, _text: &str) -> Result<String, String> {
        Err("Cross-session inbox delivery is implemented for Linux and macOS.".to_string())
    }

    fn terminal_map(&self) -> HashMap<u32, KonsoleRef> {
        let mut cache = self.terminals.lock().expect("terminal cache lock poisoned");
        if let Some((at, map)) = cache.as_ref() {
            if at.elapsed() < TERMINAL_CACHE {
                return map.clone();
            }
        }
        let map = konsole_sessions();
        *cache = Some((Instant::now(), map.clone()));
        map
    }
}

/// Text as it may be pasted into a terminal: no escape or other control
/// characters (8-bit ones included) that could end the bracketed paste or
/// drive the terminal, only tabs and line breaks.
fn terminal_safe(text: &str) -> String {
    text.chars()
        .filter(|c| matches!(c, '\t' | '\n' | '\r') || !c.is_control())
        .collect()
}

/// Opens a terminal running `claude` or `codex` in `cwd`: a Konsole tab when
/// Konsole is installed (the Agents view can then show and type into it),
/// otherwise the first terminal emulator found. The new agent appears in the
/// list on the next refresh.
#[cfg(unix)]
pub fn launch_in_terminal(kind: &str, cwd: &str) -> Result<String, String> {
    let program = match kind {
        "claude" => "claude",
        "codex" => "codex",
        _ => return Err(format!("Unknown agent kind: {kind}")),
    };
    let cwd = cwd.trim();
    let dir = match cwd.strip_prefix('~') {
        _ if cwd.is_empty() => home_dir(),
        Some(rest) => home_dir().join(rest.trim_start_matches('/')),
        None => PathBuf::from(cwd),
    };
    if !dir.is_dir() {
        return Err(format!("{} is not a folder.", dir.display()));
    }
    let script = format!(
        "cd {} && {program}; exec bash",
        crate::shell_quote(&dir.display().to_string())
    );
    let title = match kind {
        "claude" => "Claude Code",
        _ => "Codex",
    };
    for terminal in [
        "konsole",
        "gnome-terminal",
        "kitty",
        "alacritty",
        "wezterm",
        "xfce4-terminal",
        "mate-terminal",
        "x-terminal-emulator",
        "xterm",
    ] {
        let (Some(bin), Some(args)) = (
            crate::find_binary(terminal, &[]),
            crate::terminal_launch_args(terminal, title, &dir, &script),
        ) else {
            continue;
        };
        let mut command = Command::new(&bin);
        command.args(&args);
        for (key, _) in std::env::vars_os() {
            if carries_a_key(&key.to_string_lossy()) {
                command.env_remove(&key);
            }
        }
        if command.spawn().is_ok() {
            return Ok(format!(
                "Started {program} in {terminal} in {}.",
                dir.display()
            ));
        }
    }
    Err("No supported terminal emulator was found.".to_string())
}

/// Variables an agent started from Consilium does not inherit: the cloud API
/// keys Consilium loaded from its settings, among other credentials. The
/// SSH agent and the display's authority stay, as a terminal needs them.
#[cfg(unix)]
fn carries_a_key(name: &str) -> bool {
    grok_chat_core::local::sandbox::looks_secret(name)
        && !matches!(name, "SSH_AUTH_SOCK" | "XAUTHORITY" | "ICEAUTHORITY")
}

#[cfg(not(unix))]
pub fn launch_in_terminal(_kind: &str, _cwd: &str) -> Result<String, String> {
    Err("Starting agents from Consilium is implemented for Linux.".to_string())
}

fn validate_send_text(text: &str) -> Result<(), String> {
    if text.len() > MAX_SEND_BYTES {
        return Err("That message is too long to type into a terminal (64 KiB limit).".to_string());
    }
    Ok(())
}

impl FeedEvent {
    fn new(kind: &str, text: impl Into<String>) -> Self {
        Self {
            kind: kind.to_string(),
            text: text.into(),
            name: None,
            error: false,
            at: None,
        }
    }

    fn system(text: &str) -> Self {
        Self::new("system", text)
    }
}

// ---------------------------------------------------------------- discovery

fn home_dir() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"))
}

fn claude_dir() -> PathBuf {
    std::env::var_os("CLAUDE_CONFIG_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| home_dir().join(".claude"))
}

fn codex_dir() -> PathBuf {
    std::env::var_os("CODEX_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home_dir().join(".codex"))
}

/// Claude Code names a project's transcript folder after its working folder,
/// with every character other than an ASCII letter or digit replaced by `-`.
fn claude_project_slug(cwd: &str) -> String {
    cwd.chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
}

fn proc_start_token(pid: u32) -> Option<String> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // The command name (field 2) may contain spaces; fields resume after ')'.
    let rest = &stat[stat.rfind(')')? + 2..];
    rest.split_whitespace().nth(19).map(str::to_string)
}

fn modified_ms(path: &Path) -> Option<u64> {
    let modified = std::fs::metadata(path).ok()?.modified().ok()?;
    modified
        .duration_since(UNIX_EPOCH)
        .ok()
        .map(|duration| duration.as_millis() as u64)
}

fn recently_modified(path: &Path, window: Duration) -> bool {
    std::fs::metadata(path)
        .and_then(|metadata| metadata.modified())
        .ok()
        .and_then(|modified| SystemTime::now().duration_since(modified).ok())
        .is_some_and(|age| age < window)
}

fn discover_claude(terminals: &HashMap<u32, KonsoleRef>) -> Vec<AgentRecord> {
    let sessions_dir = claude_dir().join("sessions");
    let Ok(entries) = std::fs::read_dir(&sessions_dir) else {
        return Vec::new();
    };
    let mut records = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
            continue;
        }
        let Ok(raw) = std::fs::read_to_string(&path) else {
            continue;
        };
        let Ok(value) = serde_json::from_str::<Value>(&raw) else {
            continue;
        };
        let Some(pid) = value
            .get("pid")
            .and_then(Value::as_u64)
            .map(|pid| pid as u32)
        else {
            continue;
        };
        // The registry can outlive its process; a recycled PID has a
        // different kernel start token.
        let live = match value.get("procStart").and_then(Value::as_str) {
            Some(expected) => proc_start_token(pid).as_deref() == Some(expected),
            None => Path::new(&format!("/proc/{pid}")).exists(),
        };
        if !live {
            continue;
        }
        let text = |key: &str| value.get(key).and_then(Value::as_str).map(str::to_string);
        let cwd = text("cwd").unwrap_or_default();
        let session_id = text("sessionId");
        let project_dir = claude_dir()
            .join("projects")
            .join(claude_project_slug(&cwd));
        let transcript = session_id
            .as_ref()
            .map(|id| project_dir.join(format!("{id}.jsonl")))
            .filter(|path| path.exists());
        let socket = text("messagingSocketPath").map(PathBuf::from);
        let konsole = konsole_for(pid, terminals);
        let id = format!("claude:{pid}");
        let kind_label = text("kind").unwrap_or_else(|| "interactive".to_string());
        let name = text("name").unwrap_or_else(|| format!("Claude Code ({kind_label})"));
        records.push(AgentRecord {
            info: AgentInfo {
                id: id.clone(),
                kind: "claude".to_string(),
                name,
                status: text("status").unwrap_or_else(|| "unknown".to_string()),
                cwd: cwd.clone(),
                pid: Some(pid),
                session_id: session_id.clone(),
                parent_id: None,
                model: transcript.as_deref().and_then(claude_model),
                started_ms: value.get("startedAt").and_then(Value::as_u64),
                updated_ms: transcript.as_deref().and_then(modified_ms),
                terminal: konsole.as_ref().map(|k| k.title.clone()),
                inbox: socket.as_ref().is_some_and(|path| path.exists()),
                can_type: konsole.as_ref().is_some_and(|k| k.can_type),
                codex_thread: false,
                has_transcript: transcript.is_some(),
            },
            transcript,
            format: TranscriptFormat::Claude,
            konsole,
            socket,
        });
        if let Some(session_id) = session_id {
            records.extend(claude_subagents(&project_dir, &session_id, &id, &cwd));
        }
    }
    records
}

fn claude_subagents(
    project_dir: &Path,
    session_id: &str,
    parent: &str,
    cwd: &str,
) -> Vec<AgentRecord> {
    let dir = project_dir.join(session_id).join("subagents");
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut records = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("jsonl")
            || !recently_modified(&path, SUBAGENT_RECENT)
        {
            continue;
        }
        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or_default()
            .to_string();
        let meta = std::fs::read_to_string(dir.join(format!("{stem}.meta.json")))
            .ok()
            .and_then(|raw| serde_json::from_str::<Value>(&raw).ok());
        let meta_text = |key: &str| {
            meta.as_ref()
                .and_then(|m| m.get(key))
                .and_then(Value::as_str)
                .map(str::to_string)
        };
        let description = meta_text("description").unwrap_or_else(|| stem.clone());
        let agent_type = meta_text("agentType").unwrap_or_else(|| "subagent".to_string());
        records.push(AgentRecord {
            info: AgentInfo {
                id: format!("claude-sub:{session_id}:{stem}"),
                kind: "claude".to_string(),
                name: format!("{description} · {agent_type}"),
                status: if recently_modified(&path, BUSY_WINDOW) {
                    "busy"
                } else {
                    "idle"
                }
                .to_string(),
                cwd: cwd.to_string(),
                pid: None,
                session_id: None,
                parent_id: Some(parent.to_string()),
                model: meta_text("model"),
                started_ms: None,
                updated_ms: modified_ms(&path),
                terminal: None,
                inbox: false,
                can_type: false,
                codex_thread: false,
                has_transcript: true,
            },
            transcript: Some(path),
            format: TranscriptFormat::Claude,
            konsole: None,
            socket: None,
        });
    }
    records
}

fn claude_model(path: &Path) -> Option<String> {
    let (lines, _) = read_tail_lines(path, 256 * 1024).ok()?;
    lines.iter().rev().find_map(|line| {
        let value: Value = serde_json::from_str(line).ok()?;
        (value.get("type")?.as_str()? == "assistant")
            .then(|| {
                value
                    .pointer("/message/model")?
                    .as_str()
                    .map(str::to_string)
            })
            .flatten()
    })
}

#[derive(Debug, Clone)]
struct CodexProcess {
    pid: u32,
    args: Vec<String>,
    cwd: String,
    start_ticks: u64,
    rollouts: Vec<PathBuf>,
}

#[derive(Debug, Clone)]
struct CodexThread {
    id: String,
    path: PathBuf,
    cwd: String,
    started: String,
    thread_source: String,
    parent: Option<String>,
    nickname: Option<String>,
}

fn discover_codex(terminals: &HashMap<u32, KonsoleRef>) -> Vec<AgentRecord> {
    let processes = codex_processes();
    let mut threads: HashMap<String, CodexThread> = HashMap::new();
    let mut thread_owner: HashMap<String, u32> = HashMap::new();
    for process in &processes {
        for rollout in &process.rollouts {
            if let Some(thread) = read_codex_meta(rollout) {
                if !is_daemon(process) {
                    thread_owner.insert(thread.id.clone(), process.pid);
                }
                threads.entry(thread.id.clone()).or_insert(thread);
            }
        }
    }

    // A terminal Codex client runs its threads inside the shared app-server
    // daemon, so link each client to the daemon's main thread in its folder,
    // choosing the thread whose start is nearest after the client's start.
    let clients: Vec<&CodexProcess> = processes
        .iter()
        .filter(|process| !is_daemon(process) && process.rollouts.is_empty())
        .collect();
    let mut claimed: Vec<String> = thread_owner.keys().cloned().collect();
    let mut client_thread: HashMap<u32, String> = HashMap::new();
    let boot_ms = boot_time_ms();
    for client in &clients {
        let client_start = boot_ms + client.start_ticks * 1000 / CLOCK_TICKS_PER_SECOND;
        let best = threads
            .values()
            .filter(|thread| {
                thread.thread_source == "user"
                    && thread.cwd == client.cwd
                    && !claimed.contains(&thread.id)
            })
            .min_by_key(|thread| {
                let started = parse_rfc3339_ms(&thread.started).unwrap_or(0);
                if started + 5_000 >= client_start {
                    started - client_start.min(started)
                } else {
                    u64::MAX / 2 + (client_start - started)
                }
            })
            .map(|thread| thread.id.clone());
        if let Some(thread_id) = best {
            claimed.push(thread_id.clone());
            client_thread.insert(client.pid, thread_id);
        }
    }
    for (pid, thread) in &client_thread {
        thread_owner.insert(thread.clone(), *pid);
    }

    let mut records = Vec::new();
    for process in processes.iter().filter(|process| !is_daemon(process)) {
        let thread = client_thread
            .get(&process.pid)
            .or_else(|| {
                thread_owner
                    .iter()
                    .find(|(id, pid)| {
                        **pid == process.pid && threads.get(*id).is_some_and(|t| t.parent.is_none())
                    })
                    .map(|(id, _)| id)
            })
            .and_then(|id| threads.get(id));
        let konsole = konsole_for(process.pid, terminals);
        let mode = if process.args.get(1).map(String::as_str) == Some("exec") {
            "exec"
        } else {
            "terminal"
        };
        records.push(codex_record(
            format!("codex:{}", process.pid),
            thread,
            Some(process.pid),
            process.cwd.clone(),
            None,
            konsole,
            mode,
        ));
    }
    for thread in threads.values() {
        if thread_owner.contains_key(&thread.id) && thread.parent.is_none() {
            continue;
        }
        let parent_id = thread.parent.as_ref().map(|parent| {
            thread_owner
                .get(parent)
                .map(|pid| format!("codex:{pid}"))
                .unwrap_or_else(|| format!("codex-thread:{parent}"))
        });
        records.push(codex_record(
            format!("codex-thread:{}", thread.id),
            Some(thread),
            None,
            thread.cwd.clone(),
            parent_id,
            None,
            "thread",
        ));
    }
    records
}

fn codex_record(
    id: String,
    thread: Option<&CodexThread>,
    pid: Option<u32>,
    cwd: String,
    parent_id: Option<String>,
    konsole: Option<KonsoleRef>,
    mode: &str,
) -> AgentRecord {
    let transcript = thread.map(|thread| thread.path.clone());
    let summary = transcript.as_deref().map(codex_summary).unwrap_or_default();
    let name = match (
        thread.and_then(|t| t.nickname.clone()),
        summary.title.clone(),
    ) {
        (Some(nickname), _) => format!("{nickname} · Codex subagent"),
        (None, Some(title)) => title,
        (None, None) => format!("Codex ({mode})"),
    };
    let busy = summary.running
        || transcript
            .as_deref()
            .is_some_and(|path| recently_modified(path, BUSY_WINDOW));
    AgentRecord {
        info: AgentInfo {
            id,
            kind: "codex".to_string(),
            name,
            status: if busy { "busy" } else { "idle" }.to_string(),
            cwd,
            pid,
            session_id: thread.map(|t| t.id.clone()),
            parent_id,
            model: summary.model,
            started_ms: thread.and_then(|t| parse_rfc3339_ms(&t.started)),
            updated_ms: transcript.as_deref().and_then(modified_ms),
            terminal: konsole.as_ref().map(|k| k.title.clone()),
            inbox: false,
            can_type: konsole.as_ref().is_some_and(|k| k.can_type),
            codex_thread: thread.is_some() && codex_daemon_available(),
            has_transcript: transcript.is_some(),
        },
        transcript,
        format: TranscriptFormat::Codex,
        konsole,
        socket: None,
    }
}

fn is_daemon(process: &CodexProcess) -> bool {
    process.args.iter().any(|arg| arg == "app-server")
}

/// Whether this user runs process `pid`; other accounts' agents are theirs.
fn own_process(pid: u32) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let uid = |path: String| std::fs::metadata(path).map(|m| m.uid()).ok();
        uid(format!("/proc/{pid}")).is_some_and(|owner| Some(owner) == uid("/proc/self".into()))
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
        false
    }
}

fn codex_processes() -> Vec<CodexProcess> {
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    let sessions_root = codex_dir().join("sessions");
    let mut processes = Vec::new();
    for entry in entries.flatten() {
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|name| name.parse::<u32>().ok())
        else {
            continue;
        };
        let Ok(comm) = std::fs::read_to_string(format!("/proc/{pid}/comm")) else {
            continue;
        };
        if comm.trim() != "codex" || !own_process(pid) {
            continue;
        }
        let args: Vec<String> = std::fs::read(format!("/proc/{pid}/cmdline"))
            .unwrap_or_default()
            .split(|byte| *byte == 0)
            .filter(|part| !part.is_empty())
            .map(|part| String::from_utf8_lossy(part).into_owned())
            .collect();
        // Skip helper processes: MCP servers, the daemon's pid loop, updaters.
        if args
            .iter()
            .any(|arg| arg == "mcp-server" || arg == "pid-update-loop" || arg.contains("updater"))
        {
            continue;
        }
        let cwd = std::fs::read_link(format!("/proc/{pid}/cwd"))
            .map(|path| path.display().to_string())
            .unwrap_or_default();
        let start_ticks = std::fs::read_to_string(format!("/proc/{pid}/stat"))
            .ok()
            .and_then(|stat| {
                let rest = stat[stat.rfind(')')? + 2..].to_string();
                rest.split_whitespace().nth(19)?.parse().ok()
            })
            .unwrap_or(0);
        let mut rollouts = Vec::new();
        if let Ok(fds) = std::fs::read_dir(format!("/proc/{pid}/fd")) {
            for fd in fds.flatten() {
                if let Ok(target) = std::fs::read_link(fd.path()) {
                    let is_rollout = target.starts_with(&sessions_root)
                        && target
                            .file_name()
                            .and_then(|name| name.to_str())
                            .is_some_and(|name| {
                                name.starts_with("rollout-") && name.ends_with(".jsonl")
                            });
                    if is_rollout && !rollouts.contains(&target) {
                        rollouts.push(target);
                    }
                }
            }
        }
        processes.push(CodexProcess {
            pid,
            args,
            cwd,
            start_ticks,
            rollouts,
        });
    }
    processes
}

fn read_first_line(path: &Path, limit: u64) -> Option<String> {
    let file = File::open(path).ok()?;
    let mut line = String::new();
    BufReader::new(file.take(limit)).read_line(&mut line).ok()?;
    Some(line)
}

fn read_codex_meta(path: &Path) -> Option<CodexThread> {
    let line = read_first_line(path, 4 * 1024 * 1024)?;
    let value: Value = serde_json::from_str(line.trim()).ok()?;
    let payload = value.get("payload")?;
    let text = |pointer: &str| {
        payload
            .pointer(pointer)
            .and_then(Value::as_str)
            .map(str::to_string)
    };
    Some(CodexThread {
        id: text("/id")?,
        path: path.to_path_buf(),
        cwd: text("/cwd").unwrap_or_default(),
        started: text("/timestamp").unwrap_or_default(),
        thread_source: text("/thread_source").unwrap_or_else(|| "user".to_string()),
        parent: text("/parent_thread_id"),
        nickname: text("/agent_nickname")
            .or_else(|| text("/source/subagent/thread_spawn/agent_nickname")),
    })
}

#[derive(Default)]
struct CodexSummary {
    title: Option<String>,
    model: Option<String>,
    running: bool,
}

fn codex_summary(path: &Path) -> CodexSummary {
    let mut summary = CodexSummary::default();
    // The thread's first real request names it; its first turn names the model.
    if let Ok(file) = File::open(path) {
        for line in BufReader::new(file.take(2 * 1024 * 1024))
            .lines()
            .map_while(Result::ok)
        {
            let Ok(value) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            if summary.title.is_none() {
                summary.title = codex_user_text(&value).map(|text| one_line(&text, 70));
            }
            if summary.model.is_none()
                && value.get("type").and_then(Value::as_str) == Some("turn_context")
            {
                summary.model = value
                    .pointer("/payload/model")
                    .and_then(Value::as_str)
                    .map(str::to_string);
            }
            if summary.title.is_some() && summary.model.is_some() {
                break;
            }
        }
    }
    if let Ok((lines, _)) = read_tail_lines(path, 256 * 1024) {
        for line in lines.iter().rev() {
            let Ok(value) = serde_json::from_str::<Value>(line) else {
                continue;
            };
            if value.get("type").and_then(Value::as_str) == Some("turn_context") {
                if let Some(model) = value.pointer("/payload/model").and_then(Value::as_str) {
                    summary.model = Some(model.to_string());
                }
            }
            if value.get("type").and_then(Value::as_str) == Some("event_msg") {
                match value.pointer("/payload/type").and_then(Value::as_str) {
                    Some("task_started") => {
                        summary.running = true;
                        break;
                    }
                    Some("task_complete" | "turn_aborted") => break,
                    _ => {}
                }
            }
        }
    }
    summary
}

fn codex_user_text(value: &Value) -> Option<String> {
    if value.get("type")?.as_str()? != "response_item" {
        return None;
    }
    let payload = value.get("payload")?;
    if payload.get("type")?.as_str()? != "message" || payload.get("role")?.as_str()? != "user" {
        return None;
    }
    let text = content_text(payload.get("content")?);
    let trimmed = text.trim_start();
    // Codex injects folder instructions and environment context as user
    // messages wrapped in tags; they are not the person's request.
    if trimmed.is_empty() || trimmed.starts_with('<') || trimmed.starts_with("# AGENTS.md") {
        return None;
    }
    Some(text)
}

// ---------------------------------------------------------------- terminals

fn qdbus(args: &[&str]) -> Result<String, String> {
    let output = Command::new("qdbus")
        .args(args)
        .output()
        .map_err(|error| format!("qdbus is unavailable: {error}"))?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_string());
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// Map of shell PID -> Konsole tab for every Konsole window on the session bus.
fn konsole_sessions() -> HashMap<u32, KonsoleRef> {
    let mut map = HashMap::new();
    let Ok(services) = qdbus(&[]) else {
        return map;
    };
    for service in services
        .lines()
        .map(str::trim)
        .filter(|line| line.starts_with("org.kde.konsole-"))
    {
        let Ok(paths) = qdbus(&[service]) else {
            continue;
        };
        let mut can_type = None;
        for path in paths.lines().map(str::trim) {
            let Some(session) = path
                .strip_prefix("/Sessions/")
                .and_then(|n| n.parse::<u32>().ok())
            else {
                continue;
            };
            let Some(shell) = qdbus(&[service, path, "org.kde.konsole.Session.processId"])
                .ok()
                .and_then(|pid| pid.trim().parse::<u32>().ok())
            else {
                continue;
            };
            let title = qdbus(&[service, path, "org.kde.konsole.Session.title", "1"])
                .map(|title| title.trim().to_string())
                .unwrap_or_default();
            // Sending an empty string types nothing; it only reveals whether
            // this Konsole allows input over D-Bus at all.
            let can_type = *can_type.get_or_insert_with(|| {
                qdbus(&[service, path, "org.kde.konsole.Session.sendText", ""]).is_ok()
            });
            map.insert(
                shell,
                KonsoleRef {
                    service: service.to_string(),
                    session,
                    title: if title.is_empty() {
                        format!("Konsole tab {session}")
                    } else {
                        format!("Konsole tab {session} ({title})")
                    },
                    can_type,
                },
            );
        }
    }
    map
}

fn konsole_input_error(error: String) -> String {
    if error.is_empty() || error.contains("AccessDenied") || error.contains("Security sensitive") {
        "Konsole does not let other programs type into its tabs. To allow it, turn on Konsole \u{203a} Settings \u{203a} Configure Konsole \u{203a} General \u{203a} \"Enable the security sensitive parts of the DBus API\", then restart Konsole. That lets every program in your session type into Konsole, so leave it off unless you need it.".to_string()
    } else {
        error
    }
}

#[cfg(unix)]
fn codex_daemon_available() -> bool {
    crate::codex_rpc::daemon_available()
}
#[cfg(unix)]
fn codex_send(thread: &str, text: &str) -> Result<String, String> {
    crate::codex_rpc::send_to_thread(thread, text)
}
#[cfg(unix)]
fn codex_interrupt(thread: &str) -> Result<String, String> {
    crate::codex_rpc::interrupt_thread(thread)
}
#[cfg(not(unix))]
fn codex_daemon_available() -> bool {
    false
}
#[cfg(not(unix))]
fn codex_send(_thread: &str, _text: &str) -> Result<String, String> {
    Err("Codex daemon delivery is implemented for Linux and macOS.".to_string())
}
#[cfg(not(unix))]
fn codex_interrupt(_thread: &str) -> Result<String, String> {
    Err("Codex daemon delivery is implemented for Linux and macOS.".to_string())
}

fn parent_pid(pid: u32) -> Option<u32> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let rest = &stat[stat.rfind(')')? + 2..];
    rest.split_whitespace().nth(1)?.parse().ok()
}

/// The Konsole tab whose shell is an ancestor of `pid`.
fn konsole_for(pid: u32, terminals: &HashMap<u32, KonsoleRef>) -> Option<KonsoleRef> {
    let mut current = pid;
    for _ in 0..6 {
        if let Some(found) = terminals.get(&current) {
            return Some(found.clone());
        }
        current = parent_pid(current)?;
        if current <= 1 {
            return None;
        }
    }
    None
}

// ---------------------------------------------------------------- transcripts

/// Reads complete lines from the last `bytes` of a file. Returns the lines and
/// the offset just past the last complete line.
fn read_tail_lines(path: &Path, bytes: u64) -> std::io::Result<(Vec<String>, u64)> {
    let mut file = File::open(path)?;
    let len = file.metadata()?.len();
    let start = len.saturating_sub(bytes);
    file.seek(SeekFrom::Start(start))?;
    let mut buffer = Vec::new();
    file.take(len - start).read_to_end(&mut buffer)?;
    let mut slice = &buffer[..];
    if start > 0 {
        match slice.iter().position(|byte| *byte == b'\n') {
            Some(newline) => slice = &slice[newline + 1..],
            None => return Ok((Vec::new(), len)),
        }
    }
    let complete = slice
        .iter()
        .rposition(|byte| *byte == b'\n')
        .map_or(0, |i| i + 1);
    let consumed = len - (slice.len() - complete) as u64;
    let lines = String::from_utf8_lossy(&slice[..complete])
        .lines()
        .map(str::to_string)
        .collect();
    Ok((lines, consumed))
}

fn read_feed(path: &Path, format: TranscriptFormat, cursor: Option<u64>) -> Result<Feed, String> {
    let len = std::fs::metadata(path)
        .map_err(|error| error.to_string())?
        .len();
    let (lines, next, tail, reset) = match cursor {
        Some(cursor) if cursor <= len => {
            let mut file = File::open(path).map_err(|error| error.to_string())?;
            file.seek(SeekFrom::Start(cursor))
                .map_err(|error| error.to_string())?;
            let mut buffer = Vec::new();
            file.take(MAX_READ_BYTES)
                .read_to_end(&mut buffer)
                .map_err(|error| error.to_string())?;
            let complete = buffer
                .iter()
                .rposition(|byte| *byte == b'\n')
                .map_or(0, |i| i + 1);
            let lines = String::from_utf8_lossy(&buffer[..complete])
                .lines()
                .map(str::to_string)
                .collect::<Vec<_>>();
            (lines, cursor + complete as u64, false, false)
        }
        _ => {
            let (lines, next) =
                read_tail_lines(path, TAIL_BYTES).map_err(|error| error.to_string())?;
            (lines, next, len > TAIL_BYTES, true)
        }
    };
    let mut events = Vec::new();
    for line in &lines {
        let Ok(value) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        match format {
            TranscriptFormat::Claude => claude_events(&value, &mut events),
            TranscriptFormat::Codex => codex_events(&value, &mut events),
        }
    }
    if events.len() > MAX_EVENTS {
        events.drain(..events.len() - MAX_EVENTS);
    }
    Ok(Feed {
        events,
        cursor: next,
        tail,
        reset,
    })
}

fn clip(text: &str, limit: usize) -> String {
    if text.len() <= limit {
        return text.to_string();
    }
    let mut end = limit;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &text[..end])
}

fn one_line(text: &str, limit: usize) -> String {
    clip(
        text.split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .as_str(),
        limit,
    )
}

fn content_text(content: &Value) -> String {
    match content {
        Value::String(text) => text.clone(),
        Value::Array(parts) => parts
            .iter()
            .filter_map(|part| {
                part.get("text")
                    .and_then(Value::as_str)
                    .or_else(|| part.as_str())
            })
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// One-line summary of a tool call's input, preferring the field a person
/// would want to see (command, path, pattern, description, URL...).
fn tool_summary(input: &Value) -> String {
    for key in [
        "command",
        "cmd",
        "file_path",
        "path",
        "pattern",
        "query",
        "url",
        "description",
        "prompt",
        "skill",
    ] {
        if let Some(text) = input.get(key).and_then(Value::as_str) {
            return one_line(text, 240);
        }
    }
    match input {
        Value::String(text) => one_line(text, 240),
        Value::Null => String::new(),
        other => one_line(&other.to_string(), 240),
    }
}

fn timestamp(value: &Value) -> Option<String> {
    value
        .get("timestamp")
        .and_then(Value::as_str)
        .map(str::to_string)
}

fn claude_events(value: &Value, events: &mut Vec<FeedEvent>) {
    let at = timestamp(value);
    let push = |events: &mut Vec<FeedEvent>, mut event: FeedEvent| {
        event.at = at.clone();
        events.push(event);
    };
    match value.get("type").and_then(Value::as_str) {
        Some("assistant") => {
            let Some(content) = value.pointer("/message/content") else {
                return;
            };
            let Some(blocks) = content.as_array() else {
                let text = content_text(content);
                if !text.trim().is_empty() {
                    push(events, FeedEvent::new("assistant", clip(&text, TEXT_LIMIT)));
                }
                return;
            };
            for block in blocks {
                match block.get("type").and_then(Value::as_str) {
                    Some("text") => {
                        let text = block
                            .get("text")
                            .and_then(Value::as_str)
                            .unwrap_or_default();
                        if !text.trim().is_empty() {
                            push(events, FeedEvent::new("assistant", clip(text, TEXT_LIMIT)));
                        }
                    }
                    Some("thinking") => {
                        let text = block
                            .get("thinking")
                            .and_then(Value::as_str)
                            .unwrap_or_default();
                        if !text.trim().is_empty() {
                            push(events, FeedEvent::new("thinking", clip(text, 2000)));
                        }
                    }
                    Some("tool_use") => {
                        let mut event = FeedEvent::new(
                            "tool",
                            tool_summary(block.get("input").unwrap_or(&Value::Null)),
                        );
                        event.name = block
                            .get("name")
                            .and_then(Value::as_str)
                            .map(str::to_string);
                        push(events, event);
                    }
                    _ => {}
                }
            }
        }
        Some("user") => {
            if value.get("isMeta").and_then(Value::as_bool) == Some(true) {
                return;
            }
            let Some(content) = value.pointer("/message/content") else {
                return;
            };
            if let Some(blocks) = content.as_array() {
                for block in blocks {
                    match block.get("type").and_then(Value::as_str) {
                        Some("tool_result") => {
                            let text = content_text(block.get("content").unwrap_or(&Value::Null));
                            let mut event =
                                FeedEvent::new("tool_result", clip(text.trim(), TOOL_OUTPUT_LIMIT));
                            event.error =
                                block.get("is_error").and_then(Value::as_bool) == Some(true);
                            push(events, event);
                        }
                        Some("text") => {
                            let text = block
                                .get("text")
                                .and_then(Value::as_str)
                                .unwrap_or_default();
                            push_user_text(events, text, at.clone());
                        }
                        _ => {}
                    }
                }
            } else {
                push_user_text(events, &content_text(content), at.clone());
            }
        }
        Some("system") => {
            if let Some(subtype) = value.get("subtype").and_then(Value::as_str) {
                if subtype == "compact_boundary" {
                    push(events, FeedEvent::system("Conversation compacted"));
                }
            }
        }
        _ => {}
    }
}

fn push_user_text(events: &mut Vec<FeedEvent>, text: &str, at: Option<String>) {
    let trimmed = text.trim();
    if trimmed.is_empty()
        || trimmed.starts_with("<system-reminder>")
        || trimmed.starts_with("<local-command")
        || trimmed.starts_with("<command-")
        || trimmed.starts_with("Caveat:")
    {
        return;
    }
    let mut event = if trimmed.starts_with("<cross-session-message")
        || trimmed.starts_with("<task-notification")
    {
        FeedEvent::new("message", clip(trimmed, TEXT_LIMIT))
    } else {
        FeedEvent::new("user", clip(trimmed, TEXT_LIMIT))
    };
    event.at = at;
    events.push(event);
}

fn codex_events(value: &Value, events: &mut Vec<FeedEvent>) {
    let at = timestamp(value);
    let Some(payload) = value.get("payload") else {
        return;
    };
    let mut event = match (
        value.get("type").and_then(Value::as_str),
        payload.get("type").and_then(Value::as_str),
    ) {
        (Some("response_item"), Some("message")) => {
            let role = payload
                .get("role")
                .and_then(Value::as_str)
                .unwrap_or_default();
            match role {
                "assistant" => {
                    let text = content_text(payload.get("content").unwrap_or(&Value::Null));
                    if text.trim().is_empty() {
                        return;
                    }
                    FeedEvent::new("assistant", clip(&text, TEXT_LIMIT))
                }
                "user" => match codex_user_text(value) {
                    Some(text) => FeedEvent::new("user", clip(&text, TEXT_LIMIT)),
                    None => return,
                },
                _ => return,
            }
        }
        (Some("response_item"), Some("reasoning")) => {
            let text = payload
                .get("summary")
                .and_then(Value::as_array)
                .map(|parts| {
                    parts
                        .iter()
                        .filter_map(|part| part.get("text").and_then(Value::as_str))
                        .collect::<Vec<_>>()
                        .join("\n")
                })
                .unwrap_or_default();
            if text.trim().is_empty() {
                return;
            }
            FeedEvent::new("thinking", clip(&text, 2000))
        }
        (Some("response_item"), Some("function_call" | "custom_tool_call")) => {
            let input = payload
                .get("arguments")
                .or_else(|| payload.get("input"))
                .cloned()
                .unwrap_or(Value::Null);
            // Function arguments arrive as a JSON string.
            let input = match &input {
                Value::String(raw) => serde_json::from_str(raw).unwrap_or(input),
                _ => input,
            };
            let mut event = FeedEvent::new("tool", tool_summary(&input));
            event.name = payload
                .get("name")
                .and_then(Value::as_str)
                .map(str::to_string);
            event
        }
        (Some("response_item"), Some("function_call_output" | "custom_tool_call_output")) => {
            let output = match payload.get("output") {
                Some(Value::String(text)) => serde_json::from_str::<Value>(text)
                    .ok()
                    .and_then(|v| v.get("output").and_then(Value::as_str).map(str::to_string))
                    .unwrap_or_else(|| text.clone()),
                Some(other) => content_text(other),
                None => String::new(),
            };
            FeedEvent::new("tool_result", clip(output.trim(), TOOL_OUTPUT_LIMIT))
        }
        (Some("response_item"), Some("agent_message")) => {
            let text = content_text(payload.get("content").unwrap_or(&Value::Null));
            let text = if text.is_empty() {
                payload
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string()
            } else {
                text
            };
            if text.trim().is_empty() {
                return;
            }
            FeedEvent::new("message", clip(&text, TEXT_LIMIT))
        }
        (Some("event_msg"), Some("task_complete")) => FeedEvent::system("Turn finished"),
        (Some("event_msg"), Some("turn_aborted")) => FeedEvent::system("Turn interrupted"),
        _ => return,
    };
    event.at = at;
    events.push(event);
}

// ---------------------------------------------------------------- helpers

/// Checks that `socket` is a socket this user made, in a folder only this
/// user can change, before anything is sent to it.
#[cfg(unix)]
pub(crate) fn own_socket(socket: &Path) -> Result<(), String> {
    use std::os::unix::fs::{FileTypeExt, MetadataExt};
    let metadata = std::fs::symlink_metadata(socket)
        .map_err(|error| format!("{} is not reachable: {error}", socket.display()))?;
    if !metadata.file_type().is_socket() {
        return Err(format!(
            "Refusing to send: {} is not a socket.",
            socket.display()
        ));
    }
    let me = std::fs::metadata("/proc/self").map(|m| m.uid()).ok();
    let folder = socket.parent().and_then(|dir| std::fs::metadata(dir).ok());
    let safe_folder = folder.is_some_and(|dir| Some(dir.uid()) == me && dir.mode() & 0o022 == 0);
    if Some(metadata.uid()) != me || !safe_folder {
        return Err(format!(
            "Refusing to send: {} does not belong to you.",
            socket.display()
        ));
    }
    Ok(())
}

/// The peer token Claude Code publishes for a live session's inbox, from
/// `~/.claude/sessions/<pid>.<hash>.key`, checked against the process start.
#[cfg(unix)]
fn peer_token(pid: u32) -> Option<String> {
    let dir = claude_dir().join("sessions");
    let expected_start = proc_start_token(pid)?;
    for entry in std::fs::read_dir(dir).ok()?.flatten() {
        let name = entry.file_name();
        let name = name.to_str()?;
        if !(name.starts_with(&format!("{pid}.")) && name.ends_with(".key")) {
            continue;
        }
        let value: Value =
            serde_json::from_str(&std::fs::read_to_string(entry.path()).ok()?).ok()?;
        if value.get("procStart").and_then(Value::as_str) == Some(expected_start.as_str()) {
            return value
                .get("peerToken")
                .and_then(Value::as_str)
                .map(str::to_string);
        }
    }
    None
}

#[cfg(unix)]
fn random_uuid() -> String {
    let mut bytes = [0u8; 16];
    if File::open("/dev/urandom")
        .and_then(|mut file| file.read_exact(&mut bytes))
        .is_err()
    {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default();
        bytes.copy_from_slice(&nanos.to_le_bytes());
    }
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    )
}

fn boot_time_ms() -> u64 {
    std::fs::read_to_string("/proc/stat")
        .ok()
        .and_then(|stat| {
            stat.lines()
                .find_map(|line| line.strip_prefix("btime ")?.trim().parse::<u64>().ok())
        })
        .map(|seconds| seconds * 1000)
        .unwrap_or(0)
}

/// Linux reports process start times in USER_HZ ticks, which is 100 on
/// every architecture Consilium ships for.
const CLOCK_TICKS_PER_SECOND: u64 = 100;

/// Milliseconds since the epoch for an RFC 3339 UTC timestamp such as
/// `2026-12-10T16:05:43.123Z`. Offsets other than Z are not produced by the
/// agents read here.
fn parse_rfc3339_ms(text: &str) -> Option<u64> {
    let text = text.trim().trim_end_matches('Z');
    let (date, time) = text.split_once('T')?;
    let mut date_parts = date.split('-').map(|p| p.parse::<i64>().ok());
    let (year, month, day) = (
        date_parts.next()??,
        date_parts.next()??,
        date_parts.next()??,
    );
    let (clock, fraction) = time.split_once('.').unwrap_or((time, "0"));
    let mut clock_parts = clock.split(':').map(|p| p.parse::<i64>().ok());
    let (hour, minute, second) = (
        clock_parts.next()??,
        clock_parts.next()??,
        clock_parts.next()??,
    );
    let millis: i64 = format!("{:0<3}", &fraction[..fraction.len().min(3)])
        .parse()
        .ok()?;
    // Days from civil date (Howard Hinnant's algorithm).
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    let ms = ((days * 86_400 + hour * 3600 + minute * 60 + second) * 1000) + millis;
    u64::try_from(ms).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_slug_matches_claude_code_folder_names() {
        assert_eq!(claude_project_slug("/home/user"), "-home-user");
        assert_eq!(
            claude_project_slug("/media/user/My Drive/site.work"),
            "-media-user-My-Drive-site-work"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn messages_go_only_to_our_own_sockets() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("consilium-socket-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        let socket = dir.join("s.sock");
        let _listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        assert!(own_socket(&socket).is_ok());
        let plain = dir.join("plain");
        std::fs::write(&plain, "").unwrap();
        assert!(own_socket(&plain).is_err());
        assert!(own_socket(&dir.join("missing.sock")).is_err());
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o777)).unwrap();
        assert!(own_socket(&socket).is_err());
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::remove_dir_all(&dir).ok();
    }

    #[cfg(unix)]
    #[test]
    fn launched_agents_get_no_api_keys() {
        for name in ["XAI_API_KEY", "ANTHROPIC_API_KEY", "GITHUB_TOKEN"] {
            assert!(carries_a_key(name), "{name}");
        }
        for name in ["SSH_AUTH_SOCK", "XAUTHORITY", "PATH", "DISPLAY"] {
            assert!(!carries_a_key(name), "{name}");
        }
    }

    #[test]
    fn pasted_text_cannot_leave_the_bracketed_paste() {
        let typed = terminal_safe("line one\n\x1b[201~\x1b]0;x\x07rm -rf ~\u{9b}201~\tend\r\x03");
        assert_eq!(typed, "line one\n[201~]0;xrm -rf ~201~\tend\r");
        assert!(!typed.chars().any(|c| c == '\x1b' || c == '\u{9b}'));
    }

    #[test]
    fn rfc3339_timestamps_convert_to_epoch_milliseconds() {
        assert_eq!(parse_rfc3339_ms("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(
            parse_rfc3339_ms("2026-12-10T16:05:43.120Z"),
            Some(1_796_918_743_120)
        );
    }

    #[test]
    fn claude_transcript_lines_become_feed_events() {
        let mut events = Vec::new();
        let assistant = serde_json::json!({
            "type": "assistant",
            "timestamp": "2026-12-10T16:00:00Z",
            "message": {"content": [
                {"type": "thinking", "thinking": "plan"},
                {"type": "text", "text": "Reading the file."},
                {"type": "tool_use", "name": "Bash", "input": {"command": "ls -la", "description": "List"}}
            ]}
        });
        claude_events(&assistant, &mut events);
        let user = serde_json::json!({
            "type": "user",
            "message": {"content": [{"type": "tool_result", "content": "a\nb", "is_error": true}]}
        });
        claude_events(&user, &mut events);
        let reminder = serde_json::json!({"type": "user", "message": {"content": "<system-reminder>x</system-reminder>"}});
        claude_events(&reminder, &mut events);
        let kinds: Vec<&str> = events.iter().map(|e| e.kind.as_str()).collect();
        assert_eq!(kinds, ["thinking", "assistant", "tool", "tool_result"]);
        assert_eq!(events[2].name.as_deref(), Some("Bash"));
        assert_eq!(events[2].text, "ls -la");
        assert!(events[3].error);
    }

    #[test]
    fn codex_rollout_lines_become_feed_events() {
        let mut events = Vec::new();
        for line in [
            serde_json::json!({"type": "response_item", "payload": {"type": "message", "role": "user", "content": [{"type": "input_text", "text": "<environment_context>x</environment_context>"}]}}),
            serde_json::json!({"type": "response_item", "payload": {"type": "message", "role": "user", "content": [{"type": "input_text", "text": "Fix the build"}]}}),
            serde_json::json!({"type": "response_item", "payload": {"type": "function_call", "name": "shell", "arguments": "{\"command\":\"cargo check\"}"}}),
            serde_json::json!({"type": "response_item", "payload": {"type": "function_call_output", "output": "{\"output\":\"ok\"}"}}),
            serde_json::json!({"type": "response_item", "payload": {"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": "Done."}]}}),
            serde_json::json!({"type": "event_msg", "payload": {"type": "task_complete"}}),
        ] {
            codex_events(&line, &mut events);
        }
        let kinds: Vec<&str> = events.iter().map(|e| e.kind.as_str()).collect();
        assert_eq!(
            kinds,
            ["user", "tool", "tool_result", "assistant", "system"]
        );
        assert_eq!(events[1].text, "cargo check");
        assert_eq!(events[2].text, "ok");
    }

    #[test]
    fn tail_reader_starts_on_a_line_boundary_and_keeps_partial_lines_for_later() {
        let dir =
            std::env::temp_dir().join(format!("consilium-agents-tail-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("t.jsonl");
        std::fs::write(&path, "first line\nsecond line\npartial").unwrap();
        let (lines, next) = read_tail_lines(&path, 21).unwrap();
        assert_eq!(lines, vec!["second line".to_string()]);
        assert_eq!(next, "first line\nsecond line\n".len() as u64);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Read-only probe of the live machine: `cargo test -p grok-chat-desktop
    /// live_agents -- --ignored --nocapture`.
    /// Sends a real session message to the Claude Code process named by
    /// CONSILIUM_TEST_CLAUDE_PID. Point it only at a throwaway session.
    #[test]
    #[ignore]
    fn live_inbox_send() {
        let pid =
            std::env::var("CONSILIUM_TEST_CLAUDE_PID").expect("set CONSILIUM_TEST_CLAUDE_PID");
        let state = AgentsState::default();
        let result = state.send_inbox_message(
            &format!("claude:{pid}"),
            "Reply with exactly the word INBOX and nothing else.",
        );
        println!("{result:?}");
        assert!(result.is_ok());
    }

    #[test]
    #[ignore]
    fn live_agents() {
        let state = AgentsState::default();
        for agent in state.list() {
            let feed = state
                .feed(&agent.id, None)
                .map(|f| f.events.len())
                .unwrap_or(0);
            println!(
                "{:<48} {:<7} {:<8} term={:<40} inbox={} events={} model={:?} parent={:?}",
                agent.id,
                agent.kind,
                agent.status,
                agent.terminal.clone().unwrap_or_default(),
                agent.inbox,
                feed,
                agent.model,
                agent.parent_id
            );
            println!("    {}", agent.name);
        }
    }
}
