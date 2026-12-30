//! What the desktop has actually observed. The active window belongs to
//! one in-memory chat. A saved turn can only describe its own past usage.

use crate::backend::{LocalActivity, TurnStats};
use std::time::Instant;

#[derive(Default, Debug)]
pub struct Context {
    pub model_id: String,
    pub profile: &'static str,
    pub window: Option<u64>,
    pub reported: Option<u64>,
    pub accelerator: Option<String>,
    pub prompt: Option<u64>,
    pub output_limit: Option<u64>,
    pub last_compaction: Option<[usize; 2]>,
    pub active: bool,
}

impl Context {
    fn set_prompt(&mut self, prompt: u64) {
        self.prompt = Some(prompt);
        if let (Some(limit), Some(window)) = (self.output_limit, self.window) {
            self.output_limit = Some(limit.min(window.saturating_sub(prompt)));
        }
    }

    pub fn invalidate_count(&mut self) {
        self.prompt = None;
        self.output_limit = None;
    }
}

#[derive(Debug, Clone)]
pub struct Run {
    started: Instant,
    pub phase: &'static str,
    pub route: Option<String>,
    pub tool: Option<&'static str>,
    pub compacting: Option<usize>,
    pub prefill: Option<(u64, u64)>,
    pub load_percent: Option<u8>,
    pub load_bytes: Option<u64>,
    pub decoding: Option<(u64, u64)>,
    prefill_start: Option<(u64, Instant)>,
    pub stats: TurnStats,
    pub preview: String,
}

impl Default for Run {
    fn default() -> Self {
        Self {
            started: Instant::now(),
            phase: "Waiting",
            route: None,
            tool: None,
            compacting: None,
            prefill: None,
            load_percent: None,
            load_bytes: None,
            decoding: None,
            prefill_start: None,
            stats: TurnStats::default(),
            preview: String::new(),
        }
    }
}

impl Run {
    /// Begin with the first actual progress event, excluding any reused
    /// prefix, token counting and model loading from the rate.
    pub fn prefill_rate(&self) -> Option<f64> {
        let (first, since) = self.prefill_start?;
        let fresh = self.prefill?.0.checked_sub(first)?;
        let elapsed = since.elapsed().as_secs_f64();
        (fresh > 0 && elapsed >= 5.0).then(|| fresh as f64 / elapsed)
    }

    pub fn elapsed_ms(&self) -> u64 {
        self.started.elapsed().as_millis() as u64
    }

    pub fn received(&mut self, text: &str) {
        if self.stats.first_text_ms.is_none() && !text.trim().is_empty() {
            self.stats.first_text_ms = Some(self.elapsed_ms());
        }
    }

    /// Previews are ephemeral display data, including progress prose before
    /// the final answer. Cap them independently of the provider token stream.
    pub fn preview(&mut self, text: &str) {
        const MAX: usize = 64 * 1024;
        let room = MAX.saturating_sub(self.preview.len());
        if room > 0 && text.len() >= room {
            let mut end = room;
            while !text.is_char_boundary(end) {
                end -= 1;
            }
            self.preview.push_str(&text[..end]);
            self.preview.push_str("\n[Preview limit reached]");
        } else if room > 0 {
            self.preview.push_str(text);
        }
    }

    pub fn observe(&mut self, context: &mut Context, event: LocalActivity) {
        use LocalActivity::*;
        let stats = &mut self.stats;
        // Admission retries can preflight twice. A busy worker can retry
        // without preflighting. Never pair a new input with an old output.
        if matches!(event, Preflight { .. } | Generating { .. }) {
            self.decoding = None;
            stats.cached = None;
            stats.output = None;
            stats.reasoning = None;
            stats.request_ms = None;
            stats.decode_tenths = None;
        }
        if !matches!(
            event,
            Measured { .. } | Prefill { .. } | Accelerator { .. } | Preview(_) | ContextRetained
        ) {
            self.prefill = None;
            self.prefill_start = None;
        }
        match event {
            RouteSelected { provider } => {
                self.route = Some(provider);
                self.phase = "Waiting";
                *stats = TurnStats {
                    first_text_ms: stats.first_text_ms,
                    ..Default::default()
                };
                self.compacting = None;
                self.tool = None;
            }
            CheckingMath => self.phase = "Checking math",
            RevisingMath => self.phase = "Revising math",
            ContextRetained => context.active = true,
            Resolving => {
                self.phase = "Selecting model";
                // Automatic can select another worker even in the same chat.
                *context = Context {
                    active: context.active,
                    last_compaction: context.last_compaction,
                    ..Default::default()
                };
            }
            Loading { model_id } => {
                self.load_percent = None;
                self.load_bytes = None;
                self.phase = "Loading model";
                context.model_id = model_id;
            }
            Starting => self.phase = "Starting engine",
            LoadBytes(n) => self.load_bytes = Some(n),
            LoadPercent(n) => {
                self.load_percent = Some(n);
                self.phase = "Loading model";
            }
            Decoding {
                generated,
                decode_tenths,
            } => {
                self.decoding = Some((generated, decode_tenths));
                if self.phase == "Reading prompt" {
                    self.phase = "Generating"
                }
            }
            Ready {
                model_id,
                profile,
                window,
                reported,
            } => {
                context.model_id = model_id;
                self.load_percent = None;
                self.load_bytes = None;
                context.profile = profile;
                context.reported = reported;
                context.window = Some(window);
                self.phase = "Preparing";
            }
            Accelerator { summary } => context.accelerator = Some(summary),
            Preflight { window } => {
                self.phase = "Checking context";
                context.window = Some(window);
                context.invalidate_count();
            }
            Measured { prompt } => context.set_prompt(prompt),
            PrefillStarted { total } => {
                self.phase = "Reading prompt";
                context.set_prompt(total);
            }
            Prefill { processed, total } => {
                self.phase = "Reading prompt";
                self.prefill_start
                    .get_or_insert_with(|| (processed, Instant::now()));
                self.prefill = Some((processed, total));
                context.prompt = Some(total);
            }
            Compacting { before_bytes } => {
                self.compacting = Some(before_bytes);
                self.phase = "Compacting context";
            }
            Compacted {
                before_bytes,
                after_bytes,
            } => {
                self.compacting = None;
                self.phase = "Checking context";
                stats.compactions += 1;
                stats.last_compaction = Some([before_bytes, after_bytes]);
                stats.unchanged = false;
                context.invalidate_count();
            }
            Unchanged { .. } => {
                self.compacting = None;
                self.phase = "Checking context";
                stats.unchanged = true;
            }
            Generating {
                window,
                output_limit,
            } => {
                self.phase = "Generating";
                context.window = Some(window);
                context.output_limit =
                    Some(output_limit.min(window.saturating_sub(context.prompt.unwrap_or(0))));
                stats.steps += 1;
            }
            Usage {
                request_ms,
                decode_tenths,
                prompt,
                cached,
                output,
                reasoning,
            } => {
                if let Some(n) = prompt {
                    context.set_prompt(n);
                }
                stats.request_ms = Some(request_ms);
                stats.decode_tenths = decode_tenths;
                stats.cached = cached;
                stats.output = output;
                stats.reasoning = reasoning;
            }
            Approval(_) => self.phase = "Waiting for approval",
            ToolStarted { name } => {
                self.tool = Some(name);
                self.phase = "Running tool";
            }
            ToolFinished {
                success, skipped, ..
            } => {
                self.phase = "Reviewing result";
                self.tool = None;
                if skipped {
                    stats.skipped += 1;
                } else if success {
                    stats.completed += 1;
                } else {
                    stats.failed += 1;
                }
            }
            Preview(text) => self.preview(&text),
        }
    }

    pub fn finish(mut self, context: &Context) -> (Box<TurnStats>, String) {
        self.stats.elapsed_ms = self.elapsed_ms();
        self.stats.prompt = context.prompt;
        self.stats.window = context.window;
        (Box::new(self.stats), self.preview)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn managed_startup_counts_belong_to_one_load() {
        let mut run = Run::default();
        let mut context = Context::default();
        run.observe(&mut context, LocalActivity::Starting);
        run.observe(&mut context, LocalActivity::LoadBytes(12 << 30));
        assert_eq!(run.load_bytes, Some(12 << 30));
        assert!(run.load_percent.is_none());
        run.observe(
            &mut context,
            LocalActivity::Loading {
                model_id: "another".into(),
            },
        );
        run.observe(&mut context, LocalActivity::LoadPercent(75));
        assert_eq!(run.load_percent, Some(75));
        assert!(run.load_bytes.is_none());
    }

    #[test]
    fn prompt_rate_counts_fresh_tokens_and_resets_on_retry() {
        let mut run = Run::default();
        let mut context = Context::default();
        let progress = |processed| LocalActivity::Prefill {
            processed,
            total: 1_000_000,
        };
        run.observe(
            &mut context,
            LocalActivity::PrefillStarted { total: 1_000_000 },
        );
        assert_eq!(context.prompt, Some(1_000_000));
        assert_eq!(run.phase, "Reading prompt");
        assert!(run.prefill.is_none() && run.prefill_rate().is_none());
        run.observe(&mut context, progress(800_000));
        assert!(run.prefill_rate().is_none());
        run.prefill_start.as_mut().unwrap().1 -= std::time::Duration::from_secs(60);
        run.observe(
            &mut context,
            LocalActivity::Accelerator {
                summary: "worker totals".into(),
            },
        );
        assert_eq!(context.accelerator.as_deref(), Some("worker totals"));
        run.observe(&mut context, progress(802_400));
        assert!((39.0..=40.0).contains(&run.prefill_rate().unwrap()));
        run.observe(&mut context, LocalActivity::Preflight { window: 1_048_576 });
        assert!(run.prefill_rate().is_none());
        run.observe(&mut context, progress(512));
        assert!(run.prefill_rate().is_none());
    }
}
