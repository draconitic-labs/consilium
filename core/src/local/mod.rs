//! Local mode: Consilium's own harness for models running on this computer.
//!
//! Cloud routes pass messages through untouched. This route adds the
//! specialized harness in `harness.rs`, applied only when the user picks
//! local mode. It works with any engine that speaks the OpenAI-style chat
//! API: Consilium starts one for model files on disk
//! (`CONSILIUM_LOCAL_ENGINE`, or llama.cpp's `llama-server` when that is not
//! set) or uses one already running, over the contract in `server.rs`. The
//! agent's tools keep to the sandbox in `sandbox.rs`.

pub mod harness;
pub mod profile;
pub mod repair;
pub mod sandbox;
pub mod server;
pub mod tools;

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use crate::api::{send_stream_event, Message, StreamEvent, StreamEventSender};
use server::{LocalModel, Source};

const CATALOG_TTL: Duration = Duration::from_secs(20);

/// What the last request left behind: the exact wire history (with tool
/// calls, results and reasoning) and the text history it corresponds to. A
/// follow-up message continues from it, so the model remembers what its
/// tools showed and the server's prompt cache stays warm.
#[derive(Clone)]
struct Memory {
    model_id: String,
    agent: bool,
    texts: Vec<(String, String)>,
    wire: Vec<Value>,
}

#[derive(Default)]
struct Inner {
    model: Option<String>,
    effort: Option<String>,
    memory: Option<Memory>,
    catalog: Option<(Instant, Vec<LocalModel>)>,
}

#[derive(Clone, Default)]
pub struct LocalBackend {
    inner: Arc<Mutex<Inner>>,
}

/// Local mode can run when there is an engine to start (configured, or
/// llama.cpp's `llama-server` found) and a folder of models, or the user
/// listed endpoints. Cheap and offline, for the provider catalog.
pub fn route_available() -> bool {
    (server::Engine::configured().is_some() && !server::model_dirs().is_empty())
        || std::env::var("CONSILIUM_LOCAL_ENDPOINTS").is_ok_and(|v| !v.trim().is_empty())
}

/// Stops the engine Consilium started, if any. Called on app exit so
/// a large model does not keep the GPU after Consilium closes; set
/// CONSILIUM_LOCAL_KEEP_SERVER=1 to keep it loaded between runs instead.
pub fn shutdown_managed_server() {
    if std::env::var_os("CONSILIUM_LOCAL_KEEP_SERVER").is_some() {
        return;
    }
    let path = server::state_dir().join("local-server.json");
    if let Some(record) = std::fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str::<server::ServerRecord>(&text).ok())
    {
        record.stop();
    }
}

/// Whitespace-insensitive text, for matching the transcript the app sends
/// against the one the harness remembers (they can differ in spacing
/// around tool calls that were held back from the screen).
fn comparable(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn trimmed_texts(messages: &[Message]) -> Vec<(String, String)> {
    messages
        .iter()
        .map(|m| (m.role.to_ascii_lowercase(), comparable(&m.content)))
        .collect()
}

impl LocalBackend {
    pub fn new() -> Self {
        let backend = Self::default();
        backend.lock().model = std::env::var("CONSILIUM_LOCAL_MODEL")
            .ok()
            .filter(|m| !m.trim().is_empty());
        backend
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().expect("local backend lock poisoned")
    }

    pub fn model(&self) -> Option<String> {
        self.lock().model.clone()
    }

    pub fn set_model(&self, model: Option<String>) {
        let mut inner = self.lock();
        inner.model = model;
        inner.memory = None;
    }

    pub fn effort(&self) -> Option<String> {
        self.lock().effort.clone()
    }

    pub fn set_effort(&self, effort: Option<String>) {
        self.lock().effort = effort;
    }

    pub fn reset_session(&self) {
        self.lock().memory = None;
    }

    /// The model id, as the app's model list knows it ("auto" when none was
    /// chosen). The app compares it with list ids and saved sessions and
    /// shows the list's name for it.
    pub fn model_label(&self) -> String {
        self.model().unwrap_or_else(|| "auto".to_string())
    }

    /// Every local model, cached briefly because discovery probes ports.
    pub async fn models(&self) -> Vec<LocalModel> {
        if let Some((at, models)) = &self.lock().catalog {
            if at.elapsed() < CATALOG_TTL {
                return models.clone();
            }
        }
        let managed = server::running_server().await.map(|r| r.port);
        let models = server::discover(managed).await;
        self.lock().catalog = Some((Instant::now(), models.clone()));
        models
    }

    async fn resolve(&self) -> Result<LocalModel, String> {
        let selected = self.model();
        if let Some(id) = &selected {
            if let Some(path) = id.strip_prefix("file:") {
                let path = PathBuf::from(path);
                if !path.exists() {
                    return Err(format!(
                        "The model file {} is no longer there.",
                        path.display()
                    ));
                }
                return Ok(LocalModel {
                    id: id.clone(),
                    name: display_name(id),
                    description: String::new(),
                    source: Source::File {
                        bytes: std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0),
                        path,
                    },
                });
            }
            if let Some((base, model)) = id.split_once('#') {
                return Ok(LocalModel {
                    id: id.clone(),
                    name: model.to_string(),
                    description: String::new(),
                    source: Source::Endpoint {
                        base_url: base.to_string(),
                        model: model.to_string(),
                    },
                });
            }
        }
        let models = self.models().await;
        match &selected {
            Some(id) => models.into_iter().find(|m| &m.id == id || m.name == *id),
            None => models.into_iter().next(),
        }
        .ok_or_else(|| {
            "No local model was found. Install llama.cpp's llama-server or set CONSILIUM_LOCAL_ENGINE to the command that starts your engine, and keep model files in ~/models or a folder listed in CONSILIUM_MODEL_DIRS; or start the engine yourself on a usual port or one listed in CONSILIUM_LOCAL_ENDPOINTS.".to_string()
        })
    }

    pub async fn stream_chat(
        &self,
        messages: Vec<Message>,
        agent: bool,
        cancel: CancellationToken,
        tx: StreamEventSender,
    ) {
        let ui = harness::Ui {
            tx: tx.clone(),
            cancel: cancel.clone(),
        };
        match self.run(messages, agent, &ui).await {
            Ok(()) => {
                send_stream_event(&tx, &cancel, StreamEvent::Finished).await;
            }
            Err(error) => {
                send_stream_event(&tx, &cancel, StreamEvent::Error(error)).await;
            }
        }
    }

    async fn run(
        &self,
        messages: Vec<Message>,
        agent: bool,
        ui: &harness::Ui,
    ) -> Result<(), String> {
        let model = self.resolve().await?;
        let (base_url, request_model) = match &model.source {
            Source::Endpoint { base_url, model } => {
                // The engine's replies drive the agent's tools, so only an
                // engine this user runs, or one they listed, is used.
                server::check_endpoint(base_url)?;
                (base_url.clone(), model.clone())
            }
            Source::File { path, .. } => {
                let engine = server::Engine::configured().ok_or_else(|| {
                    "No engine is set to start this model. Set CONSILIUM_LOCAL_ENGINE to the command that starts your engine.".to_string()
                })?;
                if !engine.loads(path) {
                    return Err(format!(
                        "{} does not load {} files (it loads: {}). Add the type to CONSILIUM_LOCAL_FORMATS if it does.",
                        engine.name,
                        path.extension().map(|e| e.to_string_lossy().into_owned()).unwrap_or_default(),
                        engine.formats.join(", ")
                    ));
                }
                let tx = ui.tx.clone();
                let progress = move |text: String| {
                    let _ = tx.try_send(StreamEvent::Thought(text));
                };
                let record = server::ensure_server(&engine, path, &progress).await?;
                (record.base_url(), model.profile_key())
            }
        };
        let profile = profile::profile_for(&model.profile_key());
        let info = server::engine_info(&base_url).await;
        let context_tokens = info.context.unwrap_or(u64::from(profile.context));
        let effort = self.effort();
        ui.thought(&format!(
            "Local · {} · {} profile · effort {} · {} context\n",
            model.name,
            profile.label,
            effort.as_deref().unwrap_or("normal"),
            context_tokens
        ))
        .await;

        let agent_dir = server::state_dir().join("local-agent");
        let policy = sandbox::Policy::from_env(&agent_dir);
        let cwd = policy.workspace.clone();
        let texts = trimmed_texts(&messages);
        let remembered = self.lock().memory.clone().filter(|memory| {
            memory.model_id == model.id
                && memory.agent == agent
                && texts.len() == memory.texts.len() + 1
                && texts[..memory.texts.len()] == memory.texts[..]
        });
        let wire = match remembered {
            Some(memory) => {
                let mut wire = memory.wire;
                let last = messages
                    .last()
                    .map(|m| m.content.trim().to_string())
                    .unwrap_or_default();
                wire.push(json!({"role": "user", "content": last}));
                wire
            }
            None => harness::wire_from_history(
                &harness::system_prompt(agent, &cwd, &policy.describe()),
                &messages,
            ),
        };

        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(5))
            .build()
            .map_err(|e| e.to_string())?;
        let session = harness::Session {
            client: &client,
            base_url: &base_url,
            model: &request_model,
            profile: &profile,
            effort: effort.as_deref(),
            levels: &info.levels,
            reasoning_end: info.reasoning_end,
            context_tokens,
        };
        let mut workspace = tools::Workspace::new(policy, agent_dir);
        let outcome = harness::run(&session, wire, agent, &mut workspace, ui).await?;
        let mut texts = texts;
        texts.push(("assistant".to_string(), comparable(&outcome.answer)));
        self.lock().memory = Some(Memory {
            model_id: model.id.clone(),
            agent,
            texts,
            wire: outcome.wire,
        });
        Ok(())
    }
}

/// A readable name for a model id.
pub fn display_name(id: &str) -> String {
    if let Some(path) = id.strip_prefix("file:") {
        return std::path::Path::new(path)
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.to_string());
    }
    id.split_once('#')
        .map(|(_, model)| model.to_string())
        .unwrap_or_else(|| id.to_string())
}

#[cfg(test)]
mod live_tests {
    use super::*;

    /// Runs the whole local route against a real model:
    /// CONSILIUM_TEST_LOCAL_MODEL=file:/path/to/model.gguf cargo test -p grok-chat-core live_local -- --ignored --nocapture
    #[tokio::test]
    #[ignore]
    async fn live_local_agent_turn() {
        let model =
            std::env::var("CONSILIUM_TEST_LOCAL_MODEL").expect("set CONSILIUM_TEST_LOCAL_MODEL");
        let backend = LocalBackend::new();
        backend.set_model(Some(model));
        let prompt = std::env::var("CONSILIUM_TEST_LOCAL_PROMPT").unwrap_or_else(|_| {
            "How many entries are in /etc/skel, and what are they called? Use your tools."
                .to_string()
        });
        for (round, text) in [
            prompt,
            "Thanks. Now say in one sentence what tool you used.".to_string(),
        ]
        .into_iter()
        .enumerate()
        {
            let mut history = vec![Message {
                role: "user".into(),
                content: text,
            }];
            if round == 1 {
                let memory = backend
                    .lock()
                    .memory
                    .clone()
                    .expect("memory after first round");
                history = memory
                    .texts
                    .iter()
                    .map(|(role, content)| Message {
                        role: role.clone(),
                        content: content.clone(),
                    })
                    .chain(history)
                    .collect();
            }
            let (tx, mut rx) = crate::api::stream_event_channel();
            let runner = backend.clone();
            let task = tokio::spawn(async move {
                runner
                    .stream_chat(history, true, CancellationToken::new(), tx)
                    .await
            });
            let (mut answer, mut thoughts) = (String::new(), String::new());
            while let Some(event) = rx.recv().await {
                match event {
                    StreamEvent::Token(t) => answer.push_str(&t),
                    StreamEvent::Thought(t) => thoughts.push_str(&t),
                    StreamEvent::Error(e) => panic!("local route failed: {e}"),
                    StreamEvent::Finished => {}
                }
            }
            task.await.unwrap();
            let harness_lines: Vec<&str> = thoughts
                .lines()
                .filter(|l| {
                    l.starts_with('▸')
                        || l.starts_with("  ⎿")
                        || l.starts_with('[')
                        || l.starts_with("Local ·")
                        || l.starts_with("Starting")
                        || l.contains("loaded")
                })
                .collect();
            println!(
                "--- round {round} harness lines\n{}\n--- answer\n{answer}\n",
                harness_lines.join("\n")
            );
            assert!(!answer.trim().is_empty());
        }
        let memory = backend.lock().memory.clone().unwrap();
        println!("wire messages kept: {}", memory.wire.len());
    }
}
