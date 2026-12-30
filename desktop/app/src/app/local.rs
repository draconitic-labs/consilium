//! Local choices are bound to an open chat. A stored transcript can select
//! an exact file, but it cannot restore access, decisions or a host warning.
use super::*;
use std::path::PathBuf;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Engine {
    /// A server that was already running.
    Server,
    Basalt,
    Frost,
    Llama,
    /// The command in `CONSILIUM_LOCAL_ENGINE`.
    Custom,
}

impl Engine {
    pub const ALL: [Self; 5] = [
        Self::Server,
        Self::Basalt,
        Self::Frost,
        Self::Llama,
        Self::Custom,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Self::Server => "Running server",
            Self::Basalt => "Basalt",
            Self::Frost => "Frost",
            Self::Llama => "llama.cpp",
            Self::Custom => "Your engine",
        }
    }
    pub fn of(m: &ModelInfo) -> Self {
        let Some(d) = m.local.as_ref() else {
            return Self::Server;
        };
        match d.runtime.as_str() {
            "Basalt" => Self::Basalt,
            "Draconitic" => Self::Frost,
            "llama-server" => Self::Llama,
            "" if d.location.ends_with(".basalt") => Self::Basalt,
            "" => Self::Llama,
            _ => Self::Custom,
        }
    }
    /// Consilium starts and stops it, so nobody else can be behind it.
    pub fn managed(self) -> bool {
        matches!(self, Self::Basalt | Self::Frost | Self::Llama)
    }
}

#[derive(Default)]
pub struct LocalSession {
    pub confirmed: bool,
    pub settings: bool,
    pub query: String,
    pub access: LocalAccess,
    pub tuning: LocalTuning,
    pub warning: Option<AccessMode>,
    pub approval: Option<Approval>,
}

#[derive(Clone, Copy, Debug)]
pub enum FolderKind {
    Workspace,
    Read,
    Write,
}

#[derive(Clone, Debug)]
pub enum LocalMsg {
    Settings,
    Tune(LocalTuning),
    Filter(String),
    Access(AccessMode),
    CancelHost,
    ConfirmHost(AccessMode),
    Network,
    Folder(FolderKind),
    Selected(String, String, AccessMode, FolderKind, PathBuf),
    ClearFolders,
    Revoke,
    Decide(Approval, Decision),
}

impl ConsApp {
    pub fn choosing_engine(&self) -> bool {
        self.is_local() && !self.local.confirmed
    }
    pub fn engine(&self) -> Engine {
        self.model().map(Engine::of).unwrap_or_else(|| {
            if self.status.model.ends_with(".basalt") {
                Engine::Basalt
            } else if self.status.model.starts_with("file:") {
                Engine::Llama
            } else {
                Engine::Server
            }
        })
    }

    /// Select an actual package, never the cross-engine automatic alias.
    /// Carry the same release and window across engines when available.
    pub fn initial_model(&self, engine: Engine) -> Option<&ModelInfo> {
        let Load::Ready(models) = &self.models else {
            return None;
        };
        let old = self.model();
        let origin = old.and_then(|m| m.local.as_ref());
        models
            .iter()
            .filter(|m| m.id != "auto" && Engine::of(m) == engine && !m.unsupported_file())
            .min_by_key(|m| {
                let d = m.local.as_ref();
                let same = d.zip(origin).is_some_and(|(d, o)| {
                    d.family == o.family && d.edition == o.edition && d.release == o.release
                });
                let family = d.zip(origin).is_some_and(|(d, o)| d.family == o.family);
                (
                    m.id != self.status.model,
                    !same,
                    !family,
                    old.is_some_and(ModelInfo::long_document) != m.long_document(),
                    d.is_none_or(|d| !d.tools),
                )
            })
    }

    /// The choices for a new local chat, best first: every running server on
    /// its own, then each engine Consilium can start.
    pub fn local_choices(&self) -> Vec<(Engine, &ModelInfo)> {
        let Load::Ready(models) = &self.models else {
            return vec![];
        };
        let mut servers = std::collections::HashSet::new();
        models
            .iter()
            .filter(|m| m.id != "auto" && Engine::of(m) == Engine::Server)
            .filter(|m| servers.insert(crate::views::catalog::server(m).1))
            .map(|m| (Engine::Server, m))
            .chain(
                Engine::ALL[1..]
                    .iter()
                    .filter_map(|e| Some((*e, self.initial_model(*e)?))),
            )
            .collect()
    }

    pub fn custom_window(&self) -> Option<u32> {
        let current = self.model().filter(|m| m.id.starts_with("file:ctx:"))?;
        let d = current.local.as_ref()?;
        d.contexts
            .iter()
            .any(|c| c.tokens == d.requested)
            .then_some(d.requested)
    }

    /// Preserve an explicit window on both package and engine changes.
    /// Always use an ID from the target package's own catalog.
    pub fn local_target(&self, row: &ModelInfo) -> String {
        if let (Some(tokens), Some(d)) = (self.custom_window(), &row.local)
            && let Some(c) = d.contexts.iter().find(|c| c.tokens == tokens)
        {
            return c.id.clone();
        }
        row.id.clone()
    }

    pub(super) fn reset_local(&mut self, confirmed: bool) {
        self.local = LocalSession {
            confirmed,
            ..Default::default()
        };
        self.tools = false;
    }

    fn set_access(&mut self, settings: AccessSettings) {
        self.tools = settings.mode != AccessMode::Chat;
        self.local.access = LocalAccess::new(settings);
        self.local.warning = None;
        self.focus_composer = true;
    }

    pub(super) fn update_local(&mut self, msg: LocalMsg, cx: &mut Ctx<Msg>) {
        use LocalMsg::*;
        match msg {
            Decide(card, choice) => {
                if self.local.approval.as_ref() == Some(&card) {
                    self.local.approval = None;
                    card.decide(choice);
                }
                return;
            }
            Settings => {
                self.local.settings = !self.local.settings;
                self.show_context = false;
                self.local.warning = None;
                return;
            }
            Filter(query) => {
                self.local.query = query;
                return;
            }
            _ => {}
        }
        if self.busy() || !self.is_local() || self.choosing_engine() {
            return;
        }
        self.menu = None;
        let mut s = self.local.access.settings().clone();
        match msg {
            Tune(tuning) => {
                if self.local.tuning.placement != tuning.placement {
                    self.context = LocalContext::default();
                    self.local.access.reset_grants();
                }
                self.local.tuning = tuning;
                return;
            }
            Access(mode) => {
                if mode != AccessMode::Chat && !self.supports_tools() {
                    return;
                }
                if mode.host() {
                    if self.engine().managed() {
                        self.local.warning = Some(mode);
                    }
                    return;
                }
                s.mode = mode;
                if !matches!(mode, AccessMode::Workspace | AccessMode::WorkspaceAuto) {
                    s.write.clear();
                    s.network = false;
                }
                if mode != AccessMode::Chat && s.workspace.is_none() {
                    self.local.settings = true;
                }
            }
            CancelHost => {
                self.local.warning = None;
                return;
            }
            ConfirmHost(mode)
                if mode.host()
                    && self.local.warning == Some(mode)
                    && self.supports_tools()
                    && self.engine().managed() =>
            {
                s.mode = mode;
                self.local.settings = false;
            }
            Network if matches!(s.mode, AccessMode::Workspace | AccessMode::WorkspaceAuto) => {
                s.network = !s.network
            }
            Folder(kind) => {
                let chat = self.current_id.clone();
                let model = self.status.model.clone();
                let mode = s.mode;
                cx.spawn(move || {
                    wisp::desktop::FileDialog::new()
                        .title(match kind {
                            FolderKind::Read => "Add a read-only folder",
                            FolderKind::Write => "Add a writable project",
                            FolderKind::Workspace => "Choose the working folder",
                        })
                        .directory(true)
                        .open()
                        .ok()
                        .and_then(|v| v.into_iter().next())
                        .and_then(|p| p.canonicalize().ok())
                        .map_or(Msg::Ignore, |p| {
                            Msg::Local(Selected(chat, model, mode, kind, p))
                        })
                });
                return;
            }
            Selected(chat, model, mode, kind, path)
                if chat == self.current_id && model == self.status.model && mode == s.mode =>
            {
                match kind {
                    FolderKind::Workspace => s.workspace = Some(path),
                    FolderKind::Read if !mode.host() && !s.read.contains(&path) => {
                        s.read.push(path)
                    }
                    FolderKind::Write
                        if matches!(mode, AccessMode::Workspace | AccessMode::WorkspaceAuto)
                            && !s.write.contains(&path) =>
                    {
                        s.write.push(path)
                    }
                    _ => return,
                }
            }
            ClearFolders => {
                s.workspace = None;
                s.read.clear();
                s.write.clear();
            }
            Revoke => {
                self.local.access.reset_grants();
                return;
            }
            _ => return,
        }
        self.set_access(s)
    }
}
