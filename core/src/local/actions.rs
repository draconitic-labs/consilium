//! A failed send can leave real effects behind. Keep one bounded, private
//! receipt per desktop chat, independent of whether its answer was saved.
//! No prompt, path, command, output, reasoning, attachment or provider data
//! is written here. The digest binds a retry to its exact logical request.

use aws_lc_rs::digest::{Context, SHA256};
use serde::{Deserialize, Serialize};
use std::fmt::Write;
use std::sync::{Arc, Mutex};

const LIMIT: usize = 256;
/// Delimiter the desktop appends to a delivered, incomplete answer.
pub const INTERRUPTED: &str = "\n\n> Response interrupted before completion: ";
const UNAVAILABLE: &str = "The local action receipt is unavailable. Inspect the previous changes before retrying. No further actions were started.";

/// The desktop supplies its existing private atomic session writer.
/// Legacy callers keep receipts in process for the lifetime of their route.
pub trait ActionStore: Send + Sync {
    fn read(&self, chat: &str) -> Result<Option<Vec<u8>>, String>;
    fn write(&self, chat: &str, bytes: Option<&[u8]>) -> Result<(), String>;
    /// Ephemeral clients have no durable transcript. The desktop instead
    /// waits for its matching session save to finish before unlinking.
    fn answered(&self, chat: &str, _count: usize, _reply: &str) -> Result<(), String> {
        self.write(chat, None)
    }
}

#[derive(Default)]
pub(super) struct Transient(Mutex<Option<Vec<u8>>>);

impl ActionStore for Transient {
    fn read(&self, _: &str) -> Result<Option<Vec<u8>>, String> {
        Ok(self.0.lock().unwrap().clone())
    }
    fn write(&self, _: &str, bytes: Option<&[u8]>) -> Result<(), String> {
        *self.0.lock().unwrap() = bytes.map(Vec::from);
        Ok(())
    }
}

/// Stream the existing TLS stack's SHA-256 implementation. The transcript
/// and native file checks need no second serialized copy or crypto library.
#[derive(Clone)]
pub(super) struct Fingerprint(Context);

impl Fingerprint {
    pub fn new() -> Self {
        Self(Context::new(&SHA256))
    }

    pub fn finish(self) -> String {
        let mut result = String::with_capacity(64);
        for byte in self.0.finish().as_ref() {
            write!(result, "{byte:02x}").unwrap();
        }
        result
    }
}

impl std::io::Write for Fingerprint {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.update(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

pub fn receipt_key(chat: &str) -> String {
    let mut digest = Fingerprint::new();
    digest.0.update(chat.as_bytes());
    digest.finish()
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    request: String,
    // Keep only the original transcript length so consecutive interrupted
    // continuations can verify one prefix without rehashing every turn.
    messages: Option<usize>,
    actions: Vec<Action>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Action {
    fingerprint: String,
    tool: Kind,
    state: State,
}

#[derive(Serialize, Deserialize, Debug)]
enum Kind {
    Bash,
    Edit,
    Write,
}
#[derive(Serialize, Deserialize, Clone, Copy)]
enum State {
    Started,
    Completed,
    ReturnedError,
}

pub(super) struct Journal {
    store: Arc<dyn ActionStore>,
    chat: String,
    prior: usize,
    record: Record,
    unavailable: bool,
}

impl Journal {
    pub fn open(
        store: Arc<dyn ActionStore>,
        chat: &str,
        workspace: &std::path::Path,
        texts: &[(String, String)],
    ) -> Result<Self, String> {
        let mut digest = Fingerprint::new();
        digest.0.update(b"consilium-local-actions-v1\0");
        digest.0.update(chat.as_bytes());
        digest.0.update(&[0]);
        digest.0.update(workspace.as_os_str().as_encoded_bytes());
        digest.0.update(&[0]);
        let key = |messages: &[(String, String)]| {
            let mut digest = digest.clone();
            serde_json::to_writer(&mut digest, messages).map_err(|_| UNAVAILABLE)?;
            Ok::<_, String>(digest.finish())
        };
        let old = store
            .read(chat)
            .map_err(|_| UNAVAILABLE)?
            .map(|data| serde_json::from_slice::<Record>(&data).map_err(|_| UNAVAILABLE))
            .transpose()?;
        // The desktop restores an unanswered draft exactly. If text reached
        // the screen, it keeps the interrupted answer and a new user turn.
        // Never guess continuation from the wording of the user's message.
        let mut record = Record {
            request: key(texts)?,
            messages: Some(texts.len()),
            actions: vec![],
        };
        if let Some(old) = old {
            if old.request == record.request {
                record.actions = old.actions;
            } else {
                // Receipts predating the length field can bind one such pair.
                let n = old
                    .messages
                    .unwrap_or_else(|| texts.len().saturating_sub(2));
                if interrupted_suffix(texts, n) && old.request == key(&texts[..n])? {
                    record = Record {
                        messages: Some(n),
                        ..old
                    };
                }
            }
        }
        let prior = record.actions.len();
        if prior > LIMIT {
            return Err(UNAVAILABLE.into());
        }
        Ok(Self {
            store,
            chat: chat.into(),
            prior,
            record,
            unavailable: false,
        })
    }

    pub fn notice(&self) -> Option<String> {
        if self.prior == 0 {
            return None;
        }
        let list = self
            .record
            .actions
            .iter()
            .rev()
            .take(6)
            .rev()
            .map(|a| {
                let outcome = match a.state {
                    State::Completed => "completed",
                    State::ReturnedError => "returned an error, possible partial effects",
                    State::Started => "started, outcome unknown",
                };
                format!("{:?} {outcome}", a.tool)
            })
            .collect::<Vec<_>>()
            .join(". ");
        Some(format!("This request was interrupted after {} action(s). Latest outcomes in order. {list}. Inspect current state before continuing. Do not repeat these actions.",self.prior))
    }

    pub fn replayed(&self, signature: &str) -> bool {
        let fingerprint = receipt_key(signature);
        self.record.actions[..self.prior]
            .iter()
            .any(|a| a.fingerprint == fingerprint)
    }

    fn flush(&mut self) -> Result<(), String> {
        let bytes = serde_json::to_vec(&self.record).map_err(|_| UNAVAILABLE)?;
        if self.store.write(&self.chat, Some(&bytes)).is_err() {
            self.unavailable = true;
            return Err(UNAVAILABLE.into());
        }
        Ok(())
    }

    pub fn start(&mut self, tool: &str, signature: &str) -> Result<(), String> {
        if self.unavailable || self.record.actions.len() >= LIMIT {
            return Err(UNAVAILABLE.into());
        }
        let tool = match tool {
            "bash" => Kind::Bash,
            "edit_file" => Kind::Edit,
            "write_file" => Kind::Write,
            _ => return Err("Unknown action. Nothing was dispatched.".to_string()),
        };
        if self.replayed(signature) {
            return Err(
                "Already attempted before interruption. Inspect state instead of repeating it."
                    .into(),
            );
        }
        self.record.actions.push(Action {
            fingerprint: receipt_key(signature),
            tool,
            state: State::Started,
        });
        self.flush()
    }

    pub fn end(&mut self, success: bool) -> Result<(), String> {
        self.record.actions.last_mut().unwrap().state = if success {
            State::Completed
        } else {
            State::ReturnedError
        };
        self.flush().map_err(|_|"This action may have taken effect, but its final status could not be saved. Inspect the result before continuing.".into())
    }

    pub fn settle(&self, count: usize, reply: &str) -> Result<(), String> {
        if !self.record.actions.is_empty() && !self.unavailable {
            self.store
                .answered(&self.chat, count, reply)
                .map_err(|_| UNAVAILABLE)?;
        }
        Ok(())
    }
}

pub(super) fn interrupted_suffix(texts: &[(String, String)], n: usize) -> bool {
    if n == 0 || n >= texts.len() || texts[n - 1].0 != "user" {
        return false;
    }
    texts[n..].chunks(2).all(|pair| {
        let [(role, reply), (next, text)] = pair else {
            return false;
        };
        role == "assistant"
            && next == "user"
            && !text.trim().is_empty()
            && reply
                .rsplit_once(INTERRUPTED)
                .is_some_and(|(partial, reason)| {
                    // Even a whitespace token counts as delivered in the app.
                    !partial.is_empty() && !reason.trim().is_empty()
                })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fingerprints_are_stable_sha256() {
        assert_eq!(
            receipt_key("abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn interrupted_requests_match_exact_chat_and_text_without_saving_payloads() {
        let store = Arc::new(Transient::default());
        let open = |chat: &str, indent: &str| {
            Journal::open(
                store.clone(),
                chat,
                std::path::Path::new("/project/demo"),
                &[("user".into(), format!("edit\n{indent}x"))],
            )
            .unwrap()
        };
        let sig = "edit_file test/path exact replacement text";
        let mut first = open("A", "  ");
        first.start("edit_file", sig).unwrap();
        first.end(true).unwrap();
        first.start("bash", "bash run validation").unwrap();
        drop(first);
        let mut retry = open("A", "  ");
        assert!(retry.replayed(sig));
        assert!(retry.start("edit_file", sig).is_err());
        let report = retry.notice().unwrap();
        assert!(report.contains("Edit completed"));
        assert!(report.contains("Bash started, outcome unknown"));
        assert!(!open("B", "  ").replayed(sig));
        assert!(!open("A", " ").replayed(sig));
        let data = String::from_utf8(store.read("A").unwrap().unwrap()).unwrap();
        for key in [
            "test/path",
            "replacement",
            "validation",
            "/project/demo",
            "edit\\n",
        ] {
            assert!(!data.contains(key));
        }
        retry.settle(2, "Completed.").unwrap();
        assert!(open("A", "  ").notice().is_none());
    }

    #[test]
    fn only_marked_continuations_of_the_original_request_inherit_pending_effects() {
        let store = Arc::new(Transient::default());
        let open = |texts: &[(String, String)]| {
            Journal::open(store.clone(), "chat", std::path::Path::new("/work"), texts).unwrap()
        };
        let mut texts = vec![("user".into(), "append once".into())];
        let mut first = open(&texts);
        first.start("bash", "append").unwrap();
        first.end(true).unwrap();
        // Simulate an in-flight receipt created before the length was stored.
        let mut legacy = serde_json::to_value(&first.record).unwrap();
        legacy.as_object_mut().unwrap().remove("messages");
        store
            .write("chat", Some(&serde_json::to_vec(&legacy).unwrap()))
            .unwrap();
        let more = [
            ("assistant".into(), format!(" {INTERRUPTED}stopped")),
            ("user".into(), "次へ".into()),
        ];
        texts.extend(more.clone());
        let mut retry = open(&texts);
        assert!(retry.replayed("append"));
        retry.start("edit_file", "second").unwrap();
        texts.extend(more);
        let again = open(&texts);
        assert!(again.replayed("append") && again.replayed("second"));
        let mut changed = texts.clone();
        changed[0].1.push('!');
        assert!(open(&changed).notice().is_none());
        for unrelated in [
            "complete",
            &format!("partial{INTERRUPTED}"),
            &format!("{INTERRUPTED}no answer"),
        ] {
            texts[1].1 = unrelated.into();
            assert!(open(&texts).notice().is_none());
        }
    }

    #[test]
    fn corruption_cannot_silently_authorize_replay() {
        let store = Arc::new(Transient::default());
        store.write("A", Some(b"{")).unwrap();
        assert!(Journal::open(store, "A", std::path::Path::new("/work"), &[]).is_err());
    }
}
