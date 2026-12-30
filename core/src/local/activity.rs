//! Optional, per-send activity. Keep model reasoning and local previews on
//! different channels without extending the shared provider event protocol.
use super::harness::Ui;
use std::sync::Arc;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LocalActivity {
    /// Identify a desktop automatic routing attempt before reasoning arrives.
    RouteSelected {
        provider: String,
    },
    Resolving,
    CheckingMath,
    RevisingMath,
    /// The in-memory history was committed, including any completed tools
    /// from a request that stopped before it returned answer text.
    ContextRetained,
    /// Acquiring a managed worker, which may already be running.
    Loading {
        model_id: String,
    },
    Starting,
    LoadPercent(u8),
    /// Startup reads charged to the managed worker's own systemd scope.
    LoadBytes(u64),
    Decoding {
        generated: u64,
        decode_tenths: u64,
    },
    /// The resolved picker ID and the window the harness will use. The
    /// reported ceiling may be higher, or absent on an ordinary endpoint.
    Ready {
        model_id: String,
        profile: &'static str,
        window: u64,
        reported: Option<u64>,
    },
    Accelerator {
        summary: String,
    },
    Preflight {
        window: u64,
    },
    /// Exact count from the worker, never the planning estimate.
    Measured {
        prompt: u64,
    },
    /// The worker is reading a known prompt but has no committed count yet.
    PrefillStarted {
        total: u64,
    },
    /// Committed prompt positions, including any reused prefix.
    Prefill {
        processed: u64,
        total: u64,
    },
    Compacting {
        before_bytes: usize,
    },
    /// Bytes of the projected messages. Row packing can also reduce the
    /// number of messages without reducing the byte count.
    Compacted {
        before_bytes: usize,
        after_bytes: usize,
    },
    Unchanged {
        before_bytes: usize,
    },
    Generating {
        window: u64,
        output_limit: u64,
    },
    /// One generation only. Reasoning tokens are included in output.
    Usage {
        request_ms: u64,
        /// Worker-reported decode throughput in tenths of a token/second.
        decode_tenths: Option<u64>,
        prompt: Option<u64>,
        cached: Option<u64>,
        output: Option<u64>,
        reasoning: Option<u64>,
    },
    /// Ephemeral, request-specific action. Never write this to history.
    Approval(super::Approval),
    ToolStarted {
        name: &'static str,
    },
    /// Skipped calls have no start event.
    ToolFinished {
        name: &'static str,
        success: bool,
        skipped: bool,
    },
    /// Private disclosure text. May contain tool arguments and results.
    /// Never treat this as a status, receipt, or model-supplied reasoning.
    Preview(String),
}

pub(super) type Monitor = Arc<dyn Fn(LocalActivity) + Send + Sync>;

pub(super) struct RequestUi {
    stream: Ui,
    monitor: Option<Monitor>,
    pub(super) access: Option<super::LocalAccess>,
    pub(super) tuning: super::LocalTuning,
}

impl Ui {
    pub(super) fn observe(self, monitor: Option<Monitor>) -> RequestUi {
        RequestUi {
            stream: self,
            monitor,
            access: None,
            tuning: Default::default(),
        }
    }
}

impl std::ops::Deref for RequestUi {
    type Target = Ui;

    fn deref(&self) -> &Ui {
        &self.stream
    }
}

impl RequestUi {
    pub(super) fn monitored(&self) -> bool {
        self.monitor.is_some()
    }

    pub(super) fn report(&self, event: LocalActivity) {
        if let Some(sink) = &self.monitor {
            sink(event);
        }
    }

    pub(super) async fn preview(&self, text: &str) -> bool {
        if !self.monitored() {
            return self.thought(text).await;
        }
        if self.tx.is_closed() || self.cancel.is_cancelled() {
            return false;
        }
        self.report(LocalActivity::Preview(text.to_owned()));
        !self.tx.is_closed() && !self.cancel.is_cancelled()
    }
}
