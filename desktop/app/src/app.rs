//! Consilium's state and what changes it. The views (in `views/`) only read
//! it. Every backend call runs off the UI thread (`Ctx::spawn`) and comes
//! back as a message; streamed replies arrive through the forwarder in
//! `main.rs`, a few tokens at a time.

use crate::backend::*;
use crate::util;
use crate::widgets::field_view::{FieldHost, SharedField, Want};
use consilium_field::Mood;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};
use wisp::event::{DragData, Key, KeyEvent};
use wisp::geom::Rect;
use wisp::prelude::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    Chat,
    Agents,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuKind {
    Provider,
    Model,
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
    },
    /// Something that did not happen; shown, never sent or saved.
    Wrong {
        title: String,
        detail: String,
        retry: bool,
    },
    Note(String),
}

#[derive(Clone, Debug)]
pub struct Stream {
    pub request_id: String,
    pub text: String,
    pub thinking: String,
    pub stopping: bool,
    /// What to put back in the composer if the request is refused.
    pub draft: String,
    pub attachments: Vec<Attachment>,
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
    Open(String),
}

#[derive(Clone, Debug)]
pub struct Deleted {
    pub session: StoredSession,
    pub serial: u64,
}

#[derive(Clone, Debug)]
pub enum Msg {
    Events(Vec<BackendEvent>),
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
    Stop,
    Stopped(Result<(), String>),
    Retry,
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
    PickEffort(String),
    PickRoute(String),
    Tools(bool),
    // Chats.
    Sessions(Result<Vec<SessionMeta>, String>),
    Health(SessionStoreHealth),
    RestoreBackup,
    Restored(Result<usize, String>),
    ReloadSessions,
    Search(String),
    ClearSearch,
    NewChat,
    Open(String),
    Delete(String),
    DeleteDone(Result<StoredSession, String>),
    Undo,
    UndoExpired(u64),
    Saved(Result<(), String>),
    // Transcript.
    Copy(String, u64),
    Copied(u64),
    ToggleReasoning(usize),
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
    pub events: Option<Receiver<BackendEvent>>,
    pub field: SharedField,
    pub motion: bool,
    pub utc_offset_s: i64,

    pub place: Place,
    // Runtime.
    pub status: Status,
    pub providers: Vec<ProviderInfo>,
    pub models: Load<Vec<ModelInfo>>,
    pub tools: bool,
    pub job: Option<Job>,
    pub menu: Option<(MenuKind, Rect, u64)>,
    pub menu_serial: u64,
    pub refocus: Option<MenuKind>,
    // The chat.
    pub current_id: String,
    pub grok_session: Option<String>,
    pub entries: Vec<Entry>,
    pub stream: Option<Stream>,
    pub save_after_status: bool,
    pub draft: String,
    pub attachments: Vec<Attachment>,
    pub focus_composer: bool,
    pub follow_serial: u64,
    pub open_reasoning: Vec<usize>,
    pub copied: Option<u64>,
    pub error_until: Option<Instant>,
    pub calm_pending: bool,
    // Chats.
    pub sessions: Load<Vec<SessionMeta>>,
    pub health: Option<SessionStoreHealth>,
    pub search: String,
    pub deleted: Option<Deleted>,
    pub serial: u64,
    // Agents.
    pub agents: Load<Vec<AgentInfo>>,
    pub agents_busy: bool,
    pub agent: Option<String>,
    pub feed: Load<Vec<FeedEvent>>,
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

pub const INTERRUPTED: &str = "\n\n> Response interrupted before completion: ";
const KEEP_FEED: usize = 300;

impl ConsApp {
    pub fn new(
        backend: Option<Backend>,
        events: Option<Receiver<BackendEvent>>,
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
            job: None,
            menu: None,
            menu_serial: 0,
            refocus: None,
            current_id: util::uuid(),
            grok_session: None,
            entries: Vec::new(),
            stream: None,
            save_after_status: false,
            draft: String::new(),
            attachments: Vec::new(),
            focus_composer: true,
            follow_serial: 0,
            open_reasoning: Vec::new(),
            copied: None,
            error_until: None,
            calm_pending: false,
            sessions: Load::Waiting,
            health: None,
            search: String::new(),
            deleted: None,
            serial: 0,
            agents: Load::Waiting,
            agents_busy: false,
            agent: None,
            feed: Load::Waiting,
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
        self.stream.is_some() || self.job.is_some()
    }

    pub fn provider(&self) -> Option<&ProviderInfo> {
        self.providers.iter().find(|p| p.id == self.status.provider)
    }

    pub fn is_local(&self) -> bool {
        self.provider().is_some_and(|p| p.local)
    }

    /// Routes offered in the picker: those that can chat now, the local
    /// agent first.
    pub fn offered(&self) -> Vec<&ProviderInfo> {
        let mut list: Vec<&ProviderInfo> = self
            .providers
            .iter()
            .filter(|p| p.available && p.supports_chat)
            .collect();
        list.sort_by_key(|p| !p.local);
        list
    }

    /// A route's name in the picker and on the stage.
    pub fn route_name(p: &ProviderInfo) -> String {
        if p.local {
            "Local agent".into()
        } else {
            p.name.clone()
        }
    }

    pub fn model(&self) -> Option<&ModelInfo> {
        let Load::Ready(models) = &self.models else {
            return None;
        };
        // A CLI's own default arrives as "default (grok-4.7)": it is that model.
        let id = self.status.model.as_str();
        let id = id
            .strip_prefix("default (")
            .and_then(|rest| rest.strip_suffix(')'))
            .unwrap_or(id);
        models.iter().find(|m| m.id == id)
    }

    pub fn model_label(&self) -> String {
        match self.model() {
            Some(m) => m.name.clone(),
            None if self.status.model.is_empty() || self.status.model == "default" => {
                "Default model".into()
            }
            None => self.status.model.trim_start_matches("file:").to_string(),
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
                .find(|e| e.id == cur)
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
                    attachments: attachments.clone(),
                }),
                Entry::Assistant { content, thinking } => Some(StoredMessage {
                    role: "assistant".into(),
                    content: content.clone(),
                    thinking: thinking.clone(),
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
            Msg::JobDone {
                job,
                snap: Self::snap(b),
                error,
                session: None,
            }
        });
    }

    fn clear_chat(&mut self) {
        self.current_id = util::uuid();
        self.grok_session = None;
        self.entries.clear();
        self.attachments.clear();
        self.open_reasoning.clear();
        self.follow_serial += 1;
        self.focus_composer = true;
    }

    fn reload_sessions(&self, cx: &mut Ctx<Msg>) {
        self.call(cx, |b| Msg::Sessions(b.list_sessions()));
    }

    fn save(&self, cx: &mut Ctx<Msg>) {
        if let Some(s) = self.stored() {
            self.call(cx, move |b| Msg::Saved(b.save_session(s)));
        }
    }

    fn send(&mut self, cx: &mut Ctx<Msg>) {
        if self.busy() || (self.draft.trim().is_empty() && self.attachments.is_empty()) {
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
        self.entries.push(Entry::User {
            content,
            display: text,
            attachments: meta,
        });
        let request_id = util::uuid();
        self.stream = Some(Stream {
            request_id: request_id.clone(),
            text: String::new(),
            thinking: String::new(),
            stopping: false,
            draft: std::mem::take(&mut self.draft),
            attachments: std::mem::take(&mut self.attachments),
        });
        self.follow_serial += 1;
        self.field.borrow_mut().surge();
        let history = self.history();
        let agent = self.tools;
        self.call(cx, move |b| {
            match b.send_message(request_id.clone(), history, images, agent) {
                Ok(()) => Msg::Ignore,
                Err(e) => Msg::SendRefused(request_id, e),
            }
        });
    }

    /// The request did not start, or failed before any text: the message goes
    /// back into the composer so nothing typed is lost.
    fn give_back(&mut self, error: String) {
        if let Some(s) = self.stream.take() {
            if matches!(self.entries.last(), Some(Entry::User { .. })) {
                self.entries.pop();
            }
            self.draft = s.draft;
            self.attachments = s.attachments;
        }
        self.entries.push(Entry::Wrong {
            title: "Not sent.".into(),
            detail: error,
            retry: true,
        });
        self.flash_error();
        self.focus_composer = true;
    }

    fn flash_error(&mut self) {
        self.error_until = Some(Instant::now() + Duration::from_millis(2400));
    }

    fn on_event(&mut self, ev: BackendEvent, cx: &mut Ctx<Msg>) {
        match ev {
            BackendEvent::Status(s) => {
                self.grok_session = s.session_id.clone();
                self.status = s;
                if std::mem::take(&mut self.save_after_status) {
                    self.save(cx);
                }
            }
            BackendEvent::Chat { request_id, event } => {
                let Some(st) = self.stream.as_mut().filter(|s| s.request_id == request_id) else {
                    return;
                };
                match event {
                    StreamEvent::Token(t) => st.text.push_str(&t),
                    StreamEvent::Thought(t) => st.thinking.push_str(&t),
                    StreamEvent::Finished => {
                        let s = self.stream.take().expect("matched above");
                        let content = if self.tools {
                            s.text
                        } else {
                            util::strip_preamble(&s.text)
                        };
                        self.entries.push(Entry::Assistant {
                            content,
                            thinking: Some(s.thinking).filter(|t| !t.is_empty()),
                        });
                        self.save_after_status = true;
                    }
                    StreamEvent::Error(e) => {
                        if st.text.is_empty() {
                            self.give_back(e);
                        } else {
                            let s = self.stream.take().expect("matched above");
                            self.entries.push(Entry::Assistant {
                                content: format!("{}{INTERRUPTED}{e}", s.text),
                                thinking: Some(s.thinking).filter(|t| !t.is_empty()),
                            });
                            self.flash_error();
                            self.save_after_status = true;
                        }
                    }
                }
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
        self.call(cx, move |b| {
            let stored = match b.load_session(&id) {
                Ok(s) => s,
                Err(e) => return Msg::JobDone { job: Job::Open(id), snap: Self::snap(b), error: Some(e), session: None },
            };
            // Put the route back as it was when the chat was saved, then hand
            // the provider its own session so it remembers the conversation.
            let restore = || -> Result<(), String> {
                let Some(rt) = stored.runtime.clone() else { return b.new_session().map(drop) };
                if let Some(p) = rt.provider.as_deref() {
                    if b.status().provider != p {
                        b.set_provider(p)?;
                    }
                }
                b.restore_model_for_session(rt.model.clone().filter(|m| !m.is_empty() && m != "default"))?;
                let effort = rt.effort.clone().unwrap_or_else(|| "default".into());
                b.set_effort(&effort)?;
                let provider = b.status().provider;
                b.resume_session(stored.grok_session.clone(), Some(rt.agent), Some(effort).filter(|e| e != "default"), Some(provider))?;
                Ok(())
            };
            let error = restore().err().map(|e| {
                let _ = b.new_session();
                format!("This chat's model could not be put back ({e}). The transcript is here; the model starts without its memory of it.")
            });
            Msg::JobDone { job: Job::Open(id), snap: Self::snap(b), error, session: Some(Box::new(stored)) }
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
        cx.spawn(move || Msg::Attached(util::read_attachments(paths, have, bytes)));
    }
}

impl App for ConsApp {
    type Message = Msg;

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
            self.job = Some(Job::Startup);
            self.call(cx, |b| Msg::JobDone {
                job: Job::Startup,
                snap: Self::snap(b),
                error: None,
                session: None,
            });
            self.reload_sessions(cx);
            self.poll_agents(cx);
            cx.after(Duration::from_secs(3), Msg::AgentsTick);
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
            Key::Escape if self.stream.is_some() && self.place == Place::Chat => Some(Msg::Stop),
            Key::Char('n') if key.mods.ctrl && !key.mods.shift => Some(Msg::NewChat),
            Key::Char('1') if key.mods.alt => Some(Msg::Place(Place::Chat)),
            Key::Char('2') if key.mods.alt => Some(Msg::Place(Place::Agents)),
            _ => None,
        }
    }

    fn update(&mut self, msg: Msg, cx: &mut Ctx<Msg>) {
        match msg {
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
                self.apply_snap(snap);
                match job {
                    Job::Provider | Job::Model | Job::NewChat if error.is_none() => {
                        self.clear_chat()
                    }
                    Job::Open(id) => {
                        if let Some(s) = session {
                            self.clear_chat();
                            self.current_id = id;
                            self.grok_session = if error.is_none() {
                                s.grok_session.clone()
                            } else {
                                None
                            };
                            self.tools = s.runtime.as_ref().is_some_and(|r| r.agent);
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
                                        content: m.content,
                                        thinking: m.thinking,
                                    },
                                })
                                .collect();
                        }
                    }
                    _ => {}
                }
                if let Some(e) = error {
                    // A chat that opened without its model is a note; any
                    // other change that failed did not happen.
                    let opened = matches!(was, Some(Job::Open(_))) && !self.entries.is_empty();
                    let title = match &was {
                        Some(Job::Startup) => "Consilium could not start its providers.",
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
                if let (Some(e), Some(Job::Startup)) = (self.status.error.clone(), was) {
                    self.entries.push(Entry::Wrong {
                        title: "The settings could not be read.".into(),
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
            Msg::Draft(s) => self.draft = s,
            Msg::Send => self.send(cx),
            Msg::SendRefused(id, e) => {
                if self.stream.as_ref().is_some_and(|s| s.request_id == id) {
                    self.give_back(e);
                }
            }
            Msg::Stop => {
                if let Some(s) = self.stream.as_mut() {
                    if !s.stopping {
                        s.stopping = true;
                        self.call(cx, |b| Msg::Stopped(b.cancel()));
                    }
                }
            }
            Msg::Stopped(r) => {
                if let Err(e) = r {
                    self.entries
                        .push(Entry::Note(format!("Could not stop the reply. {e}")));
                }
            }
            Msg::Retry => {
                // The refused message is back in the composer; send it again.
                if matches!(self.entries.last(), Some(Entry::Wrong { .. })) {
                    self.entries.pop();
                }
                self.send(cx);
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
            Msg::OpenMenu(kind, rect) => {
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
                    self.job(cx, Job::Provider, move |b| {
                        b.set_provider(&id)?;
                        b.new_session()?;
                        Ok(())
                    });
                }
            }
            Msg::PickModel(id) => {
                self.refocus = Some(MenuKind::Model);
                self.menu = None;
                if id != self.status.model && !self.busy() {
                    // Keep the effort when the new model has it.
                    let effort = self.status.effort.clone();
                    let keeps = match &self.models {
                        Load::Ready(ms) => ms
                            .iter()
                            .find(|m| m.id == id)
                            .is_some_and(|m| m.efforts.iter().any(|e| e.id == effort)),
                        _ => false,
                    };
                    self.job(cx, Job::Model, move |b| {
                        b.set_model(&id)?;
                        b.set_effort(if keeps { &effort } else { "default" })?;
                        b.new_session()?;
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
            Msg::Tools(on) => self.tools = on,
            Msg::Sessions(r) => {
                self.sessions = match r {
                    Ok(v) => Load::Ready(v),
                    Err(e) => {
                        self.call(cx, |b| Msg::Health(b.session_store_health()));
                        Load::Wrong(e)
                    }
                };
            }
            Msg::Health(h) => self.health = Some(h),
            Msg::RestoreBackup => self.call(cx, |b| Msg::Restored(b.restore_sessions_backup())),
            Msg::Restored(r) => {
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
                if !self.busy() && (!self.entries.is_empty() || self.backend.is_none()) {
                    self.job(cx, Job::NewChat, |b| b.new_session().map(drop));
                }
                self.focus_composer = true;
            }
            Msg::Open(id) => self.open_session(id, cx),
            Msg::Delete(id) => {
                if self.busy() {
                    return;
                }
                self.call(cx, move |b| {
                    let r = b
                        .load_session(&id)
                        .and_then(|s| b.delete_session(&id).map(|()| s));
                    Msg::DeleteDone(r)
                });
            }
            Msg::DeleteDone(r) => match r {
                Ok(s) => {
                    let serial = self.bump();
                    if s.id == self.current_id {
                        self.job(cx, Job::NewChat, |b| b.new_session().map(drop));
                    }
                    self.deleted = Some(Deleted { session: s, serial });
                    cx.after(Duration::from_secs(10), Msg::UndoExpired(serial));
                    self.reload_sessions(cx);
                }
                Err(e) => self.sessions = Load::Wrong(e),
            },
            Msg::Undo => {
                if let Some(d) = self.deleted.take() {
                    self.call(cx, move |b| match b.save_session(d.session) {
                        Ok(()) => Msg::Sessions(b.list_sessions()),
                        Err(e) => Msg::Sessions(Err(e)),
                    });
                }
            }
            Msg::UndoExpired(s) => {
                if self.deleted.as_ref().is_some_and(|d| d.serial == s) {
                    self.deleted = None;
                }
            }
            Msg::Saved(r) => match r {
                Ok(()) => self.reload_sessions(cx),
                Err(e) => self.entries.push(Entry::Wrong {
                    title: "This chat was not saved.".into(),
                    detail: e,
                    retry: false,
                }),
            },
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
            Msg::ToggleReasoning(i) => {
                if let Some(p) = self.open_reasoning.iter().position(|&x| x == i) {
                    self.open_reasoning.remove(p);
                } else {
                    self.open_reasoning.push(i);
                }
            }
            Msg::Link(url) => {
                // A mail link opens a message to its address; what follows
                // it (a subject, a body, a file to attach) is dropped.
                let url = match url.strip_prefix("mailto:") {
                    Some(rest) => format!("mailto:{}", rest.split(['?', '#']).next().unwrap_or("")),
                    None => url,
                };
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
                            _ => Vec::new(),
                        };
                        events.extend(f.events);
                        if events.len() > KEEP_FEED {
                            events.drain(..events.len() - KEEP_FEED);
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
