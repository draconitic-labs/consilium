//! Consilium's state and what changes it. The views (in `views/`) only read
//! it. Every backend call runs off the UI thread (`Ctx::spawn`) and comes
//! back as a message; streamed replies arrive through the forwarder in
//! `main.rs`, a few tokens at a time.

use crate::activity::{Context as LocalContext, Run};
use crate::backend::*;
use crate::util;
use crate::widgets::field_view::{FieldHost, SharedField, Want};
use consilium_field::Mood;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};
use wisp::event::{DragData, Key, KeyEvent};
use wisp::geom::Rect;
use wisp::prelude::*;

mod local;
pub use local::{Engine, FolderKind, LocalMsg, LocalSession};
mod persistence;
pub use persistence::SaveState;

const MODEL_REFRESH: Duration = Duration::from_secs(10);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    Chat,
    Agents,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuKind {
    Provider,
    Engine,
    Access,
    Temperature,
    TopP,
    TopK,
    Placement,
    Model,
    Local(crate::views::catalog::Field),
    Effort,
    Route,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AgentTab {
    Activity,
    Terminal,
}

/// A region that waits for data.
#[derive(Clone, Debug, PartialEq)]
pub enum Load<T> {
    Waiting,
    Ready(T),
    Wrong(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Attachment {
    /// `image` or `text`.
    pub kind: String,
    pub name: String,
    pub mime: String,
    pub size: u64,
    /// Base64 for an image, the file's text for a text file.
    pub data: String,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Entry {
    User {
        content: String,
        display: String,
        attachments: Vec<StoredAttachment>,
    },
    Assistant {
        content: String,
        thinking: Option<String>,
        stats: Option<Box<TurnStats>>,
        math: Option<MathCheck>,
        /// Tool arguments, results and recovery notices stay off disk.
        preview: String,
        local: bool,
    },
    /// Something that did not happen; shown, never sent or saved.
    Wrong {
        title: String,
        detail: String,
        retry: bool,
    },
    Stopped {
        detail: String,
        retry: bool,
    },
    /// Actions can finish even when there is no reply to put in history.
    Activity {
        stats: Box<TurnStats>,
        preview: String,
    },
    Note(String),
}

#[derive(Clone, Debug)]
pub struct Stream {
    pub request_id: String,
    pub text: String,
    pub thinking: String,
    pub run: Run,
    pub stop_timed_out: bool,
    pub cancel: CancellationToken,
    /// A terminal event may arrive before the backend has released the slot.
    pub outcome: Option<Result<(), String>>,
    pub user_index: usize,
    /// What to put back in the composer if the request is refused.
    pub draft: String,
    pub attachments: Vec<Attachment>,
}

impl Stream {
    pub fn label(&self) -> &'static str {
        if self.outcome.is_some() {
            "Finishing"
        } else if self.cancel.is_cancelled() {
            "Stopping"
        } else if self.run.compacting.is_some() {
            "Compacting context"
        } else if self.run.tool.is_some() {
            "Running tool"
        } else {
            self.run.phase
        }
    }

    pub fn can_stop(&self) -> bool {
        self.outcome.is_none() && (!self.cancel.is_cancelled() || self.stop_timed_out)
    }
}

#[derive(Clone, Debug)]
pub struct Snap {
    pub status: Status,
    pub providers: Vec<ProviderInfo>,
    pub models: Result<Vec<ModelInfo>, String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Job {
    Startup,
    Provider,
    Model,
    Effort,
    NewChat,
    LocalCommand,
    Compact,
    Open(String),
}

#[derive(Clone, Debug)]
pub struct Deleted {
    pub title: String,
    pub undo: Option<DeletedSession>,
    pub serial: u64,
}

#[derive(Clone, Debug)]
pub enum Msg {
    Events(Vec<WindowEvent>),
    Tick(String),
    JobDone {
        job: Job,
        snap: Snap,
        error: Option<String>,
        session: Option<Box<StoredSession>>,
    },
    Place(Place),
    /// Go to the Agents place with this agent chosen.
    OpenAgent(String),
    // Composer.
    Draft(String),
    Send,
    SendRefused(String, String),
    Stop(String),
    StopTimeout(String),
    Retry,
    DraftContinuation,
    ToggleContext,
    InspectContext,
    CompactContext,
    InspectInstructions,
    Instructions(InstructionPreview),
    Compacted(Option<(usize, usize)>),
    CompactionExpired(u64),
    LocalResult(Result<String, (String, String)>),
    Attach,
    Attached(Vec<Result<Attachment, String>>),
    Dropped(DragData),
    Unattach(usize),
    ComposerFocused,
    // Runtime.
    OpenMenu(MenuKind, Rect),
    CloseMenu,
    Refocused,
    PickProvider(String),
    PickModel(String),
    RefreshModels,
    LocalModels(Vec<ModelInfo>),
    RouteModels(String, Result<Vec<ModelInfo>, String>),
    PickEffort(String),
    PickRoute(String),
    Tools(bool),
    Local(LocalMsg),
    ToggleSidebar,
    // Chats.
    Sessions(
        u64,
        Result<Vec<SessionMeta>, String>,
        Option<SessionStoreHealth>,
    ),
    RestoreBackup,
    Restored(Result<usize, String>),
    ReloadSessions,
    Search(String),
    ClearSearch,
    NewChat,
    Open(String),
    Delete(String),
    DeleteDone(Result<DeletedSession, String>),
    Undo,
    Undone(Result<(), String>),
    UndoExpired(u64),
    Saved(Result<(), String>),
    RetrySave,
    CloseTimeout(u64),
    // Transcript.
    DraftReview(String, usize),
    EditReview(String),
    DiscardReview,
    Copy(String, u64),
    Copied(u64),
    ToggleReasoning(usize),
    ToggleDetails(usize),
    ToggleOriginal(usize),
    Link(String),
    // Agents.
    AgentsTick,
    AgentsOnce,
    Agents(Vec<AgentInfo>),
    SelectAgent(String),
    FeedTick(u64),
    Feed(String, Result<Feed, String>),
    ScreenTick(u64),
    Screen(String, Result<String, String>),
    AgentTab(AgentTab),
    AgentDraft(String),
    AgentSend,
    AgentSent(Result<String, String>),
    AgentKey(&'static str),
    AgentKeyDone(Result<String, String>),
    LaunchDir(String),
    Launch(&'static str),
    Launched(Result<String, String>),
    // The field's error flash ended.
    FieldCalm,
    Ignore,
}

pub struct ConsApp {
    /// `None` in the screenshot mode: nothing touches the user's files.
    pub backend: Option<Backend>,
    pub events: Option<Receiver<WindowEvent>>,
    pub field: SharedField,
    pub motion: bool,
    pub utc_offset_s: i64,

    pub place: Place,
    // Runtime.
    pub status: Status,
    pub providers: Vec<ProviderInfo>,
    pub models: Load<Vec<ModelInfo>>,
    pub tools: bool,
    pub local: LocalSession,
    pub sidebar: bool,
    /// Local preferences last confirmed by the backend for this process.
    pub study: bool,
    pub customized: bool,
    pub job: Option<Job>,
    pub menu: Option<(MenuKind, Rect, u64)>,
    pub menu_serial: u64,
    pub refocus: Option<MenuKind>,
    // The chat.
    pub current_id: String,
    pub grok_session: Option<String>,
    pub entries: Vec<Entry>,
    pub stream: Option<Stream>,
    pub context: LocalContext,
    pub show_context: bool,
    pub compaction_notice: Option<u64>,
    pub draft: String,
    /// Unsent, private editor. Never a chat message or a recipient's draft.
    pub review: Option<String>,
    pub attachments: Vec<Attachment>,
    pub focus_composer: bool,
    pub follow_serial: u64,
    pub open_reasoning: Vec<usize>,
    pub open_details: Vec<usize>,
    pub open_original: Vec<usize>,
    pub copied: Option<u64>,
    pub error_until: Option<Instant>,
    pub calm_pending: bool,
    // Chats.
    pub sessions: Load<Vec<SessionMeta>>,
    persistence: persistence::Persistence,
    pub health: Option<SessionStoreHealth>,
    pub search: String,
    pub deleted: Option<Deleted>,
    pub serial: u64,
    // Agents.
    pub agents: Load<Vec<AgentInfo>>,
    pub agents_busy: bool,
    pub agent: Option<String>,
    pub feed: Load<Vec<FeedEvent>>,
    pub open_feed_thoughts: Vec<usize>,
    pub feed_cursor: Option<u64>,
    pub feed_busy: bool,
    pub screen: Load<String>,
    pub agent_tab: AgentTab,
    pub agent_draft: String,
    pub agent_route: String,
    pub agent_notice: Option<(String, bool)>,
    pub launch_dir: String,
    pub poll_serial: u64,
}

pub use consilium_backend::INTERRUPTED;
pub(crate) const KEEP_FEED: usize = 300;

impl ConsApp {
    pub fn new(
        backend: Option<Backend>,
        events: Option<Receiver<WindowEvent>>,
        motion: bool,
        utc_offset_s: i64,
    ) -> ConsApp {
        ConsApp {
            backend,
            events,
            field: FieldHost::shared(motion),
            motion,
            utc_offset_s,
            place: Place::Chat,
            status: Status::default(),
            providers: Vec::new(),
            models: Load::Waiting,
            tools: false,
            local: LocalSession::default(),
            sidebar: true,
            study: false,
            customized: false,
            job: None,
            menu: None,
            menu_serial: 0,
            refocus: None,
            current_id: util::uuid(),
            grok_session: None,
            entries: Vec::new(),
            stream: None,
            context: LocalContext::default(),
            show_context: false,
            compaction_notice: None,
            draft: String::new(),
            review: None,
            attachments: Vec::new(),
            focus_composer: true,
            follow_serial: 0,
            open_reasoning: Vec::new(),
            open_details: Vec::new(),
            open_original: Vec::new(),
            copied: None,
            error_until: None,
            calm_pending: false,
            sessions: Load::Waiting,
            persistence: Default::default(),
            health: None,
            search: String::new(),
            deleted: None,
            serial: 0,
            agents: Load::Waiting,
            agents_busy: false,
            agent: None,
            feed: Load::Waiting,
            open_feed_thoughts: Vec::new(),
            feed_cursor: None,
            feed_busy: false,
            screen: Load::Waiting,
            agent_tab: AgentTab::Activity,
            agent_draft: String::new(),
            agent_route: String::new(),
            agent_notice: None,
            launch_dir: "~".into(),
            poll_serial: 0,
        }
    }

    // ---- reading the state ----

    pub fn busy(&self) -> bool {
        self.stream.is_some() || self.job.is_some() || self.review.is_some() || self.writing()
    }

    pub fn compacting(&self) -> bool {
        self.job == Some(Job::Compact)
            || self.stream.as_ref().is_some_and(|s| {
                s.run.compacting.is_some() && s.outcome.is_none() && !s.cancel.is_cancelled()
            })
    }

    pub fn activity_label(&self) -> Option<&'static str> {
        if let Some(stream) = &self.stream {
            return Some(stream.label());
        }
        match self.job {
            Some(Job::Compact) => Some("Compacting context"),
            Some(Job::LocalCommand) => Some("Local command"),
            Some(Job::Open(_)) => Some("Opening chat"),
            Some(Job::Model) => Some("Selecting model"),
            Some(Job::Provider) => Some("Changing route"),
            _ => None,
        }
    }

    /// Only a completed local exchange. User content can contain invisible
    /// attachment bodies, so use precisely the request displayed in Chat.
    pub fn review_pair(&self, reply: usize) -> Option<(&str, &str)> {
        if !self.is_local() || self.busy() || self.place != Place::Chat {
            return None;
        }
        let Entry::Assistant {
            content,
            local: true,
            ..
        } = self.entries.get(reply)?
        else {
            return None;
        };
        let Entry::User { display, .. } = self.entries.get(reply.checked_sub(1)?)? else {
            return None;
        };
        (!display.trim().is_empty() && !content.trim().is_empty() && !content.contains(INTERRUPTED))
            .then_some((display, content))
    }

    pub fn local_command(&self) -> Option<&'static str> {
        if !self.is_local() {
            return None;
        }
        match self.draft.trim() {
            "/compact" if self.attachments.is_empty() => Some("Compact"),
            "/context" if self.attachments.is_empty() => Some("Context"),
            input if input.split_whitespace().next() == Some("/instructions") => {
                Some("Instructions")
            }
            _ => None,
        }
    }

    /// Inspection and compaction add display notes, not new attempts.
    pub fn last_result(&self) -> Option<usize> {
        self.entries
            .iter()
            .rposition(|e| !matches!(e, Entry::Note(_)))
    }

    pub fn can_retry(&self) -> bool {
        !self.busy()
            && self.local_issue().is_none()
            && self.local_command().is_none()
            && (!self.draft.trim().is_empty() || !self.attachments.is_empty())
            && matches!(
                self.last_result().map(|i| &self.entries[i]),
                Some(Entry::Wrong { retry: true, .. } | Entry::Stopped { retry: true, .. })
            )
    }

    pub fn can_continue(&self) -> bool {
        self.is_local()
            && !self.busy()
            && self.draft.is_empty()
            && self.attachments.is_empty()
            && matches!(self.last_result().map(|i| &self.entries[i]), Some(Entry::Assistant { content, .. }) if content.contains(INTERRUPTED))
    }

    fn route_id(&self) -> &str {
        self.stream
            .as_ref()
            .and_then(|s| s.run.route.as_deref())
            .unwrap_or(&self.status.provider)
    }

    pub fn provider(&self) -> Option<&ProviderInfo> {
        self.providers.iter().find(|p| p.id == self.route_id())
    }

    pub fn is_local(&self) -> bool {
        self.route_id() == "local"
    }

    /// Routes offered in the picker: those that can chat now, the local
    /// agent first.
    pub fn offered(&self) -> Vec<&ProviderInfo> {
        let mut list: Vec<&ProviderInfo> = self
            .providers
            .iter()
            .filter(|p| p.available && p.supports_chat)
            .collect();
        list.sort_by_key(|p| (p.id != "local", !p.local));
        list
    }

    /// A route's name in the picker and on the stage.
    pub fn route_name(p: &ProviderInfo) -> String {
        if p.id == "local" {
            "Local agent".into()
        } else {
            p.name.clone()
        }
    }

    pub fn model(&self) -> Option<&ModelInfo> {
        if self.route_id() != self.status.provider {
            return None;
        }
        let Load::Ready(models) = &self.models else {
            return None;
        };
        // A CLI default may include its model ID in parentheses.
        let id = self.status.model.as_str();
        let id = id
            .strip_prefix("default (")
            .and_then(|rest| rest.strip_suffix(')'))
            .unwrap_or(id);
        models.iter().find(|m| m.id == id)
    }

    pub fn supports_tools(&self) -> bool {
        self.provider().is_some_and(|p| p.supports_agent)
            && (!self.is_local()
                || self.model().is_some_and(|m| {
                    !m.unsupported_file() && m.local.as_ref().is_none_or(|d| d.tools)
                }))
    }

    // A saved limit or Documents mode can disappear while its package
    // remains on disk. Use its exact file for display only, never for Send.
    fn saved_package(&self) -> Option<&ModelInfo> {
        let Load::Ready(models) = &self.models else {
            return None;
        };
        let id = self.status.model.strip_prefix("file:")?;
        let path = if let Some(preset) = id.strip_prefix("ctx:") {
            preset.split_once(':')?.1
        } else {
            id.strip_prefix("long:")?
        };
        models.iter().find(|m| {
            m.id.starts_with("file:")
                && !m.long_document()
                && m.local.as_ref().is_some_and(|d| d.location == path)
        })
    }

    // Explicitly retain the saved selection, settings, draft and attachments
    // until the user picks an available combination.
    pub fn local_issue(&self) -> Option<&str> {
        if !self.is_local() || !matches!(self.models, Load::Ready(_)) {
            return None;
        }
        let Some(m) = self.model() else {
            if let Some(file) = self.saved_package() {
                if file.unsupported_file() {
                    return Some(
                        file.description
                            .as_deref()
                            .unwrap_or("This file is unavailable for chat."),
                    );
                }
                return Some(if self.status.model.starts_with("file:ctx:") {
                    "Saved context unavailable. Choose the model again to see its current limits."
                } else {
                    "Documents mode is unavailable for this file. Select a model and mode to continue."
                });
            }
            return Some(if self.status.model.starts_with("file:ctx:") {
                "Saved file or context unavailable. Check the drive or select a listed model and limit."
            } else {
                "Saved model unavailable. Check its drive or server, or select a listed model."
            });
        };
        if m.unsupported_file()
            || m.id == "auto" && m.context_window.is_none() && m.description.is_some()
        {
            return Some(
                m.description
                    .as_deref()
                    .unwrap_or("Choose a supported local model."),
            );
        }
        if self.choosing_engine() {
            return Some("Choose an engine for this session.");
        }
        if self.tools && !self.supports_tools() {
            return Some("Chat only. Choose Chat access or select an agent model.");
        }
        if m.supports_effort
            && !m.efforts.is_empty()
            && !matches!(self.status.effort.as_str(), "" | "default")
            && !m.efforts.iter().any(|e| e.id == self.status.effort)
        {
            return Some("The saved effort is unavailable. Choose a listed effort before sending.");
        }
        None
    }

    pub fn model_label(&self) -> String {
        if self.route_id() != self.status.provider {
            return "Automatic route".into();
        }
        match self.model() {
            // The local catalog reports "model · running at host". Keep both
            // identifiers visible in the narrow conversation header.
            Some(m) if self.is_local() && m.id.starts_with("http") => {
                m.name.replacen(" · running at ", " · ", 1)
            }
            Some(m) => m.name.clone(),
            None if self.status.model.is_empty() || self.status.model == "default" => {
                "Default model".into()
            }
            None if self.is_local() => self
                .saved_package()
                .and_then(|m| m.local.as_ref())
                .map_or_else(|| "Unavailable".into(), |d| d.family.clone()),
            None => self.status.model.clone(),
        }
    }

    pub fn effort_label(&self) -> Option<String> {
        let m = self
            .model()
            .filter(|m| m.supports_effort && !m.efforts.is_empty())?;
        let cur = if self.status.effort.is_empty() {
            "default"
        } else {
            self.status.effort.as_str()
        };
        Some(
            m.efforts
                .iter()
                .find(|e| e.id == cur || (self.is_local() && cur == "default" && e.default))
                .map(|e| e.label.clone())
                // An id the model does not list ("default") is shown as a
                // word, capitalised like the listed labels.
                .unwrap_or_else(|| {
                    let mut c = cur.chars();
                    c.next()
                        .map(|f| f.to_uppercase().chain(c).collect())
                        .unwrap_or_default()
                }),
        )
    }

    pub fn selected_agent(&self) -> Option<&AgentInfo> {
        let id = self.agent.as_ref()?;
        match &self.agents {
            Load::Ready(list) => list.iter().find(|a| &a.id == id),
            _ => None,
        }
    }

    pub fn agent_routes(&self) -> Vec<(&'static str, &'static str)> {
        let Some(a) = self.selected_agent() else {
            return Vec::new();
        };
        let mut r = Vec::new();
        if a.codex_thread {
            r.push(("codex", "Codex"));
        }
        if a.inbox {
            r.push(("inbox", "Session inbox"));
        }
        if a.can_type {
            r.push(("terminal", "Terminal"));
        }
        r
    }

    pub fn running_agents(&self) -> usize {
        match &self.agents {
            Load::Ready(list) => list.iter().filter(|a| a.status != "done").count(),
            _ => 0,
        }
    }

    /// The history sent with a request: what was said, not what was shown.
    fn history(&self) -> Vec<Message> {
        self.entries
            .iter()
            .filter_map(|e| match e {
                Entry::User { content, .. } => Some(Message {
                    role: "user".into(),
                    content: content.clone(),
                }),
                Entry::Assistant { content, .. } => Some(Message {
                    role: "assistant".into(),
                    content: content.clone(),
                }),
                _ => None,
            })
            .collect()
    }

    fn stored(&self) -> Option<StoredSession> {
        let messages: Vec<StoredMessage> = self
            .entries
            .iter()
            .filter_map(|e| match e {
                Entry::User {
                    display,
                    attachments,
                    ..
                } => Some(StoredMessage {
                    role: "user".into(),
                    content: display.clone(),
                    thinking: None,
                    math: None,
                    stats: None,
                    attachments: attachments.clone(),
                }),
                Entry::Assistant {
                    content,
                    thinking,
                    stats,
                    math,
                    ..
                } => Some(StoredMessage {
                    role: "assistant".into(),
                    content: content.clone(),
                    thinking: thinking.clone(),
                    stats: stats.clone(),
                    math: math.clone(),
                    attachments: Vec::new(),
                }),
                _ => None,
            })
            .collect();
        if messages.is_empty() {
            return None;
        }
        let first = messages.iter().find(|m| m.role == "user");
        let mut title = first
            .map(|m| m.content.lines().next().unwrap_or("").trim().to_string())
            .unwrap_or_default();
        if title.is_empty() {
            title = first
                .and_then(|m| m.attachments.first())
                .map(|a| format!("Attachment: {}", a.name))
                .unwrap_or_else(|| "New chat".into());
        }
        if title.chars().count() > 42 {
            title = format!("{}…", title.chars().take(42).collect::<String>());
        }
        Some(StoredSession {
            id: self.current_id.clone(),
            title,
            updated_ms: 0,
            grok_session: self.grok_session.clone(),
            runtime: Some(StoredRuntime {
                provider: Some(self.status.provider.clone()),
                agent: self.tools,
                model: Some(self.status.model.clone()).filter(|m| !m.is_empty()),
                effort: Some(if self.status.effort.is_empty() {
                    "default".into()
                } else {
                    self.status.effort.clone()
                }),
                routing_profile: Some("manual".into()),
            }),
            messages,
        })
    }

    // ---- doing things ----

    fn bump(&mut self) -> u64 {
        self.serial += 1;
        self.serial
    }

    /// Runs `f` on the backend off the UI thread. Without a backend (the
    /// screenshot mode) nothing happens.
    fn call(&self, cx: &mut Ctx<Msg>, f: impl FnOnce(&Backend) -> Msg + Send + 'static) {
        if let Some(b) = self.backend.clone() {
            cx.spawn(move || f(&b));
        }
    }

    fn snap(b: &Backend) -> Snap {
        Snap {
            status: b.status(),
            providers: b.list_providers(),
            models: b.list_models(),
        }
    }

    /// A change of route or model: the controls rest until it is done.
    fn job(
        &mut self,
        cx: &mut Ctx<Msg>,
        job: Job,
        f: impl FnOnce(&Backend) -> Result<(), String> + Send + 'static,
    ) {
        if self.backend.is_none() {
            return;
        }
        self.job = Some(job.clone());
        self.menu = None;
        self.call(cx, move |b| {
            let error = f(b).err();
            let mut snap = Self::snap(b);
            if error.is_none()
                && matches!(job, Job::Model | Job::Effort)
                && snap.status.provider == "local"
            {
                let s = &mut snap.status;
                if let Err(e) = b.session_store().write_local_choice(&s.model, &s.effort) {
                    s.error = Some(format!(
                        "The local selection is active, but could not be saved for restart. {e}"
                    ));
                }
            }
            Msg::JobDone {
                job,
                snap,
                error,
                session: None,
            }
        });
    }

    fn clear_chat(&mut self) {
        self.reset_local(false);
        self.current_id = util::uuid();
        self.persistence.saved = false;
        self.review = None;
        self.grok_session = None;
        self.entries.clear();
        self.context = LocalContext::default();
        self.show_context = false;
        self.compaction_notice = None;
        self.attachments.clear();
        self.open_reasoning.clear();
        self.open_details.clear();
        self.open_original.clear();
        self.follow_serial += 1;
        self.focus_composer = true;
    }

    /// The buttons operate on committed context and leave even a partially
    /// typed draft and its attachments in the composer.
    fn local_action(&mut self, cx: &mut Ctx<Msg>, button: Option<&'static str>, draft: String) {
        if self.busy() || !self.is_local() {
            return;
        }
        let chat = self.current_id.clone();
        let agent = self.tools;
        let access = self.local.access.clone();
        let tuning = self.local.tuning;
        self.job = Some(if button.unwrap_or(draft.trim()) == "/compact" {
            Job::Compact
        } else {
            Job::LocalCommand
        });
        self.call(cx, move |b| {
            let b = b.with_local_session(access, tuning);
            let result = match button.unwrap_or(draft.trim()) {
                "/compact" => b.compact_context(&chat).map(Msg::Compacted),
                "/context" => b
                    .local_context(&chat, false)
                    .map(|line| Msg::LocalResult(Ok(line))),
                command => b
                    .local_instruction_preview(command, agent)
                    .map(Msg::Instructions),
            };
            result.unwrap_or_else(|detail| Msg::LocalResult(Err((detail, draft))))
        });
    }

    fn send(&mut self, cx: &mut Ctx<Msg>) {
        if self.busy()
            || self.choosing_engine()
            || self.local.warning.is_some()
            || (self.draft.trim().is_empty() && self.attachments.is_empty())
        {
            return;
        }
        if self.local_command().is_some() {
            if !self.attachments.is_empty() {
                self.entries.push(Entry::Wrong {
                    title: "Instructions cannot include attachments.".into(),
                    detail: "Remove the attachments to change your Local instructions. Nothing was sent.".into(),
                    retry: false,
                });
                self.follow_serial += 1;
                self.focus_composer = true;
                return;
            }
            let text = std::mem::take(&mut self.draft);
            self.local_action(cx, None, text);
            return;
        }
        // The picker already explains the block next to the draft. Enter
        // must not add repeated errors to the chat or disturb its scroll.
        if self.local_issue().is_some() {
            self.focus_composer = true;
            return;
        }
        let text = self.draft.trim_end().to_string();
        let mut content = text.clone();
        for a in self.attachments.iter().filter(|a| a.kind == "text") {
            content.push_str(&format!(
                "\n\n[Attached file: {}]\n```\n{}\n```",
                a.name, a.data
            ));
        }
        let images: Vec<ImageAttachment> = self
            .attachments
            .iter()
            .filter(|a| a.kind == "image")
            .map(|a| ImageAttachment {
                data: a.data.clone(),
                mime: a.mime.clone(),
            })
            .collect();
        let meta = self
            .attachments
            .iter()
            .map(|a| StoredAttachment {
                kind: a.kind.clone(),
                name: a.name.clone(),
                mime: Some(a.mime.clone()),
                size_bytes: a.size,
            })
            .collect();
        let user_index = self.entries.len();
        self.entries.push(Entry::User {
            content,
            display: text,
            attachments: meta,
        });
        let request_id = util::uuid();
        let cancel = CancellationToken::new();
        self.stream = Some(Stream {
            request_id: request_id.clone(),
            cancel: cancel.clone(),
            outcome: None,
            user_index,
            text: String::new(),
            thinking: String::new(),
            run: Run::default(),
            stop_timed_out: false,
            draft: std::mem::take(&mut self.draft),
            attachments: std::mem::take(&mut self.attachments),
        });
        self.follow_serial += 1;
        self.field.borrow_mut().surge();
        cx.after(Duration::from_secs(1), Msg::Tick(request_id.clone()));
        let history = self.history();
        let agent = self.tools;
        let chat = self.current_id.clone();
        let access = self.is_local().then(|| self.local.access.clone());
        let tuning = self.local.tuning;
        self.call(cx, move |b| {
            let local = access.map(|access| b.with_local_session(access, tuning));
            let b = local.as_ref().unwrap_or(b);
            match b.send_chat(
                request_id.clone(),
                history,
                images,
                agent,
                Some(chat),
                cancel,
            ) {
                Ok(()) => Msg::Ignore,
                Err(e) => Msg::SendRefused(request_id, e),
            }
        });
    }

    /// The request did not start, or failed before any text: the message goes
    /// back into the composer so nothing typed is lost.
    fn give_back(&mut self, mut s: Stream, failure: Option<&str>, mut detail: String) {
        // A save failure or attachment notice may have arrived after Send.
        if matches!(self.entries.get(s.user_index), Some(Entry::User { .. })) {
            self.entries.remove(s.user_index);
        }
        self.open_reasoning.retain(|&i| i != s.user_index + 1);
        self.open_details.retain(|&i| i != s.user_index + 1);
        let stats = &s.run.stats;
        if stats.completed > 0
            || stats.failed > 0
            || stats.skipped > 0
            || stats.last_compaction.is_some()
            || stats.unchanged
            || !s.run.preview.is_empty()
        {
            let (stats, preview) = s.run.finish(&self.context);
            self.entries.push(Entry::Activity { stats, preview });
        }
        let edited = !self.draft.is_empty() || !self.attachments.is_empty();
        if edited {
            if !s.draft.is_empty() && !self.draft.is_empty() {
                s.draft.push('\n');
            }
            s.draft.push_str(&self.draft);
            s.attachments.append(&mut self.attachments);
            detail.push_str(" Review the combined draft before sending.");
        }
        self.draft = s.draft;
        self.attachments = s.attachments;
        let retry = !edited;
        self.entries.push(match failure {
            Some(title) => Entry::Wrong {
                title: title.into(),
                detail,
                retry,
            },
            None => Entry::Stopped { detail, retry },
        });
        self.focus_composer = true;
    }

    fn flash_error(&mut self) {
        self.error_until = Some(Instant::now() + Duration::from_millis(2400));
    }

    fn compacted(&mut self, sizes: [usize; 2], cx: &mut Ctx<Msg>) {
        self.context.last_compaction = Some(sizes);
        let serial = self.bump();
        self.compaction_notice = Some(serial);
        // The reduction itself may take less than a frame. Keep its outcome
        // visible even to a reader scrolled well above the current reply.
        cx.after(Duration::from_secs(5), Msg::CompactionExpired(serial));
    }

    fn on_event(&mut self, ev: WindowEvent, cx: &mut Ctx<Msg>) {
        match ev {
            WindowEvent::Local(id, event) => {
                if let Some(s) = self
                    .stream
                    .as_mut()
                    .filter(|s| s.request_id == id && s.outcome.is_none())
                {
                    if let LocalActivity::Approval(card) = &event {
                        if s.cancel.is_cancelled() || !self.local.access.settings().mode.review() {
                            card.decide(Decision::Deny);
                            return;
                        }
                        self.local.approval = Some(card.clone());
                        self.menu = None;
                        self.show_context = false;
                        self.local.settings = false;
                        self.place = Place::Chat;
                    }
                    if let LocalActivity::RouteSelected { provider } = &event {
                        // Don't attribute a failed route's thought or window
                        // to the provider that ultimately supplies the answer.
                        s.thinking.clear();
                        if provider != &self.status.provider || s.run.route.is_some() {
                            self.context = LocalContext::default();
                            self.compaction_notice = None;
                        }
                    }
                    let reduced = matches!(event, LocalActivity::Compacted { .. });
                    s.run.observe(&mut self.context, event);
                    if reduced {
                        if let Some(sizes) = s.run.stats.last_compaction {
                            self.compacted(sizes, cx);
                        }
                    }
                }
            }
            WindowEvent::Reply(RequestEvent::Chat { request_id, event }) => {
                let Some(s) = self
                    .stream
                    .as_mut()
                    .filter(|s| s.request_id == request_id && s.outcome.is_none())
                else {
                    return;
                };
                match event {
                    StreamEvent::Token(t) => {
                        s.run.received(&t);
                        s.run.phase = "Answering";
                        s.text.push_str(&t);
                    }
                    StreamEvent::Thought(t) => {
                        s.run.phase = "Thinking";
                        s.thinking.push_str(&t);
                    }
                    StreamEvent::Finished => s.outcome = Some(Ok(())),
                    StreamEvent::Error(e) => s.outcome = Some(Err(e)),
                }
            }
            WindowEvent::Reply(RequestEvent::Status(end)) => {
                let Some(mut s) = self.stream.take_if(|s| s.request_id == end.request_id) else {
                    return;
                };
                self.local.approval = None;
                self.grok_session = end.status.session_id.clone();
                let changed_provider = self.status.provider != end.status.provider;
                self.status = end.status;
                if changed_provider {
                    let provider = self.status.provider.clone();
                    self.models = Load::Waiting;
                    self.call(cx, move |b| Msg::RouteModels(provider, b.list_models()));
                }
                // Only Local provides the request-level usage measurements.
                if !self.is_local() {
                    self.context = LocalContext::default();
                    self.compaction_notice = None;
                    s.run.stats = TurnStats {
                        first_text_ms: s.run.stats.first_text_ms,
                        ..Default::default()
                    };
                }
                let complete = self.is_local() && matches!(s.outcome, Some(Ok(())));
                if complete {
                    if let Some(progress) = end.local.separate_progress(&mut s.text) {
                        s.run.preview("\n[Progress before the final answer]\n");
                        s.run.preview(&progress);
                    }
                }
                let math = if complete { end.local.math } else { None };
                if math.as_ref().is_some_and(|check| check.original.is_some()) {
                    // Streamed reasoning belongs to the discarded draft.
                    s.thinking.clear();
                }
                let content = match s.outcome.take() {
                    Some(Ok(())) if !self.tools && !self.is_local() => {
                        util::strip_preamble(&s.text)
                    }
                    Some(Ok(())) => s.text,
                    outcome => {
                        if s.text.trim().is_empty() {
                            s.text.clear();
                        }
                        // Interrupted replies keep only the visible partial answer.
                        s.thinking.clear();
                        let stopped = end.stopped && outcome.is_none();
                        let mut why = if stopped {
                            if s.text.is_empty() {
                                "Draft restored.".to_string()
                            } else {
                                "You stopped this reply.".to_string()
                            }
                        } else {
                            self.flash_error();
                            outcome
                                .and_then(Result::err)
                                .unwrap_or_else(|| "The response ended unexpectedly.".into())
                        };
                        if self.is_local() && self.tools {
                            why.push_str(
                                " Tools may have made changes. Check them before continuing.",
                            );
                        }
                        if s.text.is_empty() {
                            self.give_back(
                                s,
                                (!stopped).then_some("No answer received. Draft restored."),
                                why,
                            );
                            return;
                        }
                        format!("{}{INTERRUPTED}{why}", s.text)
                    }
                };
                // Keep a live disclosure open when the reply replaces it.
                for open in [&mut self.open_reasoning, &mut self.open_details] {
                    if let Some(index) = open.iter_mut().find(|i| **i == s.user_index + 1) {
                        *index = self.entries.len();
                    }
                }
                let (stats, preview) = s.run.finish(&self.context);
                self.entries.push(Entry::Assistant {
                    local: self.is_local(),
                    stats: Some(stats),
                    math,
                    preview,
                    content,
                    thinking: Some(s.thinking).filter(|t| !t.is_empty()),
                });
                if complete {
                    if let Some(check) = end.local.check {
                        self.entries.push(if check.mismatch {
                            Entry::Wrong {
                                title: "Check the arithmetic in this answer".into(),
                                detail: check.text,
                                retry: false,
                            }
                        } else {
                            Entry::Note(check.text)
                        });
                    }
                }
                self.save(cx);
            }
        }
    }

    fn apply_snap(&mut self, snap: Snap) {
        self.grok_session = snap.status.session_id.clone().or(self.grok_session.take());
        self.status = snap.status;
        self.providers = snap.providers;
        self.models = match snap.models {
            Ok(m) => Load::Ready(m),
            Err(e) => Load::Wrong(e),
        };
    }

    fn open_session(&mut self, id: String, cx: &mut Ctx<Msg>) {
        if self.busy() || id == self.current_id {
            return;
        }
        self.job = Some(Job::Open(id.clone()));
        let unsaved = self.unsaved(&id).cloned();
        let previous = self.is_local().then(|| self.status.model.clone());
        self.call(cx, move |b| {
            let stored = match unsaved.map_or_else(|| b.load_session(&id), |s| Ok((*s).clone())) {
                Ok(s) => s,
                Err(e) => {
                    return Msg::JobDone {
                        job: Job::Open(id),
                        snap: Self::snap(b),
                        error: Some(e),
                        session: None,
                    };
                }
            };
            // Put the route back as it was when the chat was saved, then hand
            // the provider its own session so it remembers the conversation.
            let restore = || -> Result<(), String> {
                let Some(rt) = stored.runtime.clone() else {
                    return b.new_session().map(drop);
                };
                if let Some(p) = rt.provider.as_deref() {
                    if b.status().provider != p {
                        b.set_provider(p)?;
                    }
                }
                b.restore_model_for_session(
                    rt.model.clone().filter(|m| !m.is_empty() && m != "default"),
                )?;
                let effort = rt.effort.clone().unwrap_or_else(|| "default".into());
                b.set_effort(&effort)?;
                let provider = b.status().provider;
                b.resume_session(
                    stored.grok_session.clone(),
                    Some(rt.agent),
                    Some(effort).filter(|e| e != "default"),
                    Some(provider),
                )?;
                Ok(())
            };
            let error = restore().err().map(|e| {
                let _ = b.new_session();
                format!("Opened the saved transcript without its previous session. {e}")
            });
            let snap = Self::snap(b);
            if previous
                .is_some_and(|model| snap.status.provider != "local" || model != snap.status.model)
            {
                b.release_local_worker();
            }
            Msg::JobDone {
                job: Job::Open(id),
                snap,
                error,
                session: Some(Box::new(stored)),
            }
        });
    }

    fn sync_field(&mut self) {
        if self.error_until.is_some_and(|t| Instant::now() >= t) {
            self.error_until = None;
        }
        let (mood, empty) = match self.place {
            Place::Chat => {
                let mood = match &self.stream {
                    _ if self.error_until.is_some() => Mood::Error,
                    Some(s) if s.text.is_empty() => Mood::Thinking,
                    Some(_) => Mood::Streaming,
                    None => Mood::Idle,
                };
                (mood, self.entries.is_empty() && self.stream.is_none())
            }
            Place::Agents => match self.selected_agent() {
                Some(a) => (
                    if a.status == "busy" {
                        Mood::Streaming
                    } else {
                        Mood::Idle
                    },
                    false,
                ),
                // With none picked, the place opens on the iris and its
                // ledger of agents.
                None => (Mood::Idle, true),
            },
        };
        self.field.borrow_mut().want(Want {
            mood,
            empty,
            motion: self.motion,
        });
    }

    fn poll_agents(&mut self, cx: &mut Ctx<Msg>) {
        if !self.agents_busy && self.backend.is_some() {
            self.agents_busy = true;
            self.call(cx, |b| Msg::Agents(b.list_agents()));
        }
    }

    fn poll_feed(&mut self, cx: &mut Ctx<Msg>) {
        let Some(id) = self.agent.clone() else { return };
        if self.feed_busy || self.backend.is_none() {
            return;
        }
        self.feed_busy = true;
        let cursor = self.feed_cursor;
        self.call(cx, move |b| {
            let r = b.agent_feed(&id, cursor);
            Msg::Feed(id, r)
        });
    }

    fn poll_screen(&mut self, cx: &mut Ctx<Msg>) {
        let Some(id) = self.agent.clone() else { return };
        self.call(cx, move |b| {
            let r = b.agent_screen(&id);
            Msg::Screen(id, r)
        });
    }

    fn schedule_polls(&mut self, cx: &mut Ctx<Msg>) {
        self.poll_serial += 1;
        let s = self.poll_serial;
        if self.place == Place::Agents && self.agent.is_some() {
            cx.after(Duration::from_millis(1200), Msg::FeedTick(s));
            if self.agent_tab == AgentTab::Terminal {
                cx.after(Duration::from_millis(1000), Msg::ScreenTick(s));
            }
        }
    }

    fn add_files(&mut self, paths: Vec<std::path::PathBuf>, cx: &mut Ctx<Msg>) {
        if self.busy() || paths.is_empty() {
            return;
        }
        let have = self.attachments.len();
        let bytes: u64 = self.attachments.iter().map(|a| a.size).sum();
        let document = self.is_local()
            && self.model().is_some_and(|m| {
                m.long_document() || m.context_window.is_some_and(|v| v >= 131072)
            });
        cx.spawn(move || Msg::Attached(util::read_attachments(paths, have, bytes, document)));
    }
}

impl App for ConsApp {
    type Message = Msg;

    fn close_requested(&mut self, _window: WindowId, cx: &mut Ctx<Msg>) -> bool {
        self.request_close(cx)
    }

    fn init(&mut self, cx: &mut Ctx<Msg>) {
        cx.set_title(WindowId::MAIN, "Consilium");
        if let Some(rx) = self.events.take() {
            let proxy = cx.proxy();
            std::thread::Builder::new()
                .name("consilium-events".into())
                .spawn(move || util::forward_events(rx, proxy))
                .expect("the event thread starts");
        }
        if self.backend.is_some() {
            self.job(cx, Job::Startup, |b| {
                if b.status().provider == "local"
                    && std::env::var_os("CONSILIUM_LOCAL_MODEL").is_none()
                {
                    if let Some((id, effort)) = b.session_store().read_local_choice()? {
                        // The fresh catalog validates this exact ID. A missing
                        // drive or preset stays visible until the user chooses.
                        b.restore_model_for_session(Some(id))?;
                        b.set_effort(&effort)?;
                    }
                }
                Ok(())
            });
            self.reload_sessions(cx);
            self.poll_agents(cx);
            cx.after(Duration::from_secs(3), Msg::AgentsTick);
            cx.after(MODEL_REFRESH, Msg::RefreshModels);
        }
        self.sync_field();
    }

    fn theme(&self) -> Theme {
        crate::tokens::theme()
    }

    fn view(&self, _w: WindowId) -> Element<Msg> {
        crate::views::root(self)
    }

    fn on_key(&mut self, key: &KeyEvent, _w: WindowId) -> Option<Msg> {
        match key.key {
            Key::Escape if self.menu.is_some() => Some(Msg::CloseMenu),
            Key::Escape if self.local.warning.is_some() => Some(Msg::Local(LocalMsg::CancelHost)),
            Key::Escape if self.local.settings && self.stream.is_none() => {
                Some(Msg::Local(LocalMsg::Settings))
            }
            Key::Enter
                if self.choosing_engine()
                    && self.place == Place::Chat
                    && !self.busy()
                    && self.menu.is_none()
                    && !key.mods.alt
                    && !key.mods.ctrl
                    && !key.repeat =>
            {
                self.local_choices()
                    .get(usize::from(key.mods.shift))
                    .map(|(_, m)| Msg::PickModel(self.local_target(m)))
            }
            Key::Escape
                if self.place == Place::Chat && self.show_context && self.stream.is_none() =>
            {
                Some(Msg::ToggleContext)
            }
            Key::Escape if self.place == Place::Chat => self
                .stream
                .as_ref()
                .map(|s| Msg::Stop(s.request_id.clone())),
            Key::Char('n') if key.mods.ctrl && !key.mods.shift => Some(Msg::NewChat),
            Key::Char('1') if key.mods.alt => Some(Msg::Place(Place::Chat)),
            Key::Char('2') if key.mods.alt => Some(Msg::Place(Place::Agents)),
            _ => None,
        }
    }

    fn update(&mut self, msg: Msg, cx: &mut Ctx<Msg>) {
        match msg {
            Msg::Tick(id) => {
                if self.stream.as_ref().is_some_and(|s| s.request_id == id) {
                    cx.after(Duration::from_secs(1), Msg::Tick(id));
                }
            }
            Msg::Events(evs) => {
                for e in evs {
                    self.on_event(e, cx);
                }
            }
            Msg::JobDone {
                job,
                snap,
                error,
                session,
            } => {
                let was = self.job.take();
                // Even a partially failed switch must drop the old grants.
                if error.is_some()
                    && self.is_local()
                    && (self.status.model != snap.status.model
                        || self.status.provider != snap.status.provider)
                {
                    self.reset_local(false);
                }
                self.apply_snap(snap);
                match job {
                    Job::Model if error.is_none() && self.is_local() => {
                        let was_choosing = self.choosing_engine();
                        let keep_settings = self.local.settings;
                        self.reset_local(true);
                        self.local.settings = keep_settings;
                        if was_choosing {
                            self.focus_composer = true;
                            self.refocus = None;
                        }
                        // Browsing variants must not erase an open conversation,
                        // pending attachments or a draft.
                        self.context = LocalContext::default();
                        self.compaction_notice = None;
                    }
                    Job::Provider | Job::Model | Job::NewChat if error.is_none() => {
                        self.clear_chat()
                    }
                    Job::Open(id) => {
                        if let Some(s) = session {
                            self.clear_chat();
                            self.current_id = id;
                            self.persistence.saved = true;
                            self.grok_session = if error.is_none() {
                                s.grok_session.clone()
                            } else {
                                None
                            };
                            // Opening an old transcript can fall back to Local
                            // even when the saved answers came from elsewhere.
                            let local = error.is_none()
                                && s.runtime.as_ref().and_then(|r| r.provider.as_deref())
                                    == Some("local");
                            self.local.confirmed = local && self.status.model != "auto";
                            self.tools =
                                !self.is_local() && s.runtime.as_ref().is_some_and(|r| r.agent);
                            self.entries = s
                                .messages
                                .into_iter()
                                .map(|m| match m.role.as_str() {
                                    "user" => Entry::User {
                                        content: m.content.clone(),
                                        display: m.content,
                                        attachments: m.attachments,
                                    },
                                    _ => Entry::Assistant {
                                        local: local && m.role == "assistant",
                                        content: m.content,
                                        thinking: m.thinking,
                                        stats: m.stats,
                                        math: m.math,
                                        preview: String::new(),
                                    },
                                })
                                .collect();
                            if self.is_local() && self.entries.iter().any(|entry| {
                                matches!(entry, Entry::User { attachments, .. } if !attachments.is_empty())
                            }) {
                                self.entries.push(Entry::Note(
                                    "Saved chats keep attachment names only. Reattach files you still need.".into(),
                                ));
                            }
                        }
                    }
                    _ => {}
                }
                if let Some(e) = error {
                    // A chat that opened without its model is a note; any
                    // other change that failed did not happen.
                    let opened = matches!(was, Some(Job::Open(_))) && !self.entries.is_empty();
                    let title = match &was {
                        Some(Job::Startup) => "Could not restore the local selection.",
                        Some(Job::Open(_)) => "This chat could not be opened.",
                        Some(Job::NewChat) => "A new chat could not be started.",
                        _ => "That change did not happen.",
                    };
                    self.entries.push(if opened {
                        Entry::Note(e)
                    } else {
                        Entry::Wrong {
                            title: title.into(),
                            detail: e,
                            retry: false,
                        }
                    });
                }
                if let (Some(e), Some(Job::Startup | Job::Model | Job::Effort)) =
                    (self.status.error.clone(), &was)
                {
                    self.entries.push(Entry::Wrong {
                        title: if was == Some(Job::Startup) {
                            "The settings could not be read."
                        } else {
                            "Check the local settings."
                        }
                        .into(),
                        detail: e,
                        retry: false,
                    });
                }
            }
            Msg::Place(p) => {
                self.place = p;
                self.menu = None;
                if p == Place::Agents {
                    self.poll_agents(cx);
                    self.poll_feed(cx);
                    self.schedule_polls(cx);
                } else {
                    self.focus_composer = true;
                }
            }
            Msg::OpenAgent(id) => {
                self.update(Msg::SelectAgent(id), cx);
                self.update(Msg::Place(Place::Agents), cx);
            }
            Msg::Local(msg) => self.update_local(msg, cx),
            Msg::ToggleSidebar => self.sidebar = !self.sidebar,
            Msg::Draft(s) => self.draft = s,
            Msg::Send => self.send(cx),
            Msg::SendRefused(id, e) => {
                if let Some(s) = self.stream.take_if(|s| s.request_id == id) {
                    self.give_back(s, Some("Not sent."), e);
                    self.flash_error();
                }
            }
            Msg::Stop(id) => {
                if let Some(s) = self
                    .stream
                    .as_mut()
                    .filter(|s| s.request_id == id && s.can_stop())
                {
                    self.local.approval = None;
                    s.stop_timed_out = false;
                    s.cancel.cancel();
                    // Only the matching end event releases the composer.
                    cx.after(Duration::from_secs(30), Msg::StopTimeout(id));
                }
            }
            Msg::StopTimeout(id) => {
                if let Some(s) = self.stream.as_mut().filter(|s| s.request_id == id) {
                    s.stop_timed_out = true;
                }
            }
            Msg::Retry => {
                if self.can_retry() {
                    if let Some(i) = self.last_result() {
                        self.entries.remove(i);
                    }
                    self.send(cx);
                }
            }
            Msg::DraftContinuation => {
                if self.can_continue() {
                    self.draft = if self.tools {
                        "Check which actions already ran, then continue from the interrupted reply."
                            .into()
                    } else {
                        "Continue from the interrupted reply.".into()
                    };
                    self.focus_composer = true;
                }
            }
            Msg::ToggleContext => {
                self.local.settings = false;
                self.show_context = !self.show_context
            }
            Msg::CompactionExpired(serial) => {
                if self.compaction_notice == Some(serial) {
                    self.compaction_notice = None;
                }
            }
            Msg::InspectContext => self.local_action(cx, Some("/context"), String::new()),
            Msg::CompactContext => self.local_action(cx, Some("/compact"), String::new()),
            Msg::InspectInstructions => self.local_action(cx, Some("/instructions"), String::new()),
            Msg::Instructions(preview) => {
                if self.job == Some(Job::LocalCommand) {
                    self.study = preview.study;
                    self.customized = preview.customized;
                    self.update(Msg::LocalResult(Ok(preview.text)), cx);
                }
            }
            Msg::Compacted(result) => {
                if self.job == Some(Job::Compact) {
                    self.job = None;
                    self.context.active = true;
                    let note = if let Some((before, after)) = result {
                        self.context.invalidate_count();
                        self.compacted([before, after], cx);
                        format!(
                            "Compacted local context from {before} to {after} bytes. Your full conversation is unchanged."
                        )
                    } else {
                        "The local context is already compact. All user messages are preserved."
                            .into()
                    };
                    self.entries.push(Entry::Note(note));
                    self.follow_serial += 1;
                    self.focus_composer = true;
                }
            }
            Msg::LocalResult(result) => {
                if matches!(self.job, Some(Job::LocalCommand | Job::Compact)) {
                    self.job = None;
                    self.entries.push(match result {
                        Ok(note) => Entry::Note(note),
                        Err((detail, mut draft)) => {
                            if !draft.is_empty() {
                                if !self.draft.is_empty() {
                                    draft.push('\n');
                                    draft.push_str(&self.draft);
                                }
                                self.draft = draft;
                            }
                            Entry::Wrong {
                                title: "Local command failed.".into(),
                                detail,
                                retry: false,
                            }
                        }
                    });
                    self.follow_serial += 1;
                    self.focus_composer = true;
                }
            }
            Msg::Attach => {
                if !self.busy() {
                    cx.spawn(|| {
                        match wisp::desktop::FileDialog::new()
                            .title("Attach files")
                            .multiple(true)
                            .open()
                        {
                            Ok(paths) if !paths.is_empty() => Msg::Dropped(DragData::Files(paths)),
                            _ => Msg::Ignore,
                        }
                    });
                }
            }
            // The ordinary chat composer is hidden while reviewing.
            Msg::Dropped(_) if self.review.is_some() => {}
            Msg::Dropped(DragData::Files(paths)) => self.add_files(paths, cx),
            Msg::Dropped(DragData::Text(t)) => {
                if !self.draft.is_empty() && !self.draft.ends_with(char::is_whitespace) {
                    self.draft.push(' ');
                }
                self.draft.push_str(&t);
            }
            Msg::Attached(results) => {
                for r in results {
                    match r {
                        Ok(a) => self.attachments.push(a),
                        Err(e) => self.entries.push(Entry::Note(e)),
                    }
                }
                self.focus_composer = true;
            }
            Msg::Unattach(i) => {
                if i < self.attachments.len() {
                    self.attachments.remove(i);
                }
            }
            Msg::ComposerFocused => self.focus_composer = false,
            Msg::RefreshModels => {
                if self.is_local() && !self.busy() && self.place == Place::Chat {
                    self.call(cx, |b| Msg::LocalModels(b.list_local_models()));
                } else {
                    cx.after(MODEL_REFRESH, Msg::RefreshModels);
                }
            }
            Msg::RouteModels(provider, models) => {
                if self.status.provider == provider && matches!(self.models, Load::Waiting) {
                    self.models = match models {
                        Ok(models) => Load::Ready(models),
                        Err(error) => Load::Wrong(error),
                    };
                }
            }
            Msg::LocalModels(models) => {
                if self.is_local()
                    && !self.busy()
                    && !matches!(&self.models, Load::Ready(old) if *old == models)
                {
                    self.models = Load::Ready(models);
                }
                cx.after(MODEL_REFRESH, Msg::RefreshModels);
            }
            Msg::OpenMenu(kind, rect) => {
                self.local.query.clear();
                self.menu_serial += 1;
                self.menu = Some((kind, rect, self.menu_serial));
            }
            Msg::CloseMenu => {
                if let Some((k, _, _)) = self.menu.take() {
                    self.refocus = Some(k);
                }
            }
            Msg::Refocused => self.refocus = None,
            Msg::PickProvider(id) => {
                self.refocus = Some(MenuKind::Provider);
                self.menu = None;
                if id != self.status.provider && !self.busy() {
                    let leaving_local = self.is_local();
                    self.job(cx, Job::Provider, move |b| {
                        b.set_provider(&id)?;
                        if leaving_local {
                            b.release_local_worker();
                        }
                        b.new_session()?;
                        Ok(())
                    });
                }
            }
            Msg::PickModel(id) => {
                self.refocus = Some(self.menu.map_or(MenuKind::Model, |(kind, _, _)| kind));
                self.menu = None;
                if id == self.status.model
                    && !self.busy()
                    && self.choosing_engine()
                    && self
                        .model()
                        .is_some_and(|m| m.id != "auto" && !m.unsupported_file())
                {
                    self.reset_local(true);
                    self.refocus = None;
                    self.focus_composer = true;
                } else if id != self.status.model && !self.busy() {
                    // Keep the effort when the new model has it.
                    let effort = self.status.effort.clone();
                    let local = self.is_local();
                    let target = match &self.models {
                        Load::Ready(ms) => ms.iter().find(|m| {
                            m.id == id
                                || (local
                                    && m.id != "auto"
                                    && m.local
                                        .as_ref()
                                        .is_some_and(|d| d.contexts.iter().any(|c| c.id == id)))
                        }),
                        _ => None,
                    };
                    let compatible = target.is_some_and(|m| !m.unsupported_file());
                    let keeps = target.is_some_and(|m| m.efforts.iter().any(|e| e.id == effort));
                    self.job(cx, Job::Model, move |b| {
                        b.set_model(&id)?;
                        if local {
                            b.release_local_worker();
                        }
                        if local && !keeps && compatible {
                            b.set_effort("default")?;
                        }
                        // Local window changes use IDs nested in the same package.
                        // Keep explicit effort even when inspecting a blocked file.
                        if !local {
                            b.set_effort(if keeps { &effort } else { "default" })?;
                            b.new_session()?;
                        }
                        Ok(())
                    });
                }
            }
            Msg::PickEffort(e) => {
                self.refocus = Some(MenuKind::Effort);
                self.menu = None;
                if e != self.status.effort && !self.busy() {
                    self.job(cx, Job::Effort, move |b| b.set_effort(&e).map(drop));
                }
            }
            Msg::PickRoute(r) => {
                self.refocus = Some(MenuKind::Route);
                self.menu = None;
                self.agent_route = r;
            }
            Msg::Tools(on) => {
                if !self.is_local() && !self.busy() && (!on || self.supports_tools()) {
                    self.tools = on;
                }
            }
            Msg::Sessions(version, r, health) => self.accept_list(version, r, health),
            Msg::RestoreBackup => {
                if self.busy() || self.backend.is_none() {
                    return;
                }
                self.persistence.mutating = true;
                self.call(cx, |b| Msg::Restored(b.restore_sessions_backup()));
            }
            Msg::Restored(r) => {
                self.persistence.mutating = false;
                if let Err(e) = r {
                    self.sessions = Load::Wrong(e);
                } else {
                    self.sessions = Load::Waiting;
                    self.reload_sessions(cx);
                }
            }
            Msg::ReloadSessions => {
                self.sessions = Load::Waiting;
                self.reload_sessions(cx);
            }
            Msg::Search(s) => self.search = s,
            Msg::ClearSearch => self.search.clear(),
            Msg::NewChat => {
                self.place = Place::Chat;
                if !self.busy() && self.entries.is_empty() && self.is_local() {
                    self.reset_local(false);
                    self.menu = None;
                } else if !self.busy() && (!self.entries.is_empty() || self.backend.is_none()) {
                    self.job(cx, Job::NewChat, |b| b.new_session().map(drop));
                }
                self.focus_composer = true;
            }
            Msg::Open(id) => self.open_session(id, cx),
            Msg::Delete(id) => {
                if self.busy() || self.backend.is_none() || self.save_failed(&id) {
                    return;
                }
                self.persistence.mutating = true;
                self.call(cx, move |b| Msg::DeleteDone(b.delete_for_undo(&id)));
            }
            Msg::DeleteDone(r) => {
                self.persistence.mutating = false;
                match r {
                    Ok(s) => {
                        let serial = self.bump();
                        if s.transcript().id == self.current_id {
                            // Even a failed provider reset must not let a later
                            // send recreate the deleted transcript under its old ID.
                            self.clear_chat();
                            self.job(cx, Job::NewChat, |b| b.new_session().map(drop));
                        }
                        self.deleted = Some(Deleted {
                            title: s.transcript().title.clone(),
                            undo: Some(s),
                            serial,
                        });
                        cx.after(Duration::from_secs(10), Msg::UndoExpired(serial));
                        self.reload_sessions(cx);
                    }
                    Err(e) => self.sessions = Load::Wrong(e),
                }
            }
            Msg::Undo => {
                if self.writing() || self.stream.is_some() || self.backend.is_none() {
                    return;
                }
                if let Some(deleted) = self.deleted.take().and_then(|d| d.undo) {
                    self.persistence.mutating = true;
                    self.call(cx, move |b| Msg::Undone(b.undo_delete(deleted)));
                }
            }
            Msg::Undone(r) => {
                self.persistence.mutating = false;
                match r {
                    Ok(()) => self.reload_sessions(cx),
                    Err(e) => self.sessions = Load::Wrong(e),
                }
            }
            Msg::UndoExpired(s) => {
                if self.deleted.as_ref().is_some_and(|d| d.serial == s) {
                    self.deleted = None;
                }
            }
            Msg::Saved(r) => self.saved(r, cx),
            Msg::RetrySave => self.retry_save(cx),
            Msg::CloseTimeout(serial) => self.close_timeout(serial),
            Msg::DraftReview(chat, reply) => {
                if chat == self.current_id {
                    if let Some((goal, answer)) = self.review_pair(reply) {
                        self.review = Some(crate::markdown::review_brief(goal, answer));
                    }
                }
            }
            Msg::EditReview(text) => {
                if let Some(draft) = &mut self.review {
                    *draft = text;
                    self.copied = None;
                }
            }
            Msg::DiscardReview => {
                self.review = None;
                self.copied = None;
                self.focus_composer = true;
            }
            Msg::Copy(text, key) => {
                cx.set_clipboard(text);
                self.copied = Some(key);
                cx.after(Duration::from_millis(1600), Msg::Copied(key));
            }
            Msg::Copied(key) => {
                if self.copied == Some(key) {
                    self.copied = None;
                }
            }
            Msg::ToggleReasoning(i) | Msg::ToggleDetails(i) | Msg::ToggleOriginal(i) => {
                let open = match self.place {
                    Place::Chat if matches!(msg, Msg::ToggleOriginal(_)) => &mut self.open_original,
                    Place::Chat if matches!(msg, Msg::ToggleDetails(_)) => &mut self.open_details,
                    Place::Chat => &mut self.open_reasoning,
                    Place::Agents => &mut self.open_feed_thoughts,
                };
                if let Some(p) = open.iter().position(|&x| x == i) {
                    open.remove(p);
                } else {
                    open.push(i);
                }
            }
            Msg::Link(url) => {
                if url.starts_with("http://")
                    || url.starts_with("https://")
                    || url.starts_with("mailto:")
                {
                    cx.spawn(move || {
                        let _ = wisp::desktop::open_uri(&url);
                        Msg::Ignore
                    });
                }
            }
            Msg::AgentsOnce => self.poll_agents(cx),
            Msg::AgentsTick => {
                self.poll_agents(cx);
                let every = if self.place == Place::Agents { 3 } else { 15 };
                cx.after(Duration::from_secs(every), Msg::AgentsTick);
            }
            Msg::Agents(list) => {
                self.agents_busy = false;
                if let Some(id) = &self.agent {
                    if !list.iter().any(|a| &a.id == id) {
                        self.agent_notice = Some(("This agent has stopped.".into(), false));
                    }
                }
                self.agents = Load::Ready(list);
                let routes = self.agent_routes();
                if !routes.iter().any(|(id, _)| *id == self.agent_route) {
                    self.agent_route = routes.first().map(|r| r.0.to_string()).unwrap_or_default();
                }
            }
            Msg::SelectAgent(id) => {
                if self.agent.as_deref() != Some(id.as_str()) {
                    self.agent = Some(id);
                    self.field.borrow_mut().surge();
                    self.feed = Load::Waiting;
                    self.open_feed_thoughts.clear();
                    self.feed_cursor = None;
                    self.screen = Load::Waiting;
                    self.agent_notice = None;
                    self.agent_draft.clear();
                    self.follow_serial += 1;
                    let routes = self.agent_routes();
                    self.agent_route = routes.first().map(|r| r.0.to_string()).unwrap_or_default();
                    if self.agent_tab == AgentTab::Terminal
                        && self.selected_agent().is_some_and(|a| a.terminal.is_none())
                    {
                        self.agent_tab = AgentTab::Activity;
                    }
                    self.feed_busy = false;
                    self.poll_feed(cx);
                    if self.agent_tab == AgentTab::Terminal {
                        self.poll_screen(cx);
                    }
                    self.schedule_polls(cx);
                }
            }
            Msg::FeedTick(s) => {
                if s == self.poll_serial && self.place == Place::Agents {
                    self.poll_feed(cx);
                    cx.after(Duration::from_millis(1200), Msg::FeedTick(s));
                }
            }
            Msg::Feed(id, r) => {
                if self.agent.as_deref() != Some(id.as_str()) {
                    return;
                }
                self.feed_busy = false;
                match r {
                    Ok(f) => {
                        let mut events = match std::mem::replace(&mut self.feed, Load::Waiting) {
                            Load::Ready(v) if !f.reset => v,
                            _ => {
                                self.open_feed_thoughts.clear();
                                Vec::new()
                            }
                        };
                        events.extend(f.events);
                        if events.len() > KEEP_FEED {
                            let dropped = events.len() - KEEP_FEED;
                            events.drain(..dropped);
                            // A rolling transcript must never open a new
                            // thought just because it took an old one's row.
                            self.open_feed_thoughts.retain_mut(|index| {
                                if *index < dropped {
                                    return false;
                                }
                                *index -= dropped;
                                true
                            });
                        }
                        self.feed_cursor = Some(f.cursor);
                        self.feed = Load::Ready(events);
                    }
                    Err(e) => {
                        if !matches!(self.feed, Load::Ready(_)) {
                            self.feed = Load::Wrong(e);
                        }
                    }
                }
            }
            Msg::ScreenTick(s) => {
                if s == self.poll_serial
                    && self.place == Place::Agents
                    && self.agent_tab == AgentTab::Terminal
                {
                    self.poll_screen(cx);
                    cx.after(Duration::from_millis(1000), Msg::ScreenTick(s));
                }
            }
            Msg::Screen(id, r) => {
                if self.agent.as_deref() == Some(id.as_str()) {
                    self.screen = match r {
                        Ok(s) => Load::Ready(s),
                        Err(e) => Load::Wrong(e),
                    };
                }
            }
            Msg::AgentTab(t) => {
                self.agent_tab = t;
                self.follow_serial += 1;
                if t == AgentTab::Terminal {
                    self.poll_screen(cx);
                }
                self.schedule_polls(cx);
            }
            Msg::AgentDraft(s) => self.agent_draft = s,
            Msg::AgentSend => {
                let Some(id) = self.agent.clone() else { return };
                if self.agent_draft.trim().is_empty() || self.agent_route.is_empty() {
                    return;
                }
                let text = std::mem::take(&mut self.agent_draft);
                let route = self.agent_route.clone();
                self.agent_notice = Some(("Sending".into(), false));
                self.field.borrow_mut().surge();
                self.call(cx, move |b| {
                    Msg::AgentSent(b.agent_send(&id, &text, &route))
                });
            }
            Msg::AgentSent(r) => {
                self.agent_notice = Some(match r {
                    Ok(s) => (s, false),
                    Err(e) => (e, true),
                });
                self.poll_feed(cx);
            }
            Msg::AgentKey(k) => {
                let Some(id) = self.agent.clone() else { return };
                self.call(cx, move |b| Msg::AgentKeyDone(b.agent_key(&id, k)));
            }
            Msg::AgentKeyDone(r) => {
                match r {
                    Ok(s) if !s.is_empty() => self.agent_notice = Some((s, false)),
                    Ok(_) => {}
                    Err(e) => self.agent_notice = Some((e, true)),
                }
                self.poll_screen(cx);
            }
            Msg::LaunchDir(s) => self.launch_dir = s,
            Msg::Launch(kind) => {
                let dir = self.launch_dir.clone();
                self.call(cx, move |b| Msg::Launched(b.agent_launch(kind, &dir)));
            }
            Msg::Launched(r) => {
                self.agent_notice = Some(match r {
                    Ok(s) => (s, false),
                    Err(e) => (e, true),
                });
                cx.after(Duration::from_millis(2500), Msg::AgentsOnce);
            }
            Msg::FieldCalm => self.calm_pending = false,
            Msg::Ignore => {}
        }
        self.finish_close(cx);
        if let (Some(t), false) = (self.error_until, self.calm_pending) {
            self.calm_pending = true;
            cx.after(
                t.saturating_duration_since(Instant::now()) + Duration::from_millis(50),
                Msg::FieldCalm,
            );
        }
        self.sync_field();
    }
}
