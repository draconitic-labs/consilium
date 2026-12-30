//! Local chat-history persistence: one JSON file holding every session
//! started from this app (and only this app). No secrets are stored —
//! just transcripts, titles, timestamps, and grok session ids for resume.

use std::collections::HashSet;
use std::ffi::OsString;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use grok_chat_core::local::ActionStore;
use serde::{Deserialize, Serialize};

const MAX_SESSION_FILE_BYTES: usize = 64 * 1024 * 1024;
const MAX_SESSIONS: usize = 2_000;
pub(super) const MAX_MESSAGES_PER_SESSION: usize = 1_024;
const MAX_SESSION_ID_BYTES: usize = 256;
const MAX_TITLE_BYTES: usize = 1_024;
const MAX_PROVIDER_SESSION_BYTES: usize = 4 * 1024;
const MAX_RUNTIME_FIELD_BYTES: usize = 512;
const MAX_MESSAGE_CONTENT_BYTES: usize = 32 * 1024 * 1024;
const MAX_MESSAGE_THINKING_BYTES: usize = 16 * 1024 * 1024;
const MAX_ATTACHMENTS_PER_MESSAGE: usize = 12;
const MAX_ATTACHMENT_NAME_BYTES: usize = 512;
const MAX_ATTACHMENT_MIME_BYTES: usize = 128;
const MAX_ATTACHMENT_SIZE_BYTES: u64 = 32 * 1024 * 1024;

/// A persisted transcript message. Distinct from the API `Message` so it can
/// also carry Grok's reasoning ("thinking") for display on reload without
/// ever sending that field to the model. `thinking` is optional and omitted
/// when absent, so older session files keep loading.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StoredMessage {
    pub role: String,
    pub content: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<String>,
    /// Optional display data from an earlier reply. Never part of a request.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stats: Option<Box<TurnStats>>,
    /// Only the accepted answer in content is sent back to the model.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub math: Option<crate::MathCheck>,
    /// Display-only metadata. File/image bytes and transient text-file bodies
    /// are intentionally absent from the durable session format.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<StoredAttachment>,
}

/// Fixed-size, numeric observations only. Token counts describe the final
/// generation step. Never persist tool arguments, results or engine paths here.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TurnStats {
    pub elapsed_ms: u64,
    /// Measured by the client, including worker startup and transport.
    pub first_text_ms: Option<u64>,
    pub request_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decode_tenths: Option<u64>,
    pub steps: u32,
    pub window: Option<u64>,
    pub prompt: Option<u64>,
    pub cached: Option<u64>,
    pub output: Option<u64>,
    pub reasoning: Option<u64>,
    pub completed: u32,
    pub failed: u32,
    pub skipped: u32,
    pub compactions: u32,
    pub last_compaction: Option<[usize; 2]>,
    pub unchanged: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct StoredAttachment {
    pub kind: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mime: Option<String>,
    #[serde(default)]
    pub size_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StoredSession {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub updated_ms: u64,
    pub grok_session: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime: Option<StoredRuntime>,
    pub messages: Vec<StoredMessage>,
}

/// A short-lived native Undo payload. A receipt must stay with precisely
/// the transcript removed under the store lock, never in its saved JSON.
#[derive(Clone)]
pub struct DeletedSession {
    session: StoredSession,
    receipt: Option<Vec<u8>>,
}

impl DeletedSession {
    pub fn transcript(&self) -> &StoredSession {
        &self.session
    }
}

impl std::fmt::Debug for DeletedSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DeletedSession").finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StoredRuntime {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    pub agent: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub routing_profile: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionMeta {
    pub id: String,
    pub title: String,
    pub updated_ms: u64,
    /// Provider recorded in the session's runtime, for the history list's
    /// colour. Derived when listing; the session file format is unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
}

pub struct SessionStore {
    path: PathBuf,
    lock: Mutex<()>,
    // Single foreground send. A lost terminal event, process exit or failed
    // save leaves the private action receipt on disk for the next retry.
    awaiting_save: Mutex<Option<Answered>>,
}

struct Answered {
    chat: String,
    count: usize,
    digest: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct SessionStoreHealth {
    pub path: String,
    pub backup_path: String,
    pub backup_available: bool,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or_default()
}

fn resolve_data_dir<F>(is_windows: bool, mut env: F, temporary: PathBuf) -> PathBuf
where
    F: FnMut(&str) -> Option<OsString>,
{
    if let Some(path) = env("GROK_CHAT_DATA_DIR") {
        return PathBuf::from(path);
    }

    if is_windows {
        if let Some(path) = env("LOCALAPPDATA").or_else(|| env("APPDATA")) {
            return PathBuf::from(path).join("Flintglade").join("Consilium");
        }
        if let Some(profile) = env("USERPROFILE") {
            return PathBuf::from(profile)
                .join("AppData")
                .join("Local")
                .join("Flintglade")
                .join("Consilium");
        }
    } else {
        if let Some(path) = env("XDG_DATA_HOME") {
            return PathBuf::from(path).join("grok-chat");
        }
        if let Some(home) = env("HOME") {
            return PathBuf::from(home).join(".local/share/grok-chat");
        }
    }

    temporary.join("grok-chat")
}

impl SessionStore {
    pub fn at_default_location() -> Self {
        let base = resolve_data_dir(
            cfg!(target_os = "windows"),
            |key| std::env::var_os(key),
            std::env::temp_dir(),
        );
        Self {
            path: base.join("sessions.json"),
            lock: Mutex::new(()),
            awaiting_save: Mutex::new(None),
        }
    }

    fn backup_path(&self) -> PathBuf {
        self.path.with_extension("json.bak")
    }

    /// The particle-field startup guard's state, next to the session history.
    fn particle_state_path(&self) -> PathBuf {
        self.path.with_file_name("particle-field.state")
    }

    fn read_limited(path: &Path) -> Result<Option<Vec<u8>>, String> {
        let metadata = match std::fs::metadata(path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => {
                return Err(format!(
                    "cannot inspect session history at {}: {error}",
                    path.display()
                ))
            }
        };
        if metadata.len() > MAX_SESSION_FILE_BYTES as u64 {
            return Err(format!(
                "session history at {} exceeds the {} MiB limit and was not loaded",
                path.display(),
                MAX_SESSION_FILE_BYTES / 1024 / 1024
            ));
        }
        let raw = match std::fs::read(path) {
            Ok(raw) => raw,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => {
                return Err(format!(
                    "cannot read session history at {}: {error}",
                    path.display()
                ))
            }
        };
        if raw.len() > MAX_SESSION_FILE_BYTES {
            return Err(format!(
                "session history at {} grew beyond the {} MiB limit while it was being read",
                path.display(),
                MAX_SESSION_FILE_BYTES / 1024 / 1024
            ));
        }
        Ok(Some(raw))
    }

    fn validate_runtime(runtime: &StoredRuntime) -> Result<(), String> {
        for (label, value) in [
            ("provider", runtime.provider.as_deref()),
            ("model", runtime.model.as_deref()),
            ("effort", runtime.effort.as_deref()),
            ("routing profile", runtime.routing_profile.as_deref()),
        ] {
            if value.is_some_and(|value| value.len() > MAX_RUNTIME_FIELD_BYTES) {
                return Err(format!("a stored {label} value is too long"));
            }
        }
        Ok(())
    }

    fn validate_sessions(sessions: &[StoredSession]) -> Result<(), String> {
        if sessions.len() > MAX_SESSIONS {
            return Err(format!(
                "session history contains more than {MAX_SESSIONS} sessions"
            ));
        }

        let mut ids = HashSet::with_capacity(sessions.len());
        for session in sessions {
            if session.id.is_empty()
                || session.id.len() > MAX_SESSION_ID_BYTES
                || session.id.chars().any(char::is_control)
            {
                return Err("a stored session has an invalid identifier".to_string());
            }
            if !ids.insert(session.id.as_str()) {
                return Err(format!(
                    "session history contains duplicate identifier {}",
                    session.id
                ));
            }
            if session.title.len() > MAX_TITLE_BYTES {
                return Err(format!("session {} has an oversized title", session.id));
            }
            if session
                .grok_session
                .as_ref()
                .is_some_and(|value| value.len() > MAX_PROVIDER_SESSION_BYTES)
            {
                return Err(format!(
                    "session {} has an oversized provider session identifier",
                    session.id
                ));
            }
            if let Some(runtime) = &session.runtime {
                Self::validate_runtime(runtime)
                    .map_err(|error| format!("session {}: {error}", session.id))?;
            }
            if session.messages.len() > MAX_MESSAGES_PER_SESSION {
                return Err(format!(
                    "session {} contains more than {MAX_MESSAGES_PER_SESSION} messages",
                    session.id
                ));
            }
            for message in &session.messages {
                if !matches!(message.role.as_str(), "user" | "assistant" | "system") {
                    return Err(format!(
                        "session {} contains an unsupported message role",
                        session.id
                    ));
                }
                if message.content.len() > MAX_MESSAGE_CONTENT_BYTES {
                    return Err(format!(
                        "session {} contains a message larger than {} MiB",
                        session.id,
                        MAX_MESSAGE_CONTENT_BYTES / 1024 / 1024
                    ));
                }
                if message
                    .thinking
                    .as_ref()
                    .is_some_and(|value| value.len() > MAX_MESSAGE_THINKING_BYTES)
                {
                    return Err(format!(
                        "session {} contains a reasoning record larger than {} MiB",
                        session.id,
                        MAX_MESSAGE_THINKING_BYTES / 1024 / 1024
                    ));
                }
                if let Some(check) = &message.math {
                    if message.role != "assistant"
                        || check.detail.len() > 2048
                        || check.original.as_ref().is_some_and(|s| {
                            s.len() > grok_chat_core::local::tools::checks::MATH_LIMIT
                                || check.status != crate::MathStatus::Verified
                        })
                    {
                        return Err("invalid symbolic check in saved session".into());
                    }
                }
                if message.attachments.len() > MAX_ATTACHMENTS_PER_MESSAGE {
                    return Err(format!(
                        "session {} contains more than {MAX_ATTACHMENTS_PER_MESSAGE} attachment records on one message",
                        session.id
                    ));
                }
                for attachment in &message.attachments {
                    if !matches!(attachment.kind.as_str(), "image" | "text") {
                        return Err(format!(
                            "session {} contains an unsupported attachment kind",
                            session.id
                        ));
                    }
                    if attachment.name.is_empty()
                        || attachment.name.len() > MAX_ATTACHMENT_NAME_BYTES
                        || attachment.name.chars().any(char::is_control)
                    {
                        return Err(format!(
                            "session {} contains an invalid attachment name",
                            session.id
                        ));
                    }
                    if attachment.mime.as_ref().is_some_and(|mime| {
                        mime.len() > MAX_ATTACHMENT_MIME_BYTES
                            || mime.chars().any(char::is_control)
                            || (attachment.kind == "image" && !mime.starts_with("image/"))
                    }) {
                        return Err(format!(
                            "session {} contains an invalid attachment media type",
                            session.id
                        ));
                    }
                    if attachment.size_bytes > MAX_ATTACHMENT_SIZE_BYTES {
                        return Err(format!(
                            "session {} contains an implausible attachment size",
                            session.id
                        ));
                    }
                }
            }
        }
        Ok(())
    }

    fn decode_file(path: &Path, raw: &[u8]) -> Result<Vec<StoredSession>, String> {
        let sessions: Vec<StoredSession> = serde_json::from_slice(raw).map_err(|error| {
            format!(
                "session history at {} is corrupt and was not overwritten: {error}",
                path.display()
            )
        })?;
        Self::validate_sessions(&sessions).map_err(|error| {
            format!(
                "session history at {} is invalid and was not overwritten: {error}",
                path.display()
            )
        })?;
        Ok(sessions)
    }

    fn read_file(path: &Path) -> Result<Vec<StoredSession>, String> {
        let Some(raw) = Self::read_limited(path)? else {
            return Ok(Vec::new());
        };
        Self::decode_file(path, &raw)
    }

    fn read_all(&self) -> Result<Vec<StoredSession>, String> {
        let backup = self.backup_path();
        if !self.path.exists() && backup.is_file() {
            return Err(format!(
                "session history is missing at {}. A last-known-good backup is available at {}.",
                self.path.display(),
                backup.display()
            ));
        }
        Self::read_file(&self.path).map_err(|error| {
            if backup.is_file() {
                format!(
                    "{error}. A last-known-good backup is available at {}.",
                    backup.display()
                )
            } else {
                error
            }
        })
    }

    fn atomic_write(path: &Path, contents: &[u8]) -> Result<(), String> {
        let dir = path
            .parent()
            .ok_or_else(|| format!("{} has no parent directory", path.display()))?;
        std::fs::create_dir_all(dir)
            .map_err(|error| format!("cannot create {}: {error}", dir.display()))?;
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or_default();
        let file_name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("sessions.json");
        let temporary = dir.join(format!(".{file_name}.{}.{}.tmp", std::process::id(), stamp));

        let result = (|| -> Result<(), String> {
            let mut options = std::fs::OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            let mut file = options
                .open(&temporary)
                .map_err(|error| format!("cannot create temporary session file: {error}"))?;
            file.write_all(contents)
                .map_err(|error| format!("cannot write temporary session file: {error}"))?;
            file.sync_all()
                .map_err(|error| format!("cannot flush temporary session file: {error}"))?;
            drop(file);
            std::fs::rename(&temporary, path).map_err(|error| {
                format!("cannot atomically replace {}: {error}", path.display())
            })?;
            // Unix permits opening and syncing the containing directory so the
            // rename itself is durable. Windows does not expose the same
            // directory-handle operation through std::fs::File; the temporary
            // file has already been flushed before its atomic replacement.
            #[cfg(unix)]
            {
                let directory = std::fs::File::open(dir).map_err(|error| {
                    format!("cannot open {} for syncing: {error}", dir.display())
                })?;
                directory
                    .sync_all()
                    .map_err(|error| format!("cannot sync {}: {error}", dir.display()))?;
            }
            Ok(())
        })();

        if result.is_err() {
            let _ = std::fs::remove_file(&temporary);
        }
        result
    }

    fn write_all(&self, sessions: &[StoredSession]) -> Result<(), String> {
        Self::validate_sessions(sessions)?;
        let json = serde_json::to_vec(sessions).map_err(|error| error.to_string())?;
        if json.len() > MAX_SESSION_FILE_BYTES {
            return Err(format!(
                "session history would exceed the {} MiB limit and was not saved",
                MAX_SESSION_FILE_BYTES / 1024 / 1024
            ));
        }

        if self.path.exists() {
            // Refuse to replace an unreadable/corrupt primary. This prevents a
            // later save from turning a recoverable failure into lost history.
            let current = Self::read_limited(&self.path)?.ok_or_else(|| {
                "the existing session history disappeared before it could be preserved".to_string()
            })?;
            Self::decode_file(&self.path, &current)?;
            Self::atomic_write(&self.backup_path(), &current)?;
        }
        Self::atomic_write(&self.path, &json)
    }

    pub fn list(&self) -> Result<Vec<SessionMeta>, String> {
        let _guard = self.lock.lock().expect("store lock poisoned");
        let mut metas: Vec<SessionMeta> = self
            .read_all()?
            .into_iter()
            .map(|s| SessionMeta {
                provider: s
                    .runtime
                    .as_ref()
                    .and_then(|runtime| runtime.provider.clone()),
                id: s.id,
                title: s.title,
                updated_ms: s.updated_ms,
            })
            .collect();
        metas.sort_by_key(|m| std::cmp::Reverse(m.updated_ms));
        Ok(metas)
    }

    pub fn load(&self, id: &str) -> Result<StoredSession, String> {
        let _guard = self.lock.lock().expect("store lock poisoned");
        self.read_all()?
            .into_iter()
            .find(|s| s.id == id)
            .ok_or_else(|| format!("session {id} not found"))
    }

    pub fn save(&self, mut session: StoredSession) -> Result<(), String> {
        let _guard = self.lock.lock().expect("store lock poisoned");
        session.updated_ms = now_ms();
        let mut sessions = self.read_all()?;
        let mut pending = self.awaiting_save.lock().expect("receipt lock poisoned");
        let confirmed = pending.as_ref().is_some_and(|p| {
            p.chat == session.id
                && p.count == session.messages.len()
                && session.messages.last().is_some_and(|m| {
                    m.role == "assistant"
                        && grok_chat_core::local::receipt_key(&m.content) == p.digest
                })
        });
        match sessions.iter_mut().find(|s| s.id == session.id) {
            Some(existing) => *existing = session,
            None => sessions.push(session),
        }
        self.write_all(&sessions)?;
        if confirmed {
            let chat = &pending.as_ref().unwrap().chat;
            self.write_receipt(chat, None)?;
            *pending = None;
        }
        Ok(())
    }

    pub fn delete(&self, id: &str) -> Result<(), String> {
        self.remove(id).map(drop)
    }

    pub(super) fn remove(&self, id: &str) -> Result<Option<DeletedSession>, String> {
        let _guard = self.lock.lock().expect("store lock poisoned");
        let mut sessions = self.read_all()?;
        let removed = sessions
            .iter()
            .position(|s| s.id == id)
            .map(|i| sessions.remove(i));
        self.write_all(&sessions)?;
        let mut pending = self.awaiting_save.lock().expect("receipt lock poisoned");
        if pending.as_ref().is_some_and(|p| p.chat == id) {
            *pending = None;
        }
        // The delete has committed. Never lose Undo on a cleanup error.
        // If the receipt is unreadable, leave it in place to fail closed.
        let receipt = match self.read(id) {
            Ok(data) => {
                let _ = self.write_receipt(id, None);
                data
            }
            Err(_) => None,
        };
        Ok(removed.map(|session| DeletedSession { session, receipt }))
    }

    pub(super) fn undo(&self, mut deleted: DeletedSession) -> Result<(), String> {
        let _guard = self.lock.lock().expect("store lock poisoned");
        let mut sessions = self.read_all()?;
        let id = &deleted.session.id;
        if sessions.iter().any(|s| &s.id == id) {
            return Err("A newer copy of this chat exists. Undo did not replace it.".into());
        }
        // Publish protection before the transcript. A failed save can leave
        // a redundant receipt, never an unprotected continuation.
        let _pending = self.awaiting_save.lock().expect("receipt lock poisoned");
        if let Some(receipt) = deleted.receipt {
            match self.read(id)? {
                Some(current) if current != receipt => {
                    return Err("Newer local activity prevents restoring this chat.".into());
                }
                Some(_) => {}
                None => self.write_receipt(id, Some(&receipt))?,
            }
        }
        deleted.session.updated_ms = now_ms();
        sessions.push(deleted.session);
        self.write_all(&sessions)
    }

    pub fn health(&self) -> SessionStoreHealth {
        let backup = self.backup_path();
        SessionStoreHealth {
            path: self.path.display().to_string(),
            backup_path: backup.display().to_string(),
            backup_available: backup.is_file(),
        }
    }

    pub fn restore_backup(&self) -> Result<usize, String> {
        let _guard = self.lock.lock().expect("store lock poisoned");
        let backup = self.backup_path();
        if !backup.is_file() {
            return Err("No last-known-good session backup is available.".to_string());
        }
        let raw = Self::read_limited(&backup)?
            .ok_or_else(|| "The session backup disappeared before it could be read.".to_string())?;
        let sessions = Self::decode_file(&backup, &raw)
            .map_err(|error| format!("session backup could not be restored: {error}"))?;
        Self::atomic_write(&self.path, &raw)?;
        Ok(sessions.len())
    }
}

const ACTION_BYTES: usize = 64 * 1024;

impl SessionStore {
    fn receipt(&self, id: &str, create: bool) -> Result<Option<PathBuf>, String> {
        let dir = self.path.with_file_name("local-actions");
        if create {
            let mut builder = std::fs::DirBuilder::new();
            builder.recursive(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                builder.mode(0o700);
            }
            builder.create(&dir).map_err(|e| e.to_string())?;
        }
        #[cfg_attr(not(unix), allow(unused_variables))]
        let meta = match dir.symlink_metadata() {
            Ok(m) if m.is_dir() => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            _ => return Err("Invalid local receipt directory.".into()),
        };
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if meta.permissions().mode() & 0o077 != 0 {
                return Err("The local receipt directory must be private.".into());
            }
        }
        Ok(Some(dir.join(grok_chat_core::local::receipt_key(id))))
    }
}

impl grok_chat_core::local::ActionStore for SessionStore {
    fn read(&self, id: &str) -> Result<Option<Vec<u8>>, String> {
        let Some(path) = self.receipt(id, false)? else {
            return Ok(None);
        };
        match path.symlink_metadata() {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Ok(m) if m.is_file() && m.len() <= ACTION_BYTES as u64 => (),
            _ => return Err("Invalid local action receipt.".into()),
        }
        let mut data = Vec::new();
        std::fs::File::open(path)
            .and_then(|f| f.take(ACTION_BYTES as u64 + 1).read_to_end(&mut data))
            .map_err(|e| e.to_string())?;
        if data.len() > ACTION_BYTES {
            return Err("Oversized local action receipt.".into());
        }
        Ok(Some(data))
    }

    fn write(&self, id: &str, contents: Option<&[u8]>) -> Result<(), String> {
        let mut pending = self.awaiting_save.lock().expect("receipt lock poisoned");
        if pending.as_ref().is_some_and(|p| p.chat == id) {
            *pending = None;
        }
        self.write_receipt(id, contents)
    }

    fn answered(&self, chat: &str, count: usize, reply: &str) -> Result<(), String> {
        *self.awaiting_save.lock().expect("receipt lock poisoned") = Some(Answered {
            chat: chat.into(),
            count,
            digest: grok_chat_core::local::receipt_key(reply),
        });
        Ok(())
    }
}

impl SessionStore {
    fn write_receipt(&self, id: &str, contents: Option<&[u8]>) -> Result<(), String> {
        let Some(path) = self.receipt(id, contents.is_some())? else {
            return Ok(());
        };
        if let Some(bytes) = contents {
            if bytes.len() > ACTION_BYTES {
                return Err("Oversized local action receipt.".into());
            }
            return Self::atomic_write(&path, bytes);
        }
        match std::fs::remove_file(&path) {
            Ok(()) => {
                #[cfg(unix)]
                std::fs::File::open(path.parent().unwrap())
                    .and_then(|f| f.sync_all())
                    .map_err(|e| e.to_string())?;
                Ok(())
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e.to_string()),
        }
    }
}

// The Wisp picker remembers only a catalog ID (which includes its context
// preset) and effort. No conversation, Tools permission or provider config.
#[derive(Serialize, Deserialize)]
struct LocalChoice {
    model: String,
    effort: String,
}

impl LocalChoice {
    fn validate(&self) -> Result<(), String> {
        let id = &self.model;
        let endpoint =
            (id.starts_with("http://") || id.starts_with("https://")) && !id.contains(['@', '?']);
        if !(id == "auto" || id.starts_with("file:") || endpoint)
            || id.len() > 8192
            || self.effort.len() > 64
            || !self
                .effort
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-')
        {
            return Err("Invalid local selection. Choose a model and effort again.".into());
        }
        Ok(())
    }
}

impl SessionStore {
    pub fn read_local_choice(&self) -> Result<Option<(String, String)>, String> {
        let path = self.path.with_file_name("local-choice.json");
        let Some(bytes) = Self::read_limited(&path)? else {
            return Ok(None);
        };
        let choice: LocalChoice = serde_json::from_slice(&bytes).map_err(|_| {
            "Could not read the saved local selection. Choose a model and effort again.".to_owned()
        })?;
        choice.validate()?;
        Ok(Some((choice.model, choice.effort)))
    }

    pub fn write_local_choice(&self, model: &str, effort: &str) -> Result<(), String> {
        let choice = LocalChoice {
            model: model.into(),
            effort: effort.into(),
        };
        choice.validate()?;
        let bytes = serde_json::to_vec(&choice).map_err(|e| e.to_string())?;
        Self::atomic_write(&self.path.with_file_name("local-choice.json"), &bytes)
    }
}

/// The web UI's particle-field startup guard keeps its state beside the
/// sessions, with the store's bounded read and synced atomic write.
impl SessionStore {
    pub fn read_particle_state(&self) -> Option<String> {
        Self::read_limited(&self.particle_state_path())
            .ok()
            .flatten()
            .and_then(|raw| String::from_utf8(raw).ok())
    }

    pub fn write_particle_state(&self, contents: &str) -> Result<(), String> {
        Self::atomic_write(&self.particle_state_path(), contents.as_bytes())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

    fn store_in_temp() -> (SessionStore, PathBuf) {
        let dir = std::env::temp_dir().join(format!(
            "grok-chat-store-test-{}-{}-{}",
            std::process::id(),
            now_ms(),
            TEMP_COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let store = SessionStore {
            path: dir.join("sessions.json"),
            lock: Mutex::new(()),
            awaiting_save: Mutex::new(None),
        };
        (store, dir)
    }

    #[test]
    fn desktop_choice_is_standalone_and_retains_precise_local_id() {
        let (store, dir) = store_in_temp();
        assert_eq!(store.read_local_choice().unwrap(), None);
        for id in [
            "file:ctx:4096:/Data Disk/x.gguf",
            "file:long:/path/model.gguf",
            "auto",
        ] {
            store.write_local_choice(id, "medium").unwrap();
            assert_eq!(
                store.read_local_choice().unwrap(),
                Some((id.into(), "medium".into()))
            );
        }
        assert!(!store.path.exists());
        assert!(store.write_local_choice("cloud-model", "default").is_err());
        assert!(store
            .write_local_choice("http://host/?x", "default")
            .is_err());
        std::fs::write(dir.join("local-choice.json"), b"bad").unwrap();
        assert!(store.read_local_choice().is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn private_action_state_is_opaque_bounded_and_removed_with_the_chat() {
        use grok_chat_core::local::ActionStore;
        let (store, dir) = store_in_temp();
        let id = "../outside";
        assert!(store.read(id).unwrap().is_none());
        store.write(id, Some(b"one")).unwrap();
        store.write(id, Some(b"two")).unwrap();
        assert_eq!(store.read(id).unwrap().unwrap(), b"two");
        assert!(store.read("B").unwrap().is_none());
        assert!(store.write(id, Some(&vec![0; ACTION_BYTES + 1])).is_err());
        let path = store.receipt(id, false).unwrap().unwrap();
        assert_eq!(path.parent().unwrap(), dir.join("local-actions"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o600);
            assert_eq!(
                path.parent()
                    .unwrap()
                    .metadata()
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o700
            );
        }
        store.delete(id).unwrap();
        assert!(!path.exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn only_a_matching_saved_answer_settles_the_last_effect() {
        use grok_chat_core::local::ActionStore;
        let (store, dir) = store_in_temp();
        let mut chat = sample("this", "request");
        store.write("this", Some(b"first")).unwrap();
        store.answered("this", 2, "checked").unwrap();
        chat.messages.push(StoredMessage {
            math: None,
            stats: None,
            role: "assistant".into(),
            content: "partial".into(),
            thinking: None,
            attachments: vec![],
        });
        store.save(chat.clone()).unwrap();
        assert_eq!(store.read("this").unwrap().unwrap(), b"first");
        chat.messages[1].content = "checked".into();
        // A late save of the previous answer must not clear a newer effect.
        store.write("this", Some(b"next")).unwrap();
        store.save(chat.clone()).unwrap();
        assert_eq!(store.read("this").unwrap().unwrap(), b"next");
        store.answered("this", 2, "checked").unwrap();
        store.save(chat).unwrap();
        assert!(store.read("this").unwrap().is_none());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn undo_restores_the_interrupted_chat_and_its_private_receipt() {
        let (store, dir) = store_in_temp();
        let mut chat = sample("a", "request");
        chat.messages.push(StoredMessage {
            math: None,
            stats: None,
            role: "assistant".into(),
            content: format!("partial{}Stopped.", grok_chat_core::local::INTERRUPTED),
            thinking: None,
            attachments: vec![],
        });
        store.save(chat.clone()).unwrap();
        store.write("a", Some(b"private receipt")).unwrap();
        let deleted = store.remove("a").unwrap().unwrap();
        assert!(store.load("a").is_err() && store.read("a").unwrap().is_none());
        assert!(!format!("{deleted:?}").contains("private receipt"));
        store.undo(deleted).unwrap();
        assert_eq!(store.load("a").unwrap().messages, chat.messages);
        assert_eq!(store.read("a").unwrap().unwrap(), b"private receipt");
        assert!(!std::fs::read_to_string(&store.path)
            .unwrap()
            .contains("private receipt"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn undo_never_overwrites_a_newer_chat_or_action() {
        let (store, dir) = store_in_temp();
        store.save(sample("a", "old")).unwrap();
        store.write("a", Some(b"previous")).unwrap();
        let deleted = store.remove("a").unwrap().unwrap();
        store.write("a", Some(b"newer")).unwrap();
        assert!(store.undo(deleted.clone()).is_err());
        assert_eq!(store.read("a").unwrap().unwrap(), b"newer");
        assert!(store.load("a").is_err());
        store.write("a", None).unwrap();
        store.save(sample("a", "new")).unwrap();
        assert!(store.undo(deleted).is_err());
        assert_eq!(store.load("a").unwrap().title, "new");
        assert!(store.read("a").unwrap().is_none());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn failed_receipt_cleanup_still_allows_undo_and_protection_precedes_restore() {
        let (store, dir) = store_in_temp();
        store.save(sample("a", "old")).unwrap();
        let path = store.receipt("a", true).unwrap().unwrap();
        std::fs::create_dir(&path).unwrap();
        let deleted = store.remove("a").unwrap().unwrap();
        assert!(store.load("a").is_err() && store.read("a").is_err());
        store.undo(deleted).unwrap();
        assert!(store.read("a").is_err());
        std::fs::remove_dir(&path).unwrap();
        store.write("a", Some(b"interrupted")).unwrap();
        let deleted = store.remove("a").unwrap().unwrap();
        std::fs::create_dir(&path).unwrap();
        assert!(store.undo(deleted).is_err());
        assert!(store.load("a").is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn sample(id: &str, title: &str) -> StoredSession {
        StoredSession {
            id: id.to_string(),
            title: title.to_string(),
            updated_ms: 0,
            grok_session: Some(format!("grok-{id}")),
            runtime: None,
            messages: vec![StoredMessage {
                math: None,
                stats: None,
                role: "user".to_string(),
                content: title.to_string(),
                thinking: None,
                attachments: Vec::new(),
            }],
        }
    }

    fn resolved_for(is_windows: bool, variables: &[(&str, &str)], temporary: &str) -> PathBuf {
        let variables: HashMap<&str, OsString> = variables
            .iter()
            .map(|(key, value)| (*key, OsString::from(value)))
            .collect();
        resolve_data_dir(
            is_windows,
            |key| variables.get(key).cloned(),
            PathBuf::from(temporary),
        )
    }

    #[test]
    fn explicit_data_directory_overrides_every_platform_default() {
        let path = resolved_for(
            true,
            &[
                ("GROK_CHAT_DATA_DIR", "D:/Chats"),
                ("LOCALAPPDATA", "C:/Users/Test/AppData/Local"),
            ],
            "C:/Temp",
        );
        assert_eq!(path, PathBuf::from("D:/Chats"));
    }

    #[test]
    fn windows_history_uses_durable_local_app_data() {
        let path = resolved_for(
            true,
            &[("LOCALAPPDATA", "C:/Users/Test/AppData/Local")],
            "C:/Temp",
        );
        assert_eq!(
            path,
            PathBuf::from("C:/Users/Test/AppData/Local/Flintglade/Consilium")
        );

        let profile_fallback = resolved_for(true, &[("USERPROFILE", "C:/Users/Test")], "C:/Temp");
        assert_eq!(
            profile_fallback,
            PathBuf::from("C:/Users/Test/AppData/Local/Flintglade/Consilium")
        );
    }

    #[test]
    fn linux_history_keeps_existing_xdg_and_home_locations() {
        assert_eq!(
            resolved_for(false, &[("XDG_DATA_HOME", "/data")], "/tmp"),
            PathBuf::from("/data/grok-chat")
        );
        assert_eq!(
            resolved_for(false, &[("HOME", "/home/test")], "/tmp"),
            PathBuf::from("/home/test/.local/share/grok-chat")
        );
    }

    #[test]
    fn save_list_load_delete_roundtrip() {
        let (store, dir) = store_in_temp();

        store.save(sample("a", "first chat")).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(5));
        let mut routed = sample("b", "second chat");
        routed.runtime = Some(StoredRuntime {
            provider: Some("codex".to_string()),
            agent: true,
            model: None,
            effort: None,
            routing_profile: None,
        });
        store.save(routed).unwrap();

        // newest first, each with the provider recorded in its runtime
        let list = store.list().unwrap();
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].id, "b");
        assert_eq!(list[1].id, "a");
        assert_eq!(list[0].provider.as_deref(), Some("codex"));
        assert_eq!(list[1].provider, None);
        // the listed provider is derived; the stored session format is unchanged
        let stored = serde_json::to_value(store.load("b").unwrap()).unwrap();
        assert!(stored.get("provider").is_none());

        // load returns full transcript and grok session for resume
        let loaded = store.load("a").unwrap();
        assert_eq!(loaded.title, "first chat");
        assert_eq!(loaded.grok_session.as_deref(), Some("grok-a"));
        assert_eq!(loaded.messages.len(), 1);

        // upsert updates in place, not duplicates
        let mut updated = sample("a", "first chat renamed");
        updated.messages.push(StoredMessage {
            math: Some(crate::MathCheck {
                status: crate::MathStatus::Verified,
                detail: "Revised once.".into(),
                original: Some("first draft".into()),
            }),
            stats: Some(Box::new(TurnStats {
                prompt: Some(1_137),
                output: Some(0),
                ..Default::default()
            })),
            role: "assistant".to_string(),
            content: "reply".to_string(),
            thinking: Some("some reasoning".to_string()),
            attachments: Vec::new(),
        });
        store.save(updated).unwrap();
        assert_eq!(store.list().unwrap().len(), 2);
        let reloaded = store.load("a").unwrap();
        assert_eq!(reloaded.messages.len(), 2);
        assert_eq!(
            reloaded.messages[1]
                .math
                .as_ref()
                .unwrap()
                .original
                .as_deref(),
            Some("first draft")
        );
        let stats = reloaded.messages[1].stats.as_ref().unwrap();
        assert_eq!(
            (stats.prompt, stats.output, stats.cached),
            (Some(1_137), Some(0), None)
        );
        // thinking round-trips through save/load
        assert_eq!(
            reloaded.messages[1].thinking.as_deref(),
            Some("some reasoning")
        );

        store.delete("a").unwrap();
        assert_eq!(store.list().unwrap().len(), 1);
        assert!(store.load("a").is_err());

        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn attachment_records_keep_metadata_but_never_unknown_file_payloads() {
        let raw = serde_json::json!({
            "role": "user",
            "content": "summarize this",
            "attachments": [{
                "kind": "text",
                "name": "notes.txt",
                "mime": "text/plain",
                "size_bytes": 42,
                "text": "private file body",
                "data": "cHJpdmF0ZQ=="
            }]
        });
        let message: StoredMessage = serde_json::from_value(raw).unwrap();
        assert_eq!(
            message.attachments,
            vec![StoredAttachment {
                kind: "text".to_string(),
                name: "notes.txt".to_string(),
                mime: Some("text/plain".to_string()),
                size_bytes: 42,
            }]
        );

        let encoded = serde_json::to_string(&message).unwrap();
        assert!(encoded.contains("notes.txt"));
        assert!(!encoded.contains("private file body"));
        assert!(!encoded.contains("cHJpdmF0ZQ"));
    }

    #[test]
    fn save_is_atomic_and_keeps_last_known_good_backup() {
        let (store, dir) = store_in_temp();
        store.save(sample("a", "first chat")).unwrap();
        let first = std::fs::read(&store.path).unwrap();
        store.save(sample("b", "second chat")).unwrap();

        assert_eq!(std::fs::read(store.backup_path()).unwrap(), first);
        assert_eq!(
            SessionStore::read_file(&store.backup_path()).unwrap().len(),
            1
        );
        assert_eq!(store.list().unwrap().len(), 2);
        assert!(!std::fs::read_dir(&dir).unwrap().any(|entry| entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .ends_with(".tmp")));

        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn corrupt_primary_is_reported_and_never_overwritten() {
        let (store, dir) = store_in_temp();
        store.save(sample("a", "first chat")).unwrap();
        store.save(sample("b", "second chat")).unwrap();
        std::fs::write(&store.path, b"{truncated").unwrap();

        let error = store.list().unwrap_err();
        assert!(error.contains("is corrupt and was not overwritten"));
        assert!(error.contains("last-known-good backup"));
        assert!(store.save(sample("c", "third chat")).is_err());
        assert_eq!(std::fs::read(&store.path).unwrap(), b"{truncated");

        let restored = store.restore_backup().unwrap();
        assert_eq!(restored, 1);
        assert_eq!(store.list().unwrap().len(), 1);

        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn missing_primary_with_backup_is_recoverable_not_silently_empty() {
        let (store, dir) = store_in_temp();
        store.save(sample("a", "first chat")).unwrap();
        store.save(sample("b", "second chat")).unwrap();
        std::fs::remove_file(&store.path).unwrap();

        let error = store.list().unwrap_err();
        assert!(error.contains("session history is missing"));
        assert!(error.contains("last-known-good backup"));
        assert_eq!(store.restore_backup().unwrap(), 1);
        assert_eq!(store.list().unwrap().len(), 1);

        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn oversized_primary_is_rejected_without_being_replaced() {
        let (store, dir) = store_in_temp();
        std::fs::create_dir_all(&dir).unwrap();
        let file = std::fs::File::create(&store.path).unwrap();
        file.set_len((MAX_SESSION_FILE_BYTES + 1) as u64).unwrap();

        let error = store.list().unwrap_err();
        assert!(error.contains("exceeds the 64 MiB limit"));
        assert!(store.save(sample("new", "must not replace")).is_err());
        assert_eq!(
            std::fs::metadata(&store.path).unwrap().len(),
            64 * 1024 * 1024 + 1
        );

        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn oversized_candidate_does_not_change_good_history_or_backup() {
        let (store, dir) = store_in_temp();
        store.save(sample("a", "first chat")).unwrap();
        let original = std::fs::read(&store.path).unwrap();

        let mut too_large = sample("b", "too large");
        too_large.messages[0].content = "x".repeat(MAX_MESSAGE_CONTENT_BYTES + 1);
        let error = store.save(too_large).unwrap_err();
        assert!(error.contains("message larger than 32 MiB"));
        assert_eq!(std::fs::read(&store.path).unwrap(), original);
        assert!(!store.backup_path().exists());

        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn duplicate_session_identifiers_are_rejected() {
        let (store, dir) = store_in_temp();
        let sessions = vec![sample("same", "one"), sample("same", "two")];
        let error = store.write_all(&sessions).unwrap_err();
        assert!(error.contains("duplicate identifier"));
        assert!(!store.path.exists());

        std::fs::remove_dir_all(dir).unwrap_or(());
    }
}
