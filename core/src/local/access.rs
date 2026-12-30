//! An access choice lives in one open chat. No settings file or transcript
//! can create a review decision or grant host access.
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub enum AccessMode {
    #[default]
    Chat,
    Inspect,
    Workspace,
    WorkspaceAuto,
    PcReview,
    FullPc,
}

impl AccessMode {
    pub const ALL: [Self; 6] = [
        Self::Chat,
        Self::Inspect,
        Self::Workspace,
        Self::WorkspaceAuto,
        Self::PcReview,
        Self::FullPc,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Self::Chat => "Chat",
            Self::Inspect => "Inspect",
            Self::Workspace => "Workspace",
            Self::WorkspaceAuto => "Workspace Auto",
            Self::PcReview => "PC Review",
            Self::FullPc => "Full PC",
        }
    }
    pub fn description(self) -> &'static str {
        match self {
            Self::Chat => "Messages and attachments only",
            Self::Inspect => "Read selected folders without running commands",
            Self::Workspace => "Review file changes and commands in the sandbox",
            Self::WorkspaceAuto => "Allow changes and commands in the sandbox",
            Self::PcReview => "Read across the PC. Review changes and commands.",
            Self::FullPc => "Allow commands, file changes and the network without asking",
        }
    }
    pub fn host(self) -> bool {
        matches!(self, Self::PcReview | Self::FullPc)
    }
    pub fn review(self) -> bool {
        matches!(self, Self::Workspace | Self::PcReview)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AccessSettings {
    pub mode: AccessMode,
    pub workspace: Option<PathBuf>,
    pub read: Vec<PathBuf>,
    pub write: Vec<PathBuf>,
    pub network: bool,
}

#[derive(Clone, Default)]
pub struct LocalAccess {
    settings: AccessSettings,
    grants: Arc<Mutex<HashSet<String>>>,
}

impl LocalAccess {
    pub fn new(settings: AccessSettings) -> Self {
        Self {
            settings,
            grants: Default::default(),
        }
    }
    pub fn settings(&self) -> &AccessSettings {
        &self.settings
    }
    pub fn reset_grants(&mut self) {
        self.grants = Default::default()
    }
    pub fn grant_count(&self) -> usize {
        self.grants.lock().map_or(0, |g| g.len())
    }
    pub(super) fn same_session(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.grants, &other.grants)
    }
    pub(super) async fn review(
        &self,
        key: String,
        title: String,
        detail: String,
        cancel: &CancellationToken,
        show: impl FnOnce(Approval),
    ) -> bool {
        if cancel.is_cancelled() {
            return false;
        }
        if self.grants.lock().is_ok_and(|g| g.contains(&key)) {
            return true;
        }
        let (tx, rx) = oneshot::channel();
        show(Approval {
            title,
            detail,
            decision: Arc::new(Mutex::new(Some(tx))),
        });
        tokio::select! {
            biased;
            _=cancel.cancelled()=>false,
            response=rx=>match response{
                Ok(Decision::Once)=>true,
                Ok(Decision::Session)=>{
                    if let Ok(mut grants)=self.grants.lock(){grants.insert(key);}
                    true
                },
                _=>false,
            },
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    Deny,
    Once,
    Session,
}

/// The receiver belongs to exactly one pending call. Stale buttons cannot
/// authorize a later request, even with the same path or command.
#[derive(Clone)]
pub struct Approval {
    pub title: String,
    pub detail: String,
    decision: Arc<Mutex<Option<oneshot::Sender<Decision>>>>,
}
impl std::fmt::Debug for Approval {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Approval")
    }
}
impl PartialEq for Approval {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.decision, &other.decision)
    }
}
impl Eq for Approval {}
impl Approval {
    pub fn decide(&self, decision: Decision) -> bool {
        self.decision
            .lock()
            .ok()
            .and_then(|mut tx| tx.take())
            .is_some_and(|tx| tx.send(decision).is_ok())
    }
}
