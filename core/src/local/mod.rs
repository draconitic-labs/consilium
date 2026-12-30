//! Local mode: Consilium's own harness for models running on this computer.
//!
//! Cloud routes pass messages through untouched. This route adds the
//! specialized harness in `harness.rs`, applied only when the user picks
//! local mode. The model is served by an engine that is already running or by
//! one Consilium starts for a file on disk; `server.rs` holds the contract.

mod access;
pub use access::{AccessMode, AccessSettings, Approval, Decision, LocalAccess};
mod actions;
mod activity;
mod context;
pub use actions::{receipt_key, ActionStore, INTERRUPTED};
pub use activity::LocalActivity;
pub mod harness;
pub mod profile;
pub use profile::{LocalTuning, Placement};
pub mod repair;
pub mod sandbox;
pub mod server;
pub mod tools;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio_util::sync::CancellationToken;

use crate::api::{send_stream_event, Message, StreamEvent, StreamEventSender};
use server::{LocalModel, Source};

/// What the last request left behind: the exact wire history (with tool
/// calls, results and reasoning) and the text history it corresponds to. A
/// follow-up message continues from it, so the model remembers what its
/// tools showed and the server's prompt cache stays warm.
#[derive(Clone)]
struct Memory {
    access: Option<LocalAccess>,
    model_id: String,
    family: profile::Family,
    scope: Option<String>,
    base: String,
    program: Option<[u8; 32]>,
    cwd: std::path::PathBuf,
    effort: Option<String>,
    agent: bool,
    texts: Vec<(String, String)>,
    history: context::History,
    prior_results: usize,
    unfinished: bool,
}

#[derive(Default)]
struct Inner {
    model: Option<String>,
    effort: Option<String>,
    memory: Option<Memory>,
    instructions: String,
    study: bool,
}

/// The settings that produced a preview, from the same locked snapshot.
#[derive(Clone, Debug)]
pub struct InstructionPreview {
    pub text: String,
    pub study: bool,
    pub customized: bool,
}

#[derive(Clone, Default)]
pub struct LocalBackend {
    inner: Arc<Mutex<Inner>>,
    scope: Option<String>,
    receipts: Option<Arc<dyn ActionStore>>,
    transient: Arc<actions::Transient>,
    /// Only scoped desktop requests have a receiver for the terminal
    /// boundary. A clone for a different request cannot publish to this one.
    completion: Option<Arc<std::sync::OnceLock<Completion>>>,
    monitor: Option<activity::Monitor>,
    access: Option<LocalAccess>,
    tuning: LocalTuning,
}

struct Completion {
    progress: usize,
    sample: Option<String>,
    math: Option<tools::checks::MathCheck>,
}

/// Offline check for an engine Consilium can start or explicit endpoints.
pub fn route_available() -> bool {
    server::Engine::configured().is_some()
        || server::Engine::basalt_installed()
        || std::env::var("CONSILIUM_LOCAL_ENDPOINTS").is_ok_and(|v| !v.trim().is_empty())
}

/// Stops the engine Consilium started, if any. Called on app exit so
/// a large model does not keep the GPU after Consilium closes; set
/// CONSILIUM_LOCAL_KEEP_SERVER=1 to keep it loaded between runs instead.
pub fn shutdown_managed_server() {
    server::shutdown(std::env::var_os("CONSILIUM_LOCAL_KEEP_SERVER").is_some());
}

// Match the exact submitted transcript, including role and indentation.
fn transcript(messages: &[Message]) -> Vec<(String, String)> {
    messages
        .iter()
        .map(|m| (m.role.to_ascii_lowercase(), m.content.clone()))
        .collect()
}

impl LocalBackend {
    pub fn new() -> Self {
        let backend = Self::default();
        {
            let mut inner = backend.lock();
            inner.model = std::env::var("CONSILIUM_LOCAL_MODEL")
                .ok()
                .filter(|m| !m.trim().is_empty() && m != "auto");
            if let Ok(value) = std::env::var("CONSILIUM_LOCAL_INSTRUCTIONS") {
                if let Ok(text) = instruction_text(&value) {
                    inner.instructions = text.into();
                }
            }
        }
        backend
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().expect("local backend lock poisoned")
    }

    /// Attach identity to the route clone for one send. A route's shared
    /// provider selection stays independent of the current desktop chat.
    pub fn for_chat(mut self, id: String, receipts: Arc<dyn ActionStore>) -> Self {
        self.scope = Some(id);
        self.receipts = Some(receipts);
        self.completion = Some(Arc::new(std::sync::OnceLock::new()));
        self
    }

    pub fn with_session(mut self, settings: Option<(LocalAccess, LocalTuning)>) -> Self {
        let (access, tuning) = settings.unzip();
        self.access = access;
        self.tuning = tuning.unwrap_or_default();
        self
    }

    fn policy(&self, agent: bool) -> Result<Option<sandbox::Policy>, String> {
        if !agent {
            return Ok(None);
        }
        let Some(access) = &self.access else {
            return Ok(Some(tool_policy()));
        };
        if access.settings().mode == AccessMode::Chat {
            return Err("Choose a tool access mode before running an agent.".into());
        }
        sandbox::Policy::for_session(&server::state_dir().join("local-agent"), access.settings())
            .map(Some)
    }

    /// Attach an observer to this route clone, never to shared provider state.
    pub fn with_activity(mut self, sink: impl Fn(LocalActivity) + Send + Sync + 'static) -> Self {
        self.monitor = Some(Arc::new(sink));
        self
    }

    /// Terminal stream boundary and, for a short reply, just its visible
    /// final step. A long preamble must not suppress the independent check.
    pub fn completed_step(&self) -> (usize, Option<&str>) {
        self.completion
            .as_ref()
            .and_then(|v| v.get())
            .map_or((0, None), |c| (c.progress, c.sample.as_deref()))
    }

    pub fn math_check(&self) -> Option<&tools::checks::MathCheck> {
        self.completion.as_ref()?.get()?.math.as_ref()
    }

    /// Explicit input only. Never discover a prompt by walking the
    /// working directory or reuse it on a different provider.
    pub fn instructions(&self, command: &str, agent: bool) -> Result<String, String> {
        self.instruction_preview(command, agent)
            .map(|preview| preview.text)
    }

    pub fn instruction_preview(
        &self,
        command: &str,
        agent: bool,
    ) -> Result<InstructionPreview, String> {
        let mut inner = self.lock();
        let help = "Choose /instructions study for brief answers in Chat mode or /instructions general to switch back. Use /instructions set TEXT for preferences or /instructions clear to reset both. Applies to Local until you close the app.";
        match command.trim() {
            "/instructions" => (),
            "/instructions study" if agent => {
                return Err(
                    "Choose Chat access to select Study. Your tool instructions are unchanged."
                        .into(),
                );
            }
            "/instructions study" => inner.study = true,
            "/instructions general" => inner.study = false,
            "/instructions clear" => {
                inner.instructions.clear();
                inner.study = false;
            }
            input => {
                let value = input
                    .strip_prefix("/instructions set ")
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or(help)?;
                inner.instructions = instruction_text(value)?.into();
            }
        }
        let (family, discovery) = match &inner.memory {
            Some(memory) => (memory.family, ""),
            None => {
                let id = inner.model.as_deref().unwrap_or("auto");
                let key = match id.strip_prefix("file:") {
                    Some(path) => server::file_profile_hint(std::path::Path::new(path)),
                    None => display_name(id),
                };
                (profile::profile_for(&key).family, " before model discovery")
            }
        };
        let policy = self.policy(agent)?;
        let cwd = policy
            .as_ref()
            .map(|p| p.workspace.clone())
            .unwrap_or_else(tools::home);
        let prompt = local_prompt(family, agent, &cwd, &inner, policy.as_ref());
        let mode = match (agent, inner.study) {
            (true, true) => "Tools (Study paused)",
            (true, false) => "Tools",
            (false, true) => "Study",
            (false, false) => "Chat",
        };
        Ok(InstructionPreview {
            text: format!("Local system prompt · {mode} preview{discovery}\n{prompt}\n\n{help}"),
            study: inner.study,
            customized: !inner.instructions.is_empty(),
        })
    }

    /// Inspect the most recent matching submission only. Return no assistant
    /// reasoning or earlier tool events.
    pub fn tool_results(&self, chat_id: &str, submitted: &[Message]) -> Vec<serde_json::Value> {
        let inner = self.lock();
        let Some(m) = inner
            .memory
            .as_ref()
            .filter(|m| m.scope.as_deref() == Some(chat_id))
        else {
            return vec![];
        };
        let n = m.texts.len() - usize::from(!m.unfinished);
        if n != submitted.len() || m.texts[..n] != transcript(submitted) {
            return vec![];
        }
        m.history.results_since(m.prior_results)
    }

    pub fn context(&self, chat_id: &str, compact: bool) -> Result<String, String> {
        self.with_history(chat_id, |history| {
            if compact {
                history.manual()
            } else {
                history.report()
            }
        })
    }

    pub fn compact_context(&self, chat_id: &str) -> Result<Option<(usize, usize)>, String> {
        self.with_history(chat_id, context::History::manual_reduction)
    }

    fn with_history<T>(
        &self,
        chat_id: &str,
        action: impl FnOnce(&mut context::History) -> T,
    ) -> Result<T, String> {
        let mut inner = self.lock();
        let memory = inner
            .memory
            .as_mut()
            .filter(|m| m.scope.as_deref() == Some(chat_id))
            .ok_or_else(|| {
                "This chat has no active local context. Send a local message first.".to_string()
            })?;
        Ok(action(&mut memory.history))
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

    /// A stopped first turn may already own evidence, even before it
    /// streams any answer text. Check the scope of this request's clone.
    pub fn has_retained_context(&self) -> bool {
        self.lock()
            .memory
            .as_ref()
            .is_some_and(|m| m.scope == self.scope)
    }

    /// The model id, as the app's model list knows it ("auto" when none was
    /// chosen). The app compares it with list ids and saved sessions and
    /// shows the list's name for it.
    pub fn model_label(&self) -> String {
        self.model().unwrap_or_else(|| "auto".to_string())
    }

    pub async fn models(&self) -> Vec<LocalModel> {
        let managed = server::running_server().await;
        let mut models = server::discover(managed.as_ref().map(|r| r.port)).await;
        // An invalid saved context is left unmatched until the user chooses
        // a valid setting. resolve() reports the precise cause on send.
        let _ = LocalModel::bind_context(&mut models, self.model().as_deref());
        if let Some(worker) = managed {
            if let Some(model) = models.iter_mut().find(|m| {
                matches!(&m.source, Source::File { path, .. } if *path == worker.model_path
                    && m.engine()
                        .is_some_and(|e| e.argv(path, worker.port) == worker.command))
            }) {
                let info = server::engine_info(&worker.base_url()).await;
                if let Some(engine) = model.engine().filter(|e| {
                    info.program_key.is_some() || e.name != "Draconitic" && info.context.is_some()
                }) {
                    model.description = format!("{} · loaded", engine.name);
                    model.info = Some(info);
                }
            }
        }
        models
    }

    /// A saved model ID can only select an entry in the current catalog.
    /// Never pass a transcript's path or URL directly to the engine.
    async fn resolve(&self) -> Result<LocalModel, String> {
        let selected = self.model();
        // A saved file ID still has to match the current catalog, but it
        // needn't wait for an engine that another client is still loading.
        let models = if selected
            .as_deref()
            .is_some_and(|id| id.starts_with("file:"))
        {
            let mut files = server::discover_files().await;
            LocalModel::bind_context(&mut files, selected.as_deref())?;
            files
        } else {
            self.models().await
        };
        if let Some(id) = selected {
            return models.into_iter().find(|m| m.id == id).ok_or_else(|| {
                "The selected local model is unavailable. Check its files or server, or choose another model.".into()
            });
        }
        if models.is_empty() {
            return Err("No local model found. Start Ollama, LM Studio or another local server, or put GGUF files in ~/models and llama-server on PATH.".into());
        }
        LocalModel::automatic(&models).cloned().ok_or_else(|| {
            "Choose a model first. No file on disk has an engine that can run it.".into()
        })
    }

    pub async fn stream_chat(
        &self,
        messages: Vec<Message>,
        agent: bool,
        cancel: CancellationToken,
        tx: StreamEventSender,
    ) {
        let mut ui = harness::Ui {
            tx: tx.clone(),
            cancel: cancel.clone(),
        }
        .observe(self.monitor.clone());
        ui.access = self.access.clone();
        ui.tuning = self.tuning;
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
        ui: &activity::RequestUi,
    ) -> Result<(), String> {
        ui.report(LocalActivity::Resolving);
        let model = tokio::select! {
            _ = ui.cancel.cancelled() => return Ok(()),
            model = self.resolve() => model?,
        };
        if agent
            && self
                .access
                .as_ref()
                .is_some_and(|a| a.settings().mode.host())
            && !model.engine().is_some_and(|e| e.managed())
        {
            return Err(
                "PC modes need a model file that Consilium runs itself, not a server started elsewhere.".into(),
            );
        }
        // Keep the managed worker leased across every HTTP and tool round.
        let (base_url, request_model, _managed) = match &model.source {
            Source::Endpoint { base_url, model } => (base_url.clone(), model.clone(), None),
            Source::File { path, .. } => {
                if !model.available {
                    return Err(model.description.clone());
                }
                if agent && model.details().is_some_and(|d| !d.tools) {
                    return Err(
                        "This file supports text chat only. Choose Chat access to send your draft."
                            .into(),
                    );
                }
                let mut engine = model.engine().ok_or_else(|| {
                    format!("{} {}", model.name, server::unavailable_reason(path))
                })?;
                match self.tuning.placement {
                    Placement::Auto => {}
                    Placement::MapExperts
                        if engine.name == "Basalt" && model.profile_key() == "qwen4" =>
                    {
                        engine.command.push("--mmap-experts".into());
                    }
                    Placement::WithoutAmd
                        if engine.name == "Draconitic" && model.profile_key() == "qwen4" =>
                    {
                        engine.command.retain(|s| s != "--amd-experts");
                    }
                    _ => return Err(
                        "This placement is unavailable for the selected model. Choose Automatic."
                            .into(),
                    ),
                }
                if !engine.loads(path) {
                    return Err(format!(
                        "{} does not load {} files (it loads: {}). Add the type to CONSILIUM_LOCAL_FORMATS if it does.",
                        engine.name,
                        path.extension().map(|e| e.to_string_lossy().into_owned()).unwrap_or_default(),
                        engine.formats.join(", ")
                    ));
                }
                ui.report(LocalActivity::Loading {
                    model_id: model.id.clone(),
                });
                let progress = |text: String| {
                    if !ui.monitored() {
                        let _ = ui.tx.try_send(StreamEvent::Thought(text));
                    }
                };
                let server =
                    server::acquire_server(&engine, path, &progress, &ui.cancel, &|event| {
                        ui.report(event)
                    })
                    .await?;
                (
                    server.record.base_url(),
                    server::file_name(path),
                    Some(server),
                )
            }
        };
        // The picker may have observed a different worker before the lease.
        let mut info = match model.info.as_ref().filter(|_| _managed.is_none()) {
            Some(info) => info.clone(),
            None => tokio::select! {
                _ = ui.cancel.cancelled() => return Ok(()),
                info = server::engine_info(&base_url) => info,
            },
        };
        info.basalt = _managed.as_ref().is_some_and(|worker| {
            worker
                .record
                .command
                .iter()
                .any(|a| a == "--fit-max-tokens")
        }) && model.engine().is_some_and(|e| e.name == "Basalt");
        let key = model.profile_key();
        let family = info
            .chat_family
            .as_deref()
            .filter(|f| {
                matches!(
                    *f,
                    "qwen3"
                        | "qwen35"
                        | "qwen38"
                        | "qwen4"
                        | "nemochonk"
                        | "gemma4"
                        | "minicpm5_moe"
                        | "muse-glimmer"
                        | "inkling2_loop"
                )
            })
            .unwrap_or(&key);
        let profile = profile::profile_for(family);
        let context_tokens =
            info.window(model.requested_context(profile.context), _managed.is_some());
        if ui.monitored() {
            ui.report(LocalActivity::Ready {
                model_id: model.id.clone(),
                profile: profile.label,
                window: context_tokens,
                reported: info.context.filter(|n| *n > 0 || context_tokens == 0),
            });
            if let Some(summary) = &info.accelerator {
                ui.report(LocalActivity::Accelerator {
                    summary: summary.clone(),
                });
            }
        }
        if context_tokens == 0 {
            return Err("The local engine has no free context capacity. Free memory or select another model.".into());
        }
        let effort = self.effort();
        let policy = self.policy(agent)?;
        let cwd = policy
            .as_ref()
            .map(|p| p.workspace.clone())
            .unwrap_or_else(tools::home);
        let (prompt, study) = {
            let inner = self.lock();
            (
                local_prompt(profile.family, agent, &cwd, &inner, policy.as_ref()),
                inner.study && !agent,
            )
        };
        if !ui.monitored() {
            ui.thought(&format!(
                "Local · {} · {} profile · effort {} · {} context{}\n",
                model.name,
                profile.label,
                effort.as_deref().unwrap_or("normal"),
                context_tokens,
                if study { " · Study" } else { "" }
            ))
            .await;
        }

        let texts = transcript(&messages);
        let remembered = self
            .lock()
            .memory
            .as_ref()
            .filter(|memory| {
                memory.model_id == model.id
                    && memory.family == profile.family
                    && memory.scope == self.scope
                    && memory.agent == agent
                    && (!agent
                        || match (&self.access, &memory.access) {
                            (Some(a), Some(b)) => a.same_session(b),
                            (None, None) => true,
                            _ => false,
                        })
                    && memory.base == base_url
                    && memory.cwd == cwd
                    && memory.program == info.program_key
                    && texts.last().is_some_and(|t| t.0 == "user")
                    && texts.starts_with(&memory.texts)
                    && if memory.unfinished {
                        texts.len() == memory.texts.len()
                            || actions::interrupted_suffix(&texts, memory.texts.len())
                    } else {
                        texts.len() == memory.texts.len() + 1
                    }
            })
            .map(|m| {
                let mut history = m.history.clone();
                if m.effort != effort {
                    history.accepted(None, None);
                }
                (history, m.texts.len(), m.unfinished)
            });
        let mut history = match remembered {
            Some((mut wire, start, unfinished)) => {
                wire.update_system(harness::system_text(&prompt, &messages));
                let mut restored = false;
                for (role, text) in &texts[start..] {
                    if role == "user" {
                        restored |= wire.follow_up(text.clone());
                    } else {
                        // Only a visible, explicitly marked partial can occur here.
                        wire.push(serde_json::json!({"role":"assistant","content":text.trim()}));
                    }
                }
                if unfinished {
                    ui.preview("\n[Consilium · resuming from this chat's completed tool results. Check for changes since interruption.]\n").await;
                }
                if restored {
                    ui.preview(
                        "\n[Consilium · restored matching evidence from earlier in this chat]\n",
                    )
                    .await;
                }
                wire
            }
            None => context::History::new(harness::wire_from_history(&prompt, &messages)),
        };

        let client = server::local_http()
            .connect_timeout(Duration::from_secs(5))
            .build()
            .map_err(|e| e.to_string())?;
        let session = harness::Session {
            client: &client,
            base_url: &base_url,
            model: &request_model,
            profile: &profile,
            effort: effort.as_deref(),
            info,
            context_tokens,
        };
        let mut workspace = tools::Workspace::with_policy(cwd.clone(), policy);
        if agent {
            workspace.review_scope = format!("{:?}/{}", self.scope, model.id);
            let store = self
                .receipts
                .clone()
                .unwrap_or_else(|| self.transient.clone());
            let journal = actions::Journal::open(
                store,
                self.scope.as_deref().unwrap_or_default(),
                &cwd,
                &texts,
            )?;
            if let Some(note) = journal.notice() {
                ui.preview(&format!("\n[Consilium · {note}]\n")).await;
                history.feedback(&note);
            }
            workspace.journal = Some(journal);
        }
        let before = history.settled();
        let result = match harness::run(&session, &mut history, agent, &mut workspace, ui).await {
            Ok((mut text, start)) => {
                if let Some(slot) = &self.completion {
                    let mut reply = if start == 0 {
                        text
                    } else {
                        text.split_off(start)
                    };
                    let question = messages
                        .last()
                        .filter(|m| m.role == "user")
                        .map_or("", |m| m.content.as_str());
                    let math = session
                        .review_math(&mut history, question, &mut reply, ui)
                        .await;
                    let _ = slot.set(Completion {
                        progress: start,
                        sample: (reply.len() <= tools::checks::MATH_LIMIT).then(|| reply.clone()),
                        math,
                    });
                    Ok(reply)
                } else {
                    Ok(text)
                }
            }
            Err(error) => Err(error),
        };
        let answered = result
            .as_ref()
            .ok()
            .filter(|s| !ui.cancel.is_cancelled() && !s.is_empty());
        let mut texts = texts;
        if let Some(reply) = answered {
            if let Some(journal) = workspace.journal {
                if journal.settle(texts.len() + 1, reply).is_err() {
                    ui.preview(
                        "\n[Consilium · could not settle this turn's private action receipt]\n",
                    )
                    .await;
                }
            }
            texts.push(("assistant".to_string(), reply.clone()));
        } else if history.settled() > before {
            // Keep the evidence and the unresolved action receipt. Neither a
            // budget stop nor a failed request acknowledges an earlier effect.
            history.keep_through_last_result();
        } else {
            return result.map(drop);
        }
        let program = session.info.program_key;
        self.lock().memory = Some(Memory {
            access: self.access.clone(),
            model_id: model.id.clone(),
            family: profile.family,
            agent,
            texts,
            scope: self.scope.clone(),
            base: base_url,
            program,
            cwd,
            effort,
            history,
            prior_results: before,
            unfinished: answered.is_none(),
        });
        ui.report(LocalActivity::ContextRetained);
        result.map(drop)
    }
}

fn instruction_text(value: &str) -> Result<&str, &'static str> {
    let value = value.trim();
    if value.len() > 1024 || value.contains('\0') {
        return Err("Keep Local instructions within 1,024 bytes and omit NULs.");
    }
    Ok(value)
}

fn tool_policy() -> sandbox::Policy {
    sandbox::Policy::from_env(&server::state_dir().join("local-agent"))
}

fn local_prompt(
    family: profile::Family,
    agent: bool,
    cwd: &std::path::Path,
    inner: &Inner,
    policy: Option<&sandbox::Policy>,
) -> String {
    // Use the short study profile in place of the general chat text.
    // Tool guidance always comes from the selected model's regular profile.
    let mut prompt = if inner.study && !agent {
        "Work out and check the requested results before writing the first line. In the answer, use compact plain text and simple equations. Skip headings, tables, repeated questions and filler. Address every requested part, including any counterexample or uncertainty. Aim for 80 words.".to_owned()
    } else {
        harness::prompt(family, agent, cwd)
    };
    if let Some(policy) = policy {
        prompt.push('\n');
        prompt.push_str(&policy.describe());
    }
    if !inner.instructions.is_empty() {
        prompt.push_str("\n\nOwner preferences for local answers\n");
        prompt.push_str(&inner.instructions);
    }
    prompt
}

#[test]
fn study_is_explicit_chat_only_and_preserves_personal_preferences() {
    let local = LocalBackend::default();
    let preview = |s, tools| local.instructions(s, tools).unwrap();
    let base = preview("/instructions", false);
    let chat = preview("/instructions set Prefer SI units.", false);
    let tools = preview("/instructions", true);
    assert!(local.instructions("/instructions study", true).is_err());
    assert_eq!(preview("/instructions", false), chat);
    let study = preview("/instructions study", false);
    assert!(study.contains("Study preview") && study.contains("Aim for 80 words."));
    assert_eq!(study.matches("Prefer SI units.").count(), 1);
    let paused = preview("/instructions", true);
    assert_eq!(paused.replace("Tools (Study paused)", "Tools"), tools);
    assert_eq!(preview("/instructions general", false), chat);
    preview("/instructions study", false);
    assert_eq!(preview("/instructions clear", false), base);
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
        println!("wire messages kept: {}", memory.history.messages().len());
    }
}
