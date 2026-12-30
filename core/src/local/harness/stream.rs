//! Separate framed model output from executable calls. A partial response never
//! produces a call, even if its first argument object happened to be complete.

use futures::StreamExt;
use serde::Deserialize;
use serde_json::Value;
use tokio::time::{timeout, timeout_at, Instant};

use super::{looping, Duration, RequestUi, Session, Turn, WireCall};
use crate::local::repair::{identifier, Arguments};

const MAX_EVENT: usize = 1 << 20;
const MAX_ARGUMENTS: usize = 64 << 10;
const MAX_BATCH: usize = 256 << 10;
const MAX_CALLS: usize = 16;
// Local prefill can be long. Draconitic buffers a complete native call before
// sending another delta. Stop remains immediate during both waits.
const FIRST_EVENT: Duration = Duration::from_secs(30 * 60);
const IDLE: Duration = Duration::from_secs(15 * 60);
const INCOMPLETE: &str = "The local stream ended before the response was complete.";
const MALFORMED: &str = "The local stream contained a malformed event.";
const INVALID_JSON: &str =
    "Send each function's arguments as one complete JSON object with unique parameter names.";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Refusal {
    Context(u64, Option<u64>),
    Capacity(u64),
    Busy,
}

impl Refusal {
    /// Only recognized pre-generation refusals carry a retry signal. The same
    /// status codes also cover bad settings, worker exits and retained streams.
    fn classify(status: u16, detail: &str) -> Option<Self> {
        match status {
            400 => {
                let (n, input) =
                    if let Some(s) = detail.strip_prefix("model context permits at most ") {
                        (s.strip_suffix(" total positions")?, None)
                    } else {
                        let (n, counts) = detail
                            .strip_prefix("requested context permits at most ")?
                            .split_once(" total positions (")?;
                        let (prompt, output) = counts
                            .strip_suffix(" reserved)")?
                            .split_once(" input plus ")?;
                        output.parse::<u64>().ok()?;
                        (n, Some(prompt.parse::<u64>().ok()?))
                    };
                Some(Self::Context(n.parse().ok()?, input))
            }
            429 if detail == "all slots occupied" => Some(Self::Busy),
            429 => {
                let (cause, n) = detail
                    .strip_prefix("admission refused by ")?
                    .strip_suffix(" total positions fit")?
                    .rsplit_once(", at most ")?;
                (cause.starts_with("host memory (") || cause.starts_with("CUDA stage "))
                    .then_some(Self::Capacity(n.parse().ok()?))
            }
            _ => None,
        }
    }
}

async fn refusal(mut response: reqwest::Response) -> Result<Turn, String> {
    let status = response.status();
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| INCOMPLETE)? {
        if body.len() + chunk.len() > 8192 {
            return Err(format!(
                "The local server refused the request ({status}). Its error message was too long."
            ));
        }
        body.extend_from_slice(&chunk);
    }
    let parsed = serde_json::from_slice::<Value>(&body).ok();
    let detail = parsed
        .as_ref()
        .and_then(|v| v.pointer("/error/message"))
        .and_then(Value::as_str)
        .unwrap_or("");
    if let Some(reason) = Refusal::classify(status.as_u16(), detail) {
        return Ok(Turn {
            refusal: Some(reason),
            ..Turn::default()
        });
    }
    // A peer can echo private prompt text in its error body.
    Err(format!("The local server refused the request ({status})."))
}

// Count wire bytes, including per-token JSON and SSE framing. A flat
// 64 MiB guard can cut a long reply before its negotiated window. Keep
// individual events bounded and scale the aggregate for managed engines.
fn stream_limit(window: u64, managed: bool) -> u64 {
    let base = 64 << 20;
    if managed {
        window.saturating_mul(1024).max(base)
    } else {
        base
    }
}

// The native Gemma template frames its display channel with "thought\n".
// Wait for a whole header before showing anything. If it was ordinary
// content, release the pending prefix together with the first mismatch.
fn gemma_delta(full: &str, start: usize) -> &str {
    const LABEL: &str = "thought\n";
    if LABEL.starts_with(full) {
        ""
    } else if full.starts_with(LABEL) {
        &full[start.max(LABEL.len())..]
    } else if LABEL.starts_with(&full[..start]) {
        full
    } else {
        &full[start..]
    }
}

// Worker diagnostics may contain the prompt or a filesystem path.
fn stream_failure(message: &str) -> &'static str {
    if message.contains("CUDA_ERROR_OUT_OF_MEMORY") || message.contains("needs more CUDA room") {
        "The GPU ran out of memory. Free GPU memory or choose a smaller version, then retry."
    } else if matches!(
        message,
        "unrecognized Glimmer recipient" | "oversize Glimmer recipient"
    ) {
        "Glimmer returned an unreadable message header. Retry the message or choose a different model."
    } else {
        "The local server reported an error while streaming."
    }
}

/// Draconitic returns a stream error instead of a call delta when it cannot
/// parse the model's closed tool block. Never forward raw model text or
/// reinterpret an unrelated engine failure as an invitation to run again.
fn tool_correction(message: &str) -> Option<&'static str> {
    match message {
        "unknown function" | "missing tool name" | "unknown function or malformed arguments" => {
            Some("Choose an exact declared function name and supply its required arguments.")
        }
        "incomplete function"
        | "missing parameter name"
        | "invalid or duplicate parameter"
        | "incomplete parameter" => Some(
            "Close the function and every parameter. Supply each named parameter exactly once.",
        ),
        "oversized or nested tool call" => {
            Some("Send one smaller, complete function call without nesting.")
        }
        _ => {
            let (reason, at) = message.rsplit_once(" at line ")?;
            let (line, column) = at.split_once(" column ")?;
            line.parse::<usize>().ok()?;
            column.parse::<usize>().ok()?;
            (reason.starts_with("EOF while parsing ")
                || matches!(
                    reason,
                    "expected value"
                        | "expected ident"
                        | "expected ':'"
                        | "expected ',' or '}'"
                        | "key must be a string"
                        | "invalid number"
                        | "invalid escape"
                        | "trailing comma"
                        | "trailing characters"
                ))
            .then_some(INVALID_JSON)
        }
    }
}

/// Decode UTF-8 only after a complete line. An empty line closes the event.
/// Bound the accumulated event as well as an unterminated line.
#[derive(Default)]
struct Frame {
    line: Vec<u8>,
    data: String,
}

impl Frame {
    fn push(&mut self, part: &[u8]) -> Result<Option<String>, &'static str> {
        if self.data.len() + self.line.len() + part.len() > MAX_EVENT {
            return Err("A local stream event exceeded 1 MiB.");
        }
        self.line.extend_from_slice(part);
        if !part.ends_with(b"\n") {
            return Ok(None);
        }
        let line = std::str::from_utf8(&self.line)
            .map_err(|_| "The local stream contained invalid UTF-8.")?
            .trim_end_matches(['\r', '\n']);
        let line = line.strip_prefix('\u{feff}').unwrap_or(line);
        let mut event = None;
        if line.is_empty() {
            if !self.data.is_empty() {
                event = Some(std::mem::take(&mut self.data));
            }
        } else if let Some(data) = line.strip_prefix("data:") {
            if !self.data.is_empty() {
                self.data.push('\n');
            }
            self.data.push_str(data.strip_prefix(' ').unwrap_or(data));
        } else if !line.starts_with(':')
            && !["id:", "event:", "retry:"]
                .iter()
                .any(|k| line.starts_with(k))
        {
            return Err(MALFORMED);
        }
        self.line.clear();
        Ok(event)
    }
}

// Typed decoding rejects duplicate protocol fields before a JSON map could
// overwrite them. Unknown extension fields remain available to compatible peers.
#[derive(Deserialize)]
struct Event {
    id: Option<String>,
    #[serde(default)]
    choices: Vec<Choice>,
    timings: Option<Value>,
    usage: Option<Value>,
    error: Option<Value>,
}

#[derive(Deserialize)]
struct Choice {
    index: Option<usize>,
    delta: Option<Delta>,
    finish_reason: Option<String>,
}

#[derive(Deserialize, Default)]
struct Delta {
    role: Option<String>,
    content: Option<String>,
    reasoning_content: Option<String>,
    tool_calls: Option<Vec<Fragment>>,
    function_call: Option<Value>,
    refusal: Option<String>,
}

#[derive(Deserialize)]
struct Fragment {
    index: usize,
    id: Option<String>,
    #[serde(rename = "type")]
    kind: Option<String>,
    function: Option<Function>,
}

#[derive(Deserialize)]
struct Function {
    name: Option<String>,
    arguments: Option<String>,
}

#[derive(Default)]
struct PartialCall {
    id: String,
    name: String,
    arguments: String,
}

#[derive(Default)]
struct Pending {
    calls: Vec<PartialCall>,
    bytes: usize,
}

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 256 && id.bytes().all(|b| b.is_ascii_graphic())
}

impl Pending {
    fn append(&mut self, part: Fragment) -> Result<(), &'static str> {
        if part.index >= MAX_CALLS || part.kind.as_deref().is_some_and(|t| t != "function") {
            return Err("Use at most 16 indexed function calls, starting at index zero.");
        }
        if self.calls.len() <= part.index {
            self.calls.resize_with(part.index + 1, PartialCall::default);
        }
        let call = &mut self.calls[part.index];
        if let Some(id) = part.id {
            if !valid_id(&id) || (!call.id.is_empty() && id != call.id) {
                return Err("A function call ID was invalid or changed while streaming.");
            }
            call.id = id;
        }
        if let Some(function) = part.function {
            let name = function.name.as_deref().unwrap_or_default();
            let args = function.arguments.as_deref().unwrap_or_default();
            self.bytes += name.len() + args.len();
            if call.name.len() + name.len() > 128
                || call.arguments.len() + args.len() > MAX_ARGUMENTS
                || self.bytes > MAX_BATCH
            {
                return Err(
                    "The tool batch was too large. Send one smaller complete function call.",
                );
            }
            call.name.push_str(name);
            call.arguments.push_str(args);
        }
        Ok(())
    }

    fn finish(self) -> Result<Vec<WireCall>, &'static str> {
        let mut calls: Vec<WireCall> = Vec::with_capacity(self.calls.len());
        for call in self.calls {
            if call.id.is_empty()
                || !identifier(&call.name)
                || calls.iter().any(|c| c.id == call.id)
            {
                return Err(
                    "Each function needs a unique ID, a valid name and a consecutive index.",
                );
            }
            let Arguments(arguments) =
                serde_json::from_str(&call.arguments).map_err(|_| INVALID_JSON)?;
            calls.push(WireCall {
                id: call.id,
                name: call.name,
                arguments,
            });
        }
        Ok(calls)
    }
}

impl Turn {
    pub(super) fn reject(mut self, correction: &str) -> Self {
        self.calls.clear();
        self.response_id = None;
        self.invalid = Some(correction.to_string());
        self
    }

    fn complete(mut self, pending: Pending, done: bool) -> Result<Self, String> {
        let reason = self.finish.as_deref();
        if !done && (reason.is_none() || !pending.calls.is_empty() || reason == Some("tool_calls"))
        {
            return Err(INCOMPLETE.into());
        }
        match (reason, pending.calls.is_empty()) {
            (Some("tool_calls"), false) => match pending.finish() {
                Ok(calls) => self.calls = calls,
                Err(error) => return Ok(self.reject(error)),
            },
            (Some("stop" | "length") | None, true) => (),
            (Some("length"), false) => {
                return Ok(self.reject(
                    "The output limit interrupted the tool batch. Send a smaller, complete call.",
                ))
            }
            (Some("tool_calls"), true) | (Some("stop") | None, false) => {
                return Ok(
                    self.reject("The tool batch did not end with a matching tool_calls finish.")
                )
            }
            _ => return Err("The local server did not confirm a complete response.".into()),
        }
        Ok(self)
    }
}

impl Session<'_> {
    pub(super) async fn stream_turn(
        &self,
        body: &Value,
        ui: &RequestUi,
        mut answer: Option<&mut String>,
    ) -> Result<Turn, String> {
        let request = self
            .client
            .post(format!("{}/v1/chat/completions", self.base_url))
            .json(body);
        let response = timeout(FIRST_EVENT, request.send())
            .await
            .map_err(|_| "Timed out waiting for the local server.")?
            .map_err(|e| format!("The local server did not answer: {e}"))?;
        if !response.status().is_success() {
            return timeout(Duration::from_secs(30), refusal(response))
                .await
                .map_err(|_| "Timed out waiting for the local server's error response.")?;
        }

        let tools = body.get("tools").is_some();
        let mut turn = Turn::default();
        let mut pending = Pending::default();
        let mut reasoning_ended = false;
        let mut checked_reasoning = 0usize;
        let mut checked_content = 0usize;
        let mut stream = response.bytes_stream();
        let mut frame = Frame::default();
        let mut bytes = 0_u64;
        let limit = stream_limit(
            self.context_tokens,
            self.info.basalt || self.info.program_key.is_some(),
        );
        let mut last_progress = None;
        let mut deadline = Instant::now() + FIRST_EVENT;
        loop {
            let Some(chunk) = timeout_at(deadline, stream.next())
                .await
                .map_err(|_| "Timed out waiting for the next local stream event.")?
            else {
                if !frame.line.is_empty() || !frame.data.is_empty() {
                    return Err(INCOMPLETE.into());
                }
                return turn.complete(pending, false);
            };
            let chunk = chunk.map_err(|e| format!("The local stream broke: {e}"))?;
            bytes = bytes.saturating_add(chunk.len() as u64);
            if bytes > limit {
                return Err("The local response exceeded the stream limit.".into());
            }
            for part in chunk.split_inclusive(|&b| b == b'\n') {
                let Some(data) = frame.push(part)? else {
                    continue;
                };
                deadline = Instant::now() + IDLE;
                if data.trim() == "[DONE]" {
                    return turn.complete(pending, true);
                }
                let event: Event = serde_json::from_str(&data).map_err(|_| MALFORMED)?;
                if let Some(id) = event.id {
                    if !valid_id(&id)
                        || turn
                            .response_id
                            .as_ref()
                            .is_some_and(|previous| *previous != id)
                    {
                        return Err(
                            "The local response ID was invalid or changed while streaming.".into(),
                        );
                    }
                    turn.response_id = Some(id);
                }
                if let Some(error) = event.error {
                    if tools && turn.finish.is_none() && event.choices.is_empty() {
                        if let Some(correction) =
                            error["message"].as_str().and_then(tool_correction)
                        {
                            return Ok(turn.reject(correction));
                        }
                    }
                    return Err(stream_failure(error["message"].as_str().unwrap_or("")).into());
                }
                if event
                    .usage
                    .iter()
                    .chain(&event.timings)
                    .any(|value| !value.is_object())
                {
                    return Err(MALFORMED.into());
                }
                if let Some(progress) = event.timings.as_ref().filter(|v| {
                    body["prefill_progress"] == true && v.get("prefill_processed").is_some()
                }) {
                    let processed = progress["prefill_processed"].as_u64().ok_or(MALFORMED)?;
                    let total = progress["prompt_n"].as_u64().ok_or(MALFORMED)?;
                    if !event.choices.is_empty()
                        || event.usage.is_some()
                        || turn.finish.is_some()
                        || processed == 0
                        || processed >= total
                        || total > self.context_tokens
                        || last_progress.is_some_and(|(last, n)| processed <= last || total != n)
                    {
                        return Err(MALFORMED.into());
                    }
                    last_progress = Some((processed, total));
                    ui.report(super::LocalActivity::Prefill { processed, total });
                    if let Some(summary) = self.info.routed_progress(&progress["vulkan"]) {
                        ui.report(super::LocalActivity::Accelerator { summary });
                    }
                    continue;
                }
                let metadata = event.usage.is_some() || event.timings.is_some();
                if body["prefill_progress"] == true {
                    if let Some(t) = event.timings.as_ref().filter(|_| {
                        event.choices.len() == 1 && event.choices[0].finish_reason.is_none()
                    }) {
                        // Frost measures decode after the first token from prefill.
                        if let (Some(generated), Some(rate)) = (
                            t["predicted_n"]
                                .as_u64()
                                .and_then(|n| n.checked_add(1))
                                .filter(|n| *n <= self.context_tokens),
                            t["predicted_per_second"]
                                .as_f64()
                                .filter(|n| n.is_finite() && *n > 0.0),
                        ) {
                            ui.report(super::LocalActivity::Decoding {
                                generated,
                                decode_tenths: (rate * 10.0).round() as u64,
                            });
                        }
                    }
                    if let Some(summary) = event
                        .usage
                        .as_ref()
                        .and_then(|v| super::EngineInfo::measured_accelerators(&v["draconitic"]))
                    {
                        ui.report(super::LocalActivity::Accelerator { summary });
                    }
                }
                if event.timings.is_some() {
                    turn.timings = event.timings;
                }
                if event.usage.is_some() {
                    turn.usage = event.usage;
                }
                if event.choices.is_empty() && metadata {
                    continue;
                }
                if event.choices.len() != 1 || turn.finish.is_some() {
                    return Err("Expected one local choice with a single finish reason.".into());
                }
                let choice = event.choices.into_iter().next().unwrap();
                if choice.index.unwrap_or_default() != 0
                    || (choice.delta.is_none() && choice.finish_reason.is_none())
                {
                    return Err(MALFORMED.into());
                }
                turn.finish = choice.finish_reason;
                let delta = choice.delta.unwrap_or_default();
                if delta
                    .role
                    .as_deref()
                    .is_some_and(|role| role != "assistant")
                    || delta.function_call.is_some()
                    || delta.refusal.is_some()
                {
                    return Err(
                        "The local server returned an unsupported or refused response.".into(),
                    );
                }
                if let Some(text) = delta.reasoning_content {
                    let start = turn.reasoning.len();
                    turn.reasoning.push_str(&text);
                    let visible = if self.info.program_key.is_some()
                        && self.info.chat_family.as_deref() == Some("gemma4")
                    {
                        gemma_delta(&turn.reasoning, start)
                    } else {
                        &text
                    };
                    if answer.is_some() && !visible.is_empty() && !ui.thought(visible).await {
                        return Err("The local response receiver closed.".into());
                    }
                }
                if let Some(text) = delta.content {
                    turn.content.push_str(&text);
                    if let Some(out) = answer.as_deref_mut() {
                        if !ui.emit_answer(out, &text).await {
                            return Err("The local response receiver closed.".into());
                        }
                    } else if turn.content.len() > crate::local::tools::checks::MATH_LIMIT {
                        return Err("The revision exceeds the symbolic check limit.".into());
                    }
                }
                for part in delta.tool_calls.unwrap_or_default() {
                    if !tools {
                        return Err(
                            "The local server suggested an action with tools disabled.".into()
                        );
                    }
                    if let Err(reason) = pending.append(part) {
                        return Ok(turn.reject(reason));
                    }
                }
                if turn.reasoning.len() > checked_reasoning + 1_500 {
                    checked_reasoning = turn.reasoning.len();
                    if looping(&turn.reasoning) {
                        match (&turn.response_id, reasoning_ended) {
                            (Some(id), false) if self.info.reasoning_end => {
                                ui.preview("\n[Consilium · reasoning repeated, asking the model to answer]\n").await;
                                self.end_reasoning(id).await;
                                reasoning_ended = true;
                            }
                            _ => {
                                turn.response_id = None;
                                turn.stopped = Some("its reasoning kept repeating".into());
                                return Ok(turn);
                            }
                        }
                    }
                }
                if turn.content.len() > checked_content + 1_500 {
                    checked_content = turn.content.len();
                    if looping(&turn.content) {
                        turn.response_id = None;
                        turn.stopped = Some("its reply kept repeating".into());
                        return Ok(turn);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_windows_include_the_stream_framing_cost() {
        assert_eq!(stream_limit(4096, true), 64 << 20);
        assert_eq!(stream_limit(1 << 20, true), 1 << 30);
        assert_eq!(stream_limit(1 << 20, false), 64 << 20);
        assert_eq!(stream_limit(u64::MAX, true), u64::MAX);
    }

    #[test]
    fn gemma_channel_label_is_not_a_thought() {
        for (wire, expected) in [
            ("thought\n", ""),
            ("thought\nExample", "Example"),
            ("thoughtful", "thoughtful"),
            ("First\nthought\nNext", "First\nthought\nNext"),
            ("thought\n✓", "✓"),
        ] {
            let mut full = String::new();
            let mut visible = String::new();
            for c in wire.chars() {
                let start = full.len();
                full.push(c);
                visible.push_str(gemma_delta(&full, start));
            }
            assert_eq!(visible, expected);
            assert_eq!(gemma_delta(wire, 0), expected);
        }
    }

    #[test]
    fn event_framing_bounds_unfinished_lines_and_handles_split_utf8() {
        let mut frame = Frame::default();
        let mut events = Vec::new();
        for byte in ": waiting\r\ndata: {\"text\":\r\ndata: \"🌏\"}\r\n\r\n".as_bytes() {
            if let Some(data) = frame.push(&[*byte]).unwrap() {
                events.push(data);
            }
        }
        assert_eq!(events, ["{\"text\":\n\"🌏\"}"]);
        assert!(frame.push(&vec![b'x'; MAX_EVENT]).unwrap().is_none());
        assert!(frame.push(b"x").is_err());
        assert!(Frame::default().push(b"data: \xff\n").is_err());
    }

    #[test]
    fn batch_limit_is_independent_of_per_call_limit() {
        let mut pending = Pending::default();
        for index in 0..4 {
            let result = pending.append(Fragment {
                index,
                id: Some(index.to_string()),
                kind: Some("function".into()),
                function: Some(Function {
                    name: Some("write_file".into()),
                    arguments: Some("x".repeat(MAX_ARGUMENTS)),
                }),
            });
            assert_eq!(result.is_err(), index == 3);
        }
    }
}
