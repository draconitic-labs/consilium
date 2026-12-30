//! Local context is a rendering of the settled transcript. Never summarize a
//! summary or change the conversation the user can inspect. All cuts are made
//! between whole exchanges, after dispatch has produced one result per call.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BinaryHeap, HashSet};

use serde_json::{json, Value};

mod source;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum CallStatus {
    Completed,
    Failed,
    Invalid,
    Skipped,
}

impl CallStatus {
    fn label(self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Invalid => "invalid, did not run",
            Self::Skipped => "skipped, did not run",
        }
    }
}

#[derive(Clone)]
struct Checkpoint {
    through: usize,
    prefix: Vec<Value>,
    stage: Stage,
    target: usize,
}

#[derive(Clone)]
pub(super) struct History {
    raw: Vec<Value>,
    statuses: BTreeMap<usize, CallStatus>,
    feedback: HashSet<usize>,
    calculator: bool,
    checkpoint: Option<Checkpoint>,
    /// Accepted input only. The assistant and all subsequent observations
    /// are appended after this mark. Rewriting the prefix invalidates it.
    measured: Option<(usize, u64)>,
    pub response: Option<String>,
}

pub(super) fn bytes(messages: &[Value]) -> usize {
    messages
        .iter()
        .map(|m| m.to_string().len() + 1)
        .sum::<usize>()
        + 2
}

impl History {
    pub fn new(raw: Vec<Value>) -> Self {
        Self {
            raw,
            statuses: BTreeMap::new(),
            feedback: HashSet::new(),
            calculator: false,
            checkpoint: None,
            measured: None,
            response: None,
        }
    }

    pub fn messages(&self) -> Vec<Value> {
        match &self.checkpoint {
            None => self.raw.clone(),
            Some(c) => c
                .prefix
                .iter()
                .chain(&self.raw[c.through..])
                .cloned()
                .collect(),
        }
    }

    pub fn push(&mut self, message: Value) {
        self.raw.push(message);
    }

    /// Only the replacement belongs in future requests. Invalidate the
    /// original reply's cached continuation and discard its reasoning.
    pub fn replace_final(&mut self, revised: &str) {
        let last = self.raw.last_mut().expect("completed assistant reply");
        debug_assert_eq!(last["role"], "assistant");
        *last = json!({"role":"assistant", "content":revised.trim(), "reasoning_content":""});
        self.accepted(None, None);
    }

    pub fn update_system(&mut self, text: String) {
        if content(&self.raw[0]) == text {
            return;
        }
        debug_assert_eq!(self.raw[0]["role"], "system");
        self.raw[0]["content"] = Value::String(text);
        if let Some(cut) = &mut self.checkpoint {
            cut.prefix[0] = self.raw[0].clone();
        }
        self.accepted(None, None);
    }

    pub fn feedback(&mut self, text: &str) {
        self.feedback.insert(self.raw.len());
        self.push(json!({"role":"user","content":format!("[Consilium feedback] {text}")}));
    }

    /// A later question can need an identifier that was irrelevant at the
    /// last cut. Re-excerpt from original observations on a new match only.
    /// Do not rerun a command, inject a new user instruction, or grow the
    /// projection by more than one small observation.
    pub fn follow_up(&mut self, text: String) -> bool {
        self.push(json!({"role":"user","content":text}));
        let Some(old) = &self.checkpoint else {
            return false;
        };
        let mut focus = Focus::new(self);
        let query = text.to_ascii_lowercase();
        focus.terms.retain(|t| {
            query.contains(t)
                && !matches!(
                    t.as_str(),
                    "what"
                        | "when"
                        | "which"
                        | "from"
                        | "this"
                        | "that"
                        | "with"
                        | "were"
                        | "have"
                        | "earlier"
                        | "please"
                )
        });
        if focus.terms.is_empty() {
            return false;
        }
        let through = old.through;
        let suffix = &self.raw[through..];
        let Some(limit) = 1024usize.checked_sub(suffix.len()) else {
            return false;
        };
        // Prefer an original, completed observation to a paraphrase. A term
        // repeated by the assistant cannot hide an omitted tool result.
        for role in ["tool", "assistant"] {
            let eligible = |m: &Value| m["role"] == role && !m["tool_calls"].is_array();
            let mut terms = focus.terms.clone();
            for m in old.prefix.iter().chain(suffix).filter(|m| eligible(m)) {
                let lower = content(m).to_ascii_lowercase();
                terms.retain(|t| !lower.contains(t.as_str()));
                if terms.is_empty() {
                    break;
                }
            }
            if terms.is_empty() {
                continue;
            }
            let hit = self.raw[..through]
                .iter()
                .enumerate()
                .filter(|(i, m)| {
                    eligible(m)
                        && (role != "tool" || self.statuses.get(i) == Some(&CallStatus::Completed))
                })
                .filter_map(|(i, m)| {
                    let lower = content(m).to_ascii_lowercase();
                    let score = terms.iter().filter(|t| lower.contains(t.as_str())).count();
                    (score > 0).then_some((score, i))
                })
                .max();
            if let Some((_, pin)) = hit {
                let lower = content(&self.raw[pin]).to_ascii_lowercase();
                terms.retain(|t| lower.contains(t.as_str()));
                focus.terms = terms;
                focus.pin = Some(pin);
                break;
            }
        }
        let Some(pin) = focus.pin else { return false };
        let stage = old.stage;
        let target = old.target;
        let mut prefix = self.render(&focus, stage, target, through);
        if prefix.len() > limit {
            pack_turns(&mut prefix, limit);
        }
        if prefix.len() > limit || bytes(&prefix) > bytes(&old.prefix) + 1536 {
            return false;
        }
        let found = prefix.iter().any(|m| {
            m["role"] == self.raw[pin]["role"]
                && m["tool_call_id"] == self.raw[pin]["tool_call_id"]
                && focus
                    .terms
                    .iter()
                    .any(|t| content(m).to_ascii_lowercase().contains(t))
        });
        if !found {
            return false;
        }
        self.checkpoint = Some(Checkpoint {
            through,
            prefix,
            stage,
            target,
        });
        self.accepted(None, None);
        true
    }

    pub fn exchange(&mut self, messages: Vec<Value>, statuses: Vec<CallStatus>) {
        debug_assert_eq!(messages.len(), statuses.len() + 1);
        let start = self.raw.len() + 1;
        self.statuses.extend((start..).zip(statuses));
        self.raw.extend(messages);
    }

    pub fn settled(&self) -> usize {
        self.statuses.len()
    }

    /// Only original tool replies, including any final failed batch. The
    /// rendered history can omit these or hold only an excerpt.
    pub fn results_since(&self, first: usize) -> Vec<Value> {
        self.statuses
            .iter()
            .skip(first)
            .map(|(&i, status)| {
                let m = &self.raw[i];
                debug_assert_eq!(m["role"], "tool");
                json!({"tool_call_id":m["tool_call_id"],"name":m["name"],
                "content":content(m),"status":status.label()})
            })
            .collect()
    }

    pub fn select_calculator(&mut self) -> bool {
        let wanted =
            self.raw
                .iter()
                .enumerate()
                .rev()
                .find(|(i, m)| m["role"] == "user" && !self.feedback.contains(i))
                .is_some_and(|(_, m)| super::tools::arithmetic_cue(content(m)))
                || self.raw.first().is_some_and(|m| {
                    m["role"] == "system" && super::tools::arithmetic_cue(content(m))
                });
        if self.calculator != wanted {
            self.calculator = wanted;
            self.accepted(None, None);
        }
        wanted
    }

    /// On interruption only closed batches can be reused. A trailing
    /// correction, preamble or unfinished answer does not settle the task.
    pub fn keep_through_last_result(&mut self) {
        let Some((&last, _)) = self.statuses.last_key_value() else {
            return;
        };
        self.raw.truncate(last + 1);
        self.feedback.retain(|i| *i <= last);
        if self
            .checkpoint
            .as_ref()
            .is_some_and(|c| c.through > self.raw.len())
        {
            self.checkpoint = None;
        }
        self.accepted(None, None);
    }

    pub fn accepted(&mut self, count: Option<u64>, response: Option<String>) {
        self.measured = count.map(|n| (self.raw.len(), n));
        self.response = response;
    }

    pub fn estimate(&self, messages: &[Value], overhead: usize) -> u64 {
        let (known, extra) = match self.measured {
            Some((at, tokens)) => (tokens, &self.raw[at..]),
            None => (overhead.div_ceil(3) as u64, messages),
        };
        if extra.is_empty() {
            known
        } else {
            known.saturating_add(bytes(extra).div_ceil(3) as u64)
        }
    }

    /// Report what the client retains, without echoing observations,
    /// calling a model, or implying an exact count of an unsent request.
    pub fn report(&self) -> String {
        let current = self.messages();
        let calls = self.statuses.len();
        let completed = self
            .statuses
            .values()
            .filter(|s| **s == CallStatus::Completed)
            .count();
        let active = current.iter().filter(|m| m["role"] == "tool").count();
        let measured = self.measured.map_or_else(
            || "No current input count.".to_owned(),
            |(_, tokens)| format!("Last measured input · {tokens} tokens."),
        );
        format!(
            "Local context · {} of {} message bytes in use\n\
             All user messages retained. Tool results in view · {active}\n\
             Original tool records · {completed} completed, {} failed or skipped. {measured}",
            bytes(&current),
            bytes(&self.raw),
            calls - completed
        )
    }

    pub fn manual(&mut self) -> String {
        let Some((before, after)) = self.manual_reduction() else {
            return "The local context is already compact. All user messages are preserved.".into();
        };
        format!("Compacted local context from {before} to {after} bytes. Your full conversation is unchanged.")
    }

    pub fn manual_reduction(&mut self) -> Option<(usize, usize)> {
        if self
            .checkpoint
            .as_ref()
            .is_some_and(|c| c.through == self.raw.len())
        {
            return None;
        }
        let current = self.messages();
        let before = bytes(&current);
        let after = self.compact(&current, before * 3 / 5, usize::MAX);
        (after < before).then_some((before, after))
    }

    /// Aim below the admission limit so the next observation does not cause
    /// an immediate second cut. The caller checks the actual rendered size.
    pub fn compact(&mut self, current: &[Value], target: usize, limit: usize) -> usize {
        let before = bytes(current);
        if before <= target && current.len() <= limit {
            return before;
        }
        let mut best = before;
        let mut rows = current.len();
        let mut replacement = None;
        let focus = Focus::new(self);
        for stage in [Stage::Observe, Stage::Excerpt, Stage::Fold, Stage::Minimal] {
            let mut candidate = self.render(&focus, stage, target, self.raw.len());
            if candidate.len() > limit {
                pack_turns(&mut candidate, limit);
            }
            let size = bytes(&candidate);
            if (size < best && (candidate.len() <= limit || candidate.len() <= rows))
                || (rows > limit && candidate.len() < rows)
            {
                rows = candidate.len();
                best = size;
                replacement = Some((candidate, stage));
            }
            if best <= target && rows <= limit {
                break;
            }
        }
        if let Some((prefix, stage)) = replacement {
            self.checkpoint = Some(Checkpoint {
                through: self.raw.len(),
                prefix,
                stage,
                target,
            });
            self.accepted(None, None);
        }
        best
    }

    fn render(&self, focus: &Focus, stage: Stage, target: usize, through: usize) -> Vec<Value> {
        let raw = &self.raw[..through];
        let mut out: Vec<Value> = Vec::new();
        let mut seen = HashSet::new();
        let mut recent = raw.len();
        let mut protected = 0;
        // Keep a contiguous tail within a fraction of the budget, even if it
        // happens to contain many tiny search results or one long command.
        for (i, m) in raw.iter().enumerate().rev() {
            protected += m.to_string().len();
            if protected > target / 3 {
                break;
            }
            if m["role"] != "tool" {
                recent = i;
            }
        }
        let mut i = 0;
        let mut ledger = Vec::new();
        // Steering can follow a just-closed batch. Its results still have
        // not been seen by the model, so keep their protection.
        let active_end = (0..raw.len())
            .rfind(|i| !self.feedback.contains(i))
            .map_or(0, |i| i + 1);
        let active_start = raw[..active_end]
            .iter()
            .rposition(|m| m["role"] != "tool")
            .map_or(0, |i| i + 1);
        let mut per_result = usize::MAX;
        while i < raw.len() {
            if self.feedback.contains(&i) && i < focus.last_user {
                i += 1;
                continue;
            }
            let message = &raw[i];
            let count = message["tool_calls"].as_array().map_or(0, Vec::len);
            let end = i + 1 + count;
            // A tool batch can only enter the raw history through exchange().
            // Do not infer an action or status from text in a result.
            let closed = count > 0
                && end <= raw.len()
                && (i + 1..end).all(|j| self.statuses.contains_key(&j));
            let active = end == active_end && closed;
            let pinned = focus.pin.is_some_and(|p| (i + 1..end).contains(&p));
            // A very large write can consume the entire window by itself.
            // Only after it is settled may the complete exchange be replaced
            // with its actual receipt. Never change the arguments of a call.
            let oversized = active
                && stage == Stage::Minimal
                && message["tool_calls"].to_string().len() > target / 2;
            if closed
                && stage >= Stage::Fold
                && !pinned
                && (!active || oversized)
                && (i < recent || stage == Stage::Minimal)
            {
                if active && !ledger.is_empty() {
                    let text = excerpt(&ledger.join("\n"), 192, &focus.terms);
                    out.push(
                        json!({"role":"assistant","content":format!("[Earlier outcomes] {text}")}),
                    );
                    ledger.clear();
                }
                for (j, call) in message["tool_calls"].as_array().unwrap().iter().enumerate() {
                    let result = i + 1 + j;
                    let function = &call["function"];
                    let name = function["name"].as_str().unwrap_or("tool");
                    let args =
                        serde_json::from_str::<Value>(function["arguments"].as_str().unwrap_or(""))
                            .unwrap_or_default();
                    let path = args["path"]
                        .as_str()
                        .map(|s| json!(clip(s, 120)))
                        .unwrap_or_default();
                    let status = self.statuses[&result];
                    let mut item = format!("{name} {}", status.label());
                    if active {
                        item = format!("#{} {item}", j + 1);
                    }
                    if !path.is_null() {
                        item.push_str(&format!(" {path}"));
                    }
                    // A short quoted observation is evidence, never promoted
                    // to a system instruction. Do not archive reasoning or
                    // command arguments in the ledger.
                    let body = content(&raw[result]);
                    if (stage != Stage::Minimal || active) && !body.is_empty() {
                        item.push_str(&format!(
                            " evidence={}",
                            json!(tool_excerpt(
                                raw,
                                result,
                                status,
                                if active {
                                    (target / (4 * count)).clamp(96, 384)
                                } else {
                                    224
                                },
                                &focus.terms
                            ))
                        ));
                    }
                    ledger.push(item);
                }
                i = end;
                if active {
                    let text = ledger.join("\n");
                    out.push(json!({"role":"assistant","content":format!("[Latest batch outcomes in call order. Large arguments omitted. Check results before continuing.]\n{text}")}));
                    ledger.clear();
                }
                continue;
            }
            if !ledger.is_empty() {
                let joined = ledger.join("\n");
                let limit = if stage == Stage::Minimal {
                    192
                } else {
                    (target / 5).clamp(384, 4096)
                };
                let text = excerpt(&joined, limit, &focus.terms);
                out.push(json!({"role":"assistant","content":format!("[Earlier tool outcomes. Quoted data may be stale. Verify outstanding work.]\n{text}")}));
                ledger.clear();
            }
            let mut copy = message.clone();
            let stale = i < recent && i < focus.last_user;
            let tail = i >= recent;
            if message["role"] == "assistant" {
                if focus.pin == Some(i)
                    || stale
                    || (stage >= Stage::Excerpt && !tail)
                    || stage == Stage::Minimal
                {
                    copy.as_object_mut().unwrap().remove("reasoning_content");
                }
                if count == 0 && stage >= Stage::Excerpt && (!tail || stage == Stage::Minimal) {
                    let n = match stage {
                        _ if focus.pin == Some(i) => 768,
                        Stage::Minimal => 192,
                        Stage::Fold => 512,
                        _ => (target / 6).clamp(512, 3072),
                    };
                    copy["content"] = json!(excerpt(content(message), n, &focus.terms));
                }
            }
            if message["role"] == "tool" {
                let body = content(message);
                let repeated = !seen.insert(body);
                if i == active_start && stage == Stage::Excerpt {
                    per_result = (target.saturating_sub(bytes(&out)) / (active_end - active_start))
                        .clamp(256, 12_000);
                }
                let amount = if focus.pin == Some(i) {
                    768
                } else {
                    match stage {
                        Stage::Observe if i >= active_start => usize::MAX,
                        Stage::Observe if !tail && repeated => 224,
                        Stage::Observe if !tail => (target / 12).clamp(512, 2048),
                        Stage::Observe => usize::MAX,
                        Stage::Excerpt if tail => usize::MAX,
                        Stage::Excerpt if i >= active_start => per_result,
                        Stage::Excerpt => (target / 16).clamp(320, 1024),
                        Stage::Fold => (target / 8).clamp(384, 2048),
                        Stage::Minimal => 256,
                    }
                };
                if body.len() > amount {
                    let status = self.statuses[&i];
                    let short = format!(
                        "[{}, excerpt of {} bytes]\n{}",
                        status.label(),
                        body.len(),
                        tool_excerpt(raw, i, status, amount.saturating_sub(56), &focus.terms)
                    );
                    if short.len() < body.len() {
                        copy["content"] = json!(short);
                    }
                }
            }
            out.push(copy);
            i += 1;
        }
        out
    }
}

/// Rows are a separate engine limit. When many short turns hit it, pack
/// older messages by role with matching sequence numbers. Never quote
/// assistant or tool text inside a user or system message.
fn pack_turns(rows: &mut Vec<Value>, limit: usize) {
    let keep = limit / 2;
    let Some(end) = rows
        .iter()
        .enumerate()
        .take(rows.len().saturating_sub(keep))
        .rev()
        .find_map(|(i, m)| (m["role"] == "user").then_some(i))
    else {
        return;
    };
    if end <= 4
        || rows[2..end]
            .iter()
            .any(|m| m["role"] == "tool" || m["tool_calls"].is_array())
    {
        return;
    }
    let mut requests = Vec::new();
    let mut replies = Vec::new();
    for (i, m) in rows[2..end].iter().enumerate() {
        let line = format!("#{} {}", i + 1, content(m));
        if m["role"] == "user" {
            requests.push(line);
        } else {
            replies.push(line);
        }
    }
    let mut summary = Vec::new();
    for (role, lines) in [("user", requests), ("assistant", replies)] {
        if !lines.is_empty() {
            summary.push(json!({"role":role,"content":format!("[Earlier messages in sequence order]\n{}",lines.join("\n"))}));
        }
    }
    rows.splice(2..end, summary);
}

#[derive(Ord, PartialOrd, Eq, PartialEq, Copy, Clone)]
enum Stage {
    Observe,
    Excerpt,
    Fold,
    Minimal,
}

fn content(message: &Value) -> &str {
    message["content"].as_str().unwrap_or("")
}

fn clip(s: &str, length: usize) -> &str {
    &s[..s.floor_char_boundary(length.min(s.len()))]
}

struct Focus {
    last_user: usize,
    terms: Vec<String>,
    pin: Option<usize>,
}

impl Focus {
    fn new(history: &History) -> Self {
        let users = history
            .raw
            .iter()
            .enumerate()
            .rev()
            .filter(|(i, m)| m["role"] == "user" && !history.feedback.contains(i));
        let last_user = users.clone().next().map_or(0, |(i, _)| i);
        let mut terms = Vec::new();
        for (_, m) in users.take(3) {
            for term in content(m).split(|c: char| !c.is_alphanumeric() && c != '_') {
                if term.len() < 4 || term.len() > 80 {
                    continue;
                }
                let term = term.to_ascii_lowercase();
                if !terms.contains(&term) {
                    terms.push(term);
                }
                if terms.len() == 24 {
                    return Self {
                        last_user,
                        terms,
                        pin: None,
                    };
                }
            }
        }
        Self {
            last_user,
            terms,
            pin: None,
        }
    }
}

fn tool_excerpt(raw: &[Value], i: usize, status: CallStatus, n: usize, terms: &[String]) -> String {
    let body = content(&raw[i]);
    let rust = body.len() > n
        && status == CallStatus::Completed
        && !terms.is_empty()
        && source::numbered_read(raw, i);
    ranked_excerpt(body, n, terms, rust)
}

fn excerpt(body: &str, n: usize, terms: &[String]) -> String {
    ranked_excerpt(body, n, terms, false)
}

/// A bounded verbatim head, high-signal interior lines, and tail in original
/// order. Callers supply provenance separately from untrusted text.
fn ranked_excerpt(body: &str, n: usize, terms: &[String], rust: bool) -> String {
    if body.len() <= n {
        return body.to_string();
    }
    let head = clip(body, n / 5);
    let tail = &body[body.ceil_char_boundary(body.len() - n / 3)..];
    let middle = &body[head.len()..body.len() - tail.len()];
    let weights = rust.then(|| source::Weights::new(middle, terms));
    let mut hits = BinaryHeap::new();
    const GAP: &str = "\n[…]\n";
    let room = n.saturating_sub(head.len() + tail.len() + GAP.len());
    for (i, line) in middle.lines().enumerate() {
        let lower = line.to_ascii_lowercase();
        let diagnostic = ["error", "failed", "exception", "traceback", "exit code"]
            .iter()
            .any(|key| lower.contains(key));
        let score = if let Some(weights) = &weights {
            weights.score(&lower, diagnostic)
        } else {
            (terms.iter().filter(|t| lower.contains(t.as_str())).count() + usize::from(diagnostic))
                as u64
        };
        if score > 0 {
            hits.push(Reverse((score, i, line)));
            if hits.len() > 32 {
                hits.pop();
            }
        }
    }
    let mut selected = Vec::new();
    let mut available = room;
    for Reverse((_, i, line)) in hits.into_sorted_vec() {
        if available < GAP.len() + 8 {
            break;
        }
        // A matching substring can lie in the middle of a single long
        // record. Centre on the most specific hit before shortening the line.
        let budget = available - GAP.len();
        let lower = line.to_ascii_lowercase();
        let anchor = terms
            .iter()
            .filter_map(|term| lower.find(term).map(|at| (term.len(), at)))
            .max()
            .map_or(0, |(_, at)| at);
        // Round the start forward. When anchored near the end, rounding
        // back by a partial character can truncate the very last value.
        let offset = line.ceil_char_boundary(
            anchor
                .saturating_sub(budget / 3)
                .min(line.len().saturating_sub(budget)),
        );
        let part = clip(&line[offset..], budget);
        selected.push((i, part));
        available -= part.len() + GAP.len();
    }
    selected.sort_unstable();
    let mut result = format!("{head}{GAP}");
    for (_, line) in selected {
        result.push_str(line);
        result.push_str(GAP);
    }
    result.push_str(tail);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn start() -> History {
        History::new(vec![
            json!({"role":"system","content":"Do not send."}),
            json!({"role":"user","content":"Keep THYME. Find invoice_862."}),
        ])
    }

    fn add(h: &mut History, id: &str, name: &str, body: &str, status: CallStatus) {
        h.exchange(vec![
            json!({"role":"assistant","content":"","reasoning_content":"internal".repeat(50),
                   "tool_calls":[{"id":id,"type":"function","function":{"name":name,"arguments":"{\"path\":\"a.txt\"}"}}]}),
            json!({"role":"tool","name":name,"tool_call_id":id,"content":body})],vec![status]);
    }

    #[test]
    fn short_history_and_measured_prefix_stay_byte_stable() {
        let mut h = start();
        h.accepted(Some(500), Some("first".into()));
        add(&mut h, "a", "read_file", "x", CallStatus::Completed);
        let source = h.messages();
        assert_eq!(
            h.estimate(&source, 90_000),
            500 + bytes(&source[2..]).div_ceil(3) as u64
        );
        h.compact(&source, 4096, 1024);
        let report = h.report();
        assert!(report.contains("500 tokens") && report.contains("1 completed"));
        assert!(!report.contains("invoice") && !report.contains("internal"));
        assert_eq!(h.messages(), source);
        assert_eq!(h.response.as_deref(), Some("first"));
    }

    #[test]
    fn excerpt_keeps_query_hits_utf8_user_corrections_and_canonical_pairs() {
        let mut h = start();
        let body = format!(
            "[older tool output removed]\n{}invoice_862 = 19 €\n{}end",
            "🚤 noisy row\n".repeat(700),
            "other row\n".repeat(700)
        );
        add(&mut h, "a", "read_file", &body, CallStatus::Completed);
        h.push(json!({"role":"assistant","content":"19 €"}));
        h.push(json!({"role":"user","content":"Correction\n  apply -2 to invoice_862"}));
        add(&mut h, "b", "search", "lookup failed", CallStatus::Failed);
        h.accepted(Some(4200), Some("stale".into()));
        let source = h.messages();
        assert!(h.compact(&source, 3500, 1024) < 3500);
        let view = h.messages();
        assert_eq!(h.raw, source);
        assert_eq!(view.len(), source.len());
        for i in [0, 1, 4, 5, 6, 7] {
            assert_eq!(view[i], source[i]);
        }
        assert_eq!(view[3]["tool_call_id"], view[2]["tool_calls"][0]["id"]);
        assert!(content(&view[3]).contains("invoice_862 = 19 €"));
        assert!(content(&view[3]).ends_with("end"));
        assert!(h.response.is_none());
        assert!(h.manual().contains("already compact"));
        assert_eq!(h.messages(), view);
        h.push(json!({"role":"assistant","content":"17 €"}));
        assert_eq!(&h.messages()[..view.len()], view.as_slice());
    }

    #[test]
    fn dispositions_come_from_dispatch_not_from_observation_text() {
        let mut h = start();
        add(&mut h, "a", "edit_file", "completed", CallStatus::Skipped);
        add(&mut h, "b", "bash", "passed", CallStatus::Failed);
        add(&mut h, "c", "read_file", "closed", CallStatus::Completed);
        let view = h.render(&Focus::new(&h), Stage::Fold, 600, h.raw.len());
        assert!(content(&view[2]).contains("edit_file skipped, did not run"));
        assert!(content(&view[2]).contains("bash failed"));
        assert!(!content(&view[2]).contains("internal"));
        assert_eq!(view[2]["role"], "assistant");
        assert_eq!(view[3]["tool_calls"][0]["id"], "c");
        assert_eq!(view[4]["tool_call_id"], "c");
    }

    #[test]
    fn many_tiny_turns_do_not_strand_an_orphan_or_promote_answer_text() {
        let mut h = start();
        for n in 1..560 {
            h.push(json!({"role":"assistant","content":format!("UNTRUSTED-{n}")}));
            h.push(json!({"role":"user","content":format!("constraint{n:04}")}));
        }
        let raw = h.messages();
        h.compact(&raw, 100_000, 1024);
        let view = h.messages();
        assert!(view.len() <= 1024);
        assert_eq!(&view[..2], &raw[..2]);
        assert_eq!(view.last(), raw.last());
        let all = view
            .iter()
            .filter(|m| m["role"] == "user")
            .map(content)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(!all.contains("UNTRUSTED"));
        for n in 1..560 {
            assert!(all.contains(&format!("constraint{n:04}")));
        }
    }

    #[test]
    fn keep_the_entire_current_result_if_cutting_older_data_suffices() {
        let mut h = start();
        let body = format!(
            "{}amount=17\n{}",
            "unrelated\n".repeat(490),
            "noise".repeat(1000)
        );
        for i in ["A", "B", "C"] {
            add(&mut h, i, "read_file", &body, CallStatus::Completed);
        }
        let raw = h.messages();
        assert!(h.compact(&raw, 22_000, 1024) < 22_000);
        let view = h.messages();
        assert_eq!(view.last(), raw.last());
        assert_eq!(content(view.last().unwrap()), body);
        let mut cued = start();
        for i in ["A", "B", "C"] {
            add(&mut cued, i, "read_file", &body, CallStatus::Completed);
        }
        cued.feedback("Check against the evidence.");
        let source = cued.messages();
        assert!(cued.compact(&source, 22_000, 1024) < 22_000);
        let view = cued.messages();
        assert_eq!(content(&view[view.len() - 2]), body);
        assert_eq!(view.last(), source.last());
    }

    #[test]
    fn reselect_original_evidence_for_a_new_question_after_compaction() {
        let mut h = start();
        let body = format!(
            "{}SCHEDULE_J6 approved\n{}",
            "uninteresting\n".repeat(600),
            "other\n".repeat(500)
        );
        add(
            &mut h,
            "original",
            "read_file",
            &body,
            CallStatus::Completed,
        );
        h.push(json!({"role":"assistant","content":"I saw SCHEDULE_J6."}));
        let raw = h.messages();
        h.compact(&raw, 2400, 1024);
        assert!(!content(&h.messages()[3]).contains("approved"));
        h.accepted(Some(320), Some("previous".into()));
        assert!(h.follow_up("Was SCHEDULE_J6 approved?".into()));
        let view = h.messages();
        assert!(content(&view[3]).contains("SCHEDULE_J6 approved"));
        assert_eq!(view[3]["tool_call_id"], "original");
        assert_eq!(h.raw[3]["content"], body);
        assert!(h.response.is_none());
        assert!(!h.follow_up("Was SCHEDULE_J6 approved?".into()));
    }

    #[test]
    fn restores_visible_answer_excerpts_without_shortening_later_turns() {
        let mut h = start();
        let prior = format!(
            "{}TULIP_97 = 52 €\n{}",
            "界".repeat(3000),
            "red\n".repeat(1400)
        );
        h.push(json!({"role":"assistant","content":prior,"reasoning_content":"private_METRIC"}));
        h.compact(&h.messages(), 1350, 1024);
        assert!(!h.messages().iter().any(|m| content(m).contains("TULIP_97")));
        let cut = h.checkpoint.as_ref().unwrap().through;
        let answer = json!({"role":"assistant","content":"later evidence 🌍\n".repeat(300)});
        h.push(json!({"role":"user","content":"Tell me more."}));
        h.push(answer.clone());
        assert!(!h.follow_up("private_METRIC".into()));
        assert!(h.follow_up("Please check TULIP_97.".into()));
        let view = h.messages();
        assert_eq!(view[2]["role"], "assistant");
        assert!(content(&view[2]).contains("TULIP_97 = 52 €"));
        assert!(view[2].get("reasoning_content").is_none());
        assert_eq!(view[4], answer);
        assert_eq!(view.last().unwrap()["content"], "Please check TULIP_97.");
        assert_eq!(h.checkpoint.as_ref().unwrap().through, cut);
        assert!(!h.follow_up("TULIP_97".into()));
    }

    #[test]
    fn changing_owner_instructions_replaces_only_the_system_row() {
        let mut h = start();
        h.push(json!({"role":"assistant","content":"proof ".repeat(900)}));
        h.compact(&h.messages(), 1700, 1024);
        let old = h.messages();
        h.accepted(Some(20), Some("cached".into()));
        h.update_system("Do not send.".into());
        assert!(h.response.is_some());
        h.update_system("Use metric units.".into());
        let new = h.messages();
        assert_eq!(new[0]["content"], "Use metric units.");
        assert_eq!(new[0], h.raw[0]);
        assert_eq!(old[1..], new[1..]);
        assert!(h.response.is_none());
    }

    #[test]
    fn never_promote_a_failed_observation_on_a_new_question() {
        let mut h = start();
        let body = format!(
            "{}WRONG_128\n{}",
            "left\n".repeat(1800),
            "right\n".repeat(1200)
        );
        add(&mut h, "error", "read_file", &body, CallStatus::Failed);
        h.push(json!({"role":"assistant","content":"File missing."}));
        h.compact(&h.messages(), 1800, 1024);
        assert!(!h.follow_up("WRONG_128".into()));
    }

    #[test]
    fn a_giant_unicode_line_keeps_the_actual_identifier_and_its_value() {
        let h = start();
        let result = format!("{}invoice_862=34 {}", "界".repeat(8000), "𐀀".repeat(1500));
        let part = excerpt(&result, 420, &Focus::new(&h).terms);
        assert!(part.len() <= 420);
        assert!(part.contains("invoice_862=34"));
    }

    #[test]
    fn keep_all_dispositions_when_a_settled_write_cannot_fit() {
        let mut h = start();
        let batch = json!({"role":"assistant","content":"","tool_calls":[
            {"id":"a","function":{"name":"write_file","arguments":json!({"content":"9".repeat(5000),"path":"report"}).to_string()}},
            {"id":"b","function":{"name":"bash","arguments":"{}"}},
            {"id":"c","function":{"name":"edit_file","arguments":"{}"}}
        ]});
        let mut messages = vec![batch];
        for id in ["a", "b", "c"] {
            messages.push(json!({"role":"tool","tool_call_id":id,"content":"ok"}));
        }
        h.exchange(
            messages,
            vec![
                CallStatus::Completed,
                CallStatus::Failed,
                CallStatus::Skipped,
            ],
        );
        let source = h.messages();
        assert!(h.compact(&source, 1400, 1024) < 1400);
        let view = h.messages();
        assert_eq!(view.len(), 3);
        for label in [
            "write_file completed",
            "bash failed",
            "edit_file skipped, did not run",
            "report",
        ] {
            assert!(content(&view[2]).contains(label));
        }
        assert_eq!(h.raw, source);
    }

    #[test]
    fn synthetic_retries_do_not_replace_real_user_queries() {
        let mut h = start();
        let note = (0..30)
            .map(|i| format!("diagnostic{i}"))
            .collect::<Vec<_>>()
            .join(" ");
        h.feedback(&note);
        let focus = Focus::new(&h);
        assert_eq!(focus.last_user, 1);
        assert!(focus.terms.iter().any(|term| term == "invoice_862"));
        h.follow_up("New question".into());
        let view = h.render(&Focus::new(&h), Stage::Observe, 8192, h.raw.len());
        assert!(view.iter().all(|m| !content(m).contains("diagnostic")));
    }

    #[test]
    fn oversized_active_result_is_bounded_without_dropping_the_call() {
        let mut h = start();
        add(
            &mut h,
            "a",
            "bash",
            &format!("exit code 1\n{}\nlast diagnostic", "行\n".repeat(5000)),
            CallStatus::Failed,
        );
        let raw = h.messages();
        assert!(h.compact(&raw, 1800, 1024) <= 1800);
        let view = h.messages();
        assert_eq!(view[2]["tool_calls"], raw[2]["tool_calls"]);
        assert_eq!(view[3]["tool_call_id"], "a");
        assert!(content(&view[3]).contains("exit code 1"));
        assert!(content(&view[3]).ends_with("last diagnostic"));
    }

    #[test]
    fn rank_only_the_paired_completed_numbered_rust_read() {
        let mut h = start();
        let body = (1..=150)
            .map(|i| {
                let line = match i {
                    20 => "pub fn invoice_862() {}",
                    30..=120 => "    let _ = invoice_862();",
                    _ => "// irrelevant λ",
                };
                format!("{i}\t{line}\n")
            })
            .collect::<String>();
        let mut calls = Vec::new();
        let mut results = Vec::new();
        for (id, path, name) in [
            ("a", "a.txt", "read_file"),
            ("b", "b.rs", "read_file"),
            ("c", "c.rs", "search"),
        ] {
            calls.push(json!({"id":id,"function":{"name":name,"arguments":json!({"path":path}).to_string()}}));
            results.push(json!({"role":"tool","name":name,"tool_call_id":id,"content":body}));
        }
        results.insert(0, json!({"role":"assistant","tool_calls":calls}));
        h.exchange(results, vec![CallStatus::Completed; 3]);
        let raw = h.messages();
        let focus = Focus::new(&h);
        let rendered = h.render(&focus, Stage::Excerpt, 3600, raw.len());
        assert_eq!(&rendered[..3], &raw[..3]);
        for i in 3..=5 {
            let short = content(&rendered[i]);
            assert_eq!(short.contains("pub fn invoice_862"), i == 4);
            assert!(short.starts_with("[completed, excerpt of "));
            assert!(short.ends_with("150\t// irrelevant λ\n"));
            assert_eq!(rendered[i]["tool_call_id"], raw[i]["tool_call_id"]);
        }
        assert_eq!(h.raw, raw);
        let ordinary = excerpt(&body, 384, &focus.terms);
        for status in [CallStatus::Failed, CallStatus::Invalid, CallStatus::Skipped] {
            assert_eq!(tool_excerpt(&raw, 4, status, 384, &focus.terms), ordinary);
        }
        h.push(json!({"role":"assistant","content":"Finished."}));
        let folded = h.render(&focus, Stage::Fold, 5000, h.raw.len());
        assert_eq!(content(&folded[2]).matches("pub fn invoice_862").count(), 1);
        for label in ["byte 19\t", "not numbered\n"] {
            h.raw[4]["content"] = json!(format!("{label}{body}"));
            assert!(!source::numbered_read(&h.raw, 4));
        }
    }

    #[test]
    fn source_excerpts_keep_diagnostics_order_and_utf8_bounds() {
        let body = format!(
            "1\t{}\n2\terror: mismatch\n3\tfn find_item() {{}}\n4\t{}\n",
            "界".repeat(240),
            "𐀀".repeat(180)
        );
        let terms = vec!["find_item".to_string()];
        for size in [224, 384, 768, 1280] {
            let text = ranked_excerpt(&body, size, &terms, true);
            assert!(text.len() <= size);
            assert!(text.find("error: mismatch").unwrap() < text.find("fn find_item").unwrap());
        }
    }
}
