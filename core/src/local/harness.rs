//! The specialized agent loop for local models.
//!
//! What it adds over a plain OpenAI-compatible client:
//! - per-model sampling and reasoning levels, with a reasoning budget;
//! - a live watchdog that ends a looping think block (`reasoning_end`, when
//!   the engine offers it) and stops a reply that repeats itself, then
//!   retries once;
//! - tool calls recovered from text, near-JSON arguments repaired, values
//!   coerced to the schema, misspelled tool names fixed or explained;
//! - a nudge when the model says it will use a tool but makes no call;
//! - repeated identical calls and short cycles steered instead of run;
//! - an append-only, canonical history (sorted-key arguments, trimmed text)
//!   so the server's prompt cache keeps hitting on hybrid models;
//! - old tool output masked first when the context fills, with the task
//!   kept verbatim.

use std::collections::HashMap;
use std::time::Duration;

use futures::StreamExt;
use serde_json::{json, Map, Value};
use tokio_util::sync::CancellationToken;

use super::profile::{Family, ModelProfile};
use super::repair::{
    canonical_json, coerce_to_schema, missing_required, recover_calls, repair_json,
    resolve_tool_name,
};
use super::tools::{describe, schema_for, tool_schemas, Workspace, TOOL_NAMES};
use crate::api::{send_stream_event, Message, StreamEvent, StreamEventSender};

const LOOP_WINDOW: usize = 6_000;
const LOOP_PROBE: usize = 80;
const LOOP_REPEATS: usize = 5;
const IDENTICAL_CALL_LIMIT: usize = 3;
const KEEP_RECENT_RESULTS: usize = 6;
const RESULT_PREVIEW: usize = 700;
/// The engine's stream is bounded like any other input.
const MAX_STREAM_LINE: usize = 8 << 20;
const MAX_TURN_BYTES: usize = 16 << 20;

pub struct Ui {
    pub tx: StreamEventSender,
    pub cancel: CancellationToken,
}

impl Ui {
    pub async fn token(&self, text: &str) -> bool {
        text.is_empty()
            || send_stream_event(&self.tx, &self.cancel, StreamEvent::Token(text.to_string())).await
    }
    pub async fn thought(&self, text: &str) -> bool {
        text.is_empty()
            || send_stream_event(
                &self.tx,
                &self.cancel,
                StreamEvent::Thought(text.to_string()),
            )
            .await
    }
}

pub struct Session<'a> {
    pub client: &'a reqwest::Client,
    pub base_url: &'a str,
    pub model: &'a str,
    pub profile: &'a ModelProfile,
    pub effort: Option<&'a str>,
    pub levels: &'a [String],
    /// The engine accepts `reasoning_end` on its control endpoint.
    pub reasoning_end: bool,
    pub context_tokens: u64,
}

#[derive(Debug, Default)]
struct WireCall {
    id: String,
    name: String,
    arguments: String,
}

#[derive(Debug, Default)]
struct Turn {
    content: String,
    reasoning: String,
    calls: Vec<WireCall>,
    finish: Option<String>,
    /// Set when the watchdog stopped the stream.
    stopped: Option<String>,
    /// The OpenAI `usage` object from the last chunk.
    usage: Option<Value>,
    /// llama.cpp's `timings`.
    timings: Option<Value>,
    /// From the first generated text to the end of the stream.
    generating: Option<(std::time::Instant, std::time::Instant)>,
}

impl Turn {
    /// Generation speed and prompt tokens reused from the engine's cache,
    /// from standard `usage` (speed measured here) or llama.cpp `timings`.
    fn stats(&self) -> Option<(f64, u64)> {
        let timed = self.timings.as_ref().and_then(|t| {
            let speed = t.get("predicted_per_second")?.as_f64()?;
            Some((speed, t.get("cache_n").and_then(Value::as_u64).unwrap_or(0)))
        });
        timed.or_else(|| {
            let usage = self.usage.as_ref()?;
            let tokens = usage.get("completion_tokens")?.as_u64()?;
            let (first, last) = self.generating?;
            let seconds = last.duration_since(first).as_secs_f64();
            let cached = usage
                .pointer("/prompt_tokens_details/cached_tokens")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            (seconds > 0.0 && tokens > 1).then(|| ((tokens - 1) as f64 / seconds, cached))
        })
    }
}

/// The repeating tail of `text`, if its last stretch repeats many times.
fn looping(text: &str) -> bool {
    if text.len() < LOOP_WINDOW / 2 {
        return false;
    }
    let start = text.len().saturating_sub(LOOP_WINDOW);
    let mut start_char = start;
    while !text.is_char_boundary(start_char) {
        start_char += 1;
    }
    let window = &text[start_char..];
    let mut probe_start = window.len().saturating_sub(LOOP_PROBE);
    while !window.is_char_boundary(probe_start) {
        probe_start += 1;
    }
    let probe = &window[probe_start..];
    probe.trim().len() >= 8 && window.matches(probe).count() >= LOOP_REPEATS
}

/// Bytes of `content` that can be shown now: everything except a trailing
/// stretch that may be the start of tool-call markup.
fn safe_prefix(content: &str) -> usize {
    const MARKERS: [&str; 2] = ["<tool_call>", "<function="];
    if let Some(found) = MARKERS.iter().filter_map(|m| content.find(m)).min() {
        return found;
    }
    if let Some(lt) = content.rfind('<') {
        let tail = &content[lt..];
        if MARKERS.iter().any(|m| m.starts_with(tail)) {
            return lt;
        }
    }
    content.len()
}

impl Session<'_> {
    fn request(&self, messages: &[Value], tools: bool) -> Value {
        let mut body = Map::new();
        body.insert("model".into(), json!(self.model));
        body.insert("messages".into(), Value::Array(messages.to_vec()));
        body.insert("stream".into(), json!(true));
        body.insert("stream_options".into(), json!({"include_usage": true}));
        if self.reasoning_end {
            body.insert("reasoning_control".into(), json!(true));
        }
        if tools {
            body.insert("tools".into(), Value::Array(tool_schemas()));
            body.insert("tool_choice".into(), json!("auto"));
            body.insert("parallel_tool_calls".into(), json!(true));
        }
        self.profile
            .apply(&mut body, tools, self.effort, self.levels);
        Value::Object(body)
    }

    async fn end_reasoning(&self, completion_id: &str) {
        let _ = self
            .client
            .post(format!("{}/v1/chat/completions/control", self.base_url))
            .json(&json!({"id": completion_id, "action": "reasoning_end"}))
            .timeout(Duration::from_secs(5))
            .send()
            .await;
    }

    /// Streams one model turn, showing reasoning and text as they arrive.
    async fn stream_turn(&self, body: &Value, ui: &Ui) -> Result<Turn, String> {
        // Checked before every request, not once per message: if the engine
        // stopped mid-task, another account could take its port.
        super::server::check_endpoint(self.base_url)?;
        let response = self
            .client
            .post(format!("{}/v1/chat/completions", self.base_url))
            .json(body)
            .send()
            .await
            .map_err(|e| format!("The local server did not answer: {e}"))?;
        if !response.status().is_success() {
            let status = response.status();
            let text = response.text().await.unwrap_or_default();
            let detail = serde_json::from_str::<Value>(&text)
                .ok()
                .and_then(|v| {
                    v.pointer("/error/message")
                        .and_then(Value::as_str)
                        .map(str::to_string)
                })
                .unwrap_or(text);
            return Err(format!(
                "The local server refused the request ({status}): {detail}"
            ));
        }
        let mut turn = Turn::default();
        let mut calls: HashMap<u64, WireCall> = HashMap::new();
        let mut shown = 0usize;
        let mut completion_id: Option<String> = None;
        let mut reasoning_ended = false;
        let mut checked_reasoning = 0usize;
        let mut checked_content = 0usize;
        let mut buffer = String::new();
        let mut stream = response.bytes_stream();
        loop {
            let chunk = tokio::select! {
                _ = ui.cancel.cancelled() => return Ok(turn),
                chunk = stream.next() => chunk,
            };
            let Some(chunk) = chunk else { break };
            let chunk = chunk.map_err(|e| format!("The local stream broke: {e}"))?;
            buffer.push_str(&String::from_utf8_lossy(&chunk));
            if buffer.len() > MAX_STREAM_LINE {
                return Err("The local server sent an event larger than 8 MB.".to_string());
            }
            let arguments: usize = calls
                .values()
                .map(|c| c.name.len() + c.arguments.len())
                .sum();
            if turn.content.len() + turn.reasoning.len() + arguments > MAX_TURN_BYTES {
                turn.stopped = Some("its reply grew past 16 MB".into());
                return Ok(turn);
            }
            while let Some(newline) = buffer.find('\n') {
                let line = buffer[..newline].trim().to_string();
                buffer.drain(..=newline);
                let Some(data) = line.strip_prefix("data:").map(str::trim) else {
                    continue;
                };
                if data == "[DONE]" {
                    continue;
                }
                let Ok(event) = serde_json::from_str::<Value>(data) else {
                    continue;
                };
                if let Some(message) = event.pointer("/error/message").and_then(Value::as_str) {
                    return Err(format!("The local server reported an error: {message}"));
                }
                if completion_id.is_none() {
                    completion_id = event.get("id").and_then(Value::as_str).map(str::to_string);
                }
                if let Some(timings) = event.get("timings") {
                    turn.timings = Some(timings.clone());
                }
                if let Some(usage) = event.get("usage").filter(|u| u.is_object()) {
                    turn.usage = Some(usage.clone());
                }
                let Some(choice) = event.pointer("/choices/0") else {
                    continue;
                };
                if let Some(reason) = choice.get("finish_reason").and_then(Value::as_str) {
                    turn.finish = Some(reason.to_string());
                }
                let Some(delta) = choice.get("delta") else {
                    continue;
                };
                let now = std::time::Instant::now();
                turn.generating = Some((turn.generating.map_or(now, |(first, _)| first), now));
                if let Some(text) = delta.get("reasoning_content").and_then(Value::as_str) {
                    turn.reasoning.push_str(text);
                    if !ui.thought(text).await {
                        return Ok(turn);
                    }
                }
                if let Some(text) = delta.get("content").and_then(Value::as_str) {
                    turn.content.push_str(text);
                    let safe = safe_prefix(&turn.content);
                    if safe > shown {
                        if !ui.token(&turn.content[shown..safe]).await {
                            return Ok(turn);
                        }
                        shown = safe;
                    }
                }
                if let Some(deltas) = delta.get("tool_calls").and_then(Value::as_array) {
                    for d in deltas {
                        let index = d.get("index").and_then(Value::as_u64).unwrap_or(0);
                        let call = calls.entry(index).or_default();
                        if let Some(id) = d.get("id").and_then(Value::as_str) {
                            call.id = id.to_string();
                        }
                        if let Some(name) = d.pointer("/function/name").and_then(Value::as_str) {
                            call.name.push_str(name);
                        }
                        if let Some(args) = d.pointer("/function/arguments").and_then(Value::as_str)
                        {
                            call.arguments.push_str(args);
                        }
                    }
                }
                // Watchdog, checked every ~1.5 KB so it stays cheap.
                if turn.reasoning.len() > checked_reasoning + 1_500 {
                    checked_reasoning = turn.reasoning.len();
                    if looping(&turn.reasoning) {
                        match (&completion_id, reasoning_ended) {
                            (Some(id), false) if self.reasoning_end => {
                                ui.thought("\n[Consilium: the reasoning is repeating itself; asking the model to stop thinking and answer.]\n").await;
                                self.end_reasoning(id).await;
                                reasoning_ended = true;
                            }
                            _ => {
                                turn.stopped = Some("its reasoning kept repeating".into());
                                return Ok(turn);
                            }
                        }
                    }
                }
                if turn.content.len() > checked_content + 1_500 {
                    checked_content = turn.content.len();
                    if looping(&turn.content) {
                        turn.stopped = Some("its reply kept repeating".into());
                        return Ok(turn);
                    }
                }
            }
        }
        let mut ordered: Vec<(u64, WireCall)> = calls.into_iter().collect();
        ordered.sort_by_key(|(index, _)| *index);
        turn.calls = ordered
            .into_iter()
            .map(|(_, call)| call)
            .filter(|c| !c.name.is_empty())
            .collect();
        // Text held back as possible markup that turned out not to be a call.
        if turn.calls.is_empty()
            && recover_calls(&turn.content).is_none()
            && shown < turn.content.len()
        {
            ui.token(&turn.content[shown..]).await;
        }
        Ok(turn)
    }
}

/// Canonical text for history: trimmed, so re-sent turns stay byte-stable.
fn canonical_text(text: &str) -> String {
    text.trim().to_string()
}

pub fn system_prompt(agent: bool, cwd: &std::path::Path, limits: &str) -> String {
    if !agent {
        return "You are a helpful assistant running locally on the user's own computer through Consilium.".to_string();
    }
    format!(
        "You are an AI agent running locally on the user's own computer through Consilium, with tools that act on their files and shell.\n\n\
         Environment: {os}. Home folder: {home}. Working folder: {cwd}.\n{limits}\n\n\
         How to work:\n\
         - Look before you change anything: list, search and read first. Read a file before editing it.\n\
         - When a tool returns an error, read the error and change the call. Repeating the same call gets the same result.\n\
         - Commands that delete files, need administrator rights, push or discard git work, or touch disks are blocked. If one is truly needed, stop and ask the user, naming the exact command.\n\
         - When the work is done, answer briefly: what you did and what you found. Report only what the tools showed, and say plainly when something failed or was not checked.",
        os = std::env::consts::OS,
        home = super::tools::home().display(),
        cwd = cwd.display(),
    )
}

/// Builds the wire history from Consilium's text history: one system
/// message first (every system text merged, which Qwen3.8 requires), then
/// the conversation with trimmed text.
pub fn wire_from_history(system: &str, history: &[Message]) -> Vec<Value> {
    let mut system_text = system.to_string();
    let mut rest = Vec::new();
    for message in history {
        let role = message.role.to_ascii_lowercase();
        let text = canonical_text(&message.content);
        match role.as_str() {
            "system" | "developer" => {
                if !text.is_empty() {
                    system_text.push_str("\n\n");
                    system_text.push_str(&text);
                }
            }
            "assistant" => rest.push(json!({"role": "assistant", "content": text})),
            _ => rest.push(json!({"role": "user", "content": text})),
        }
    }
    let mut wire = vec![json!({"role": "system", "content": system_text})];
    wire.extend(rest);
    wire
}

/// Replaces the bodies of old tool results with a short note, keeping the
/// most recent ones. Returns how many were masked.
fn mask_old_results(wire: &mut [Value]) -> usize {
    let tool_indices: Vec<usize> = wire
        .iter()
        .enumerate()
        .filter(|(_, m)| m.get("role").and_then(Value::as_str) == Some("tool"))
        .map(|(i, _)| i)
        .collect();
    let mut masked = 0;
    for &index in tool_indices.iter().rev().skip(KEEP_RECENT_RESULTS) {
        let content = wire[index]
            .get("content")
            .and_then(Value::as_str)
            .unwrap_or("");
        if content.starts_with("[older tool output removed") {
            continue;
        }
        let note = format!("[older tool output removed to save context; it was {} characters. Run the tool again if you need it.]", content.len());
        wire[index]["content"] = json!(note);
        masked += 1;
    }
    masked
}

/// True when `current` completes a sequence of 2 to 4 calls repeated back
/// to back (A B A B, A B C A B C, ...).
fn in_cycle(history: &[String], current: &str) -> bool {
    let sequence: Vec<&str> = history
        .iter()
        .map(String::as_str)
        .chain(std::iter::once(current))
        .collect();
    let n = sequence.len();
    (2..=4).any(|period| {
        n >= period * 2 && sequence[n - period..] == sequence[n - 2 * period..n - period]
    })
}

fn estimate_tokens(wire: &[Value]) -> u64 {
    (wire.iter().map(|m| m.to_string().len()).sum::<usize>() as u64) / 3 + 2_000
}

fn announces_a_call(content: &str) -> bool {
    let tail: String = content
        .trim_end()
        .chars()
        .rev()
        .take(200)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    let lower = tail.to_ascii_lowercase();
    let intent = [
        "let me ",
        "i'll ",
        "i will ",
        "now i",
        "next, i",
        "i'm going to",
        "i am going to",
    ];
    let last_sentence = lower
        .trim_end_matches(['.', '!', ' ', '\n'])
        .rsplit(['.', '!', '\n'])
        .next()
        .unwrap_or("");
    (lower.ends_with(':')
        || lower.ends_with("...")
        || lower.ends_with('…')
        || intent.iter().any(|w| last_sentence.contains(w)))
        && !last_sentence.contains('?')
}

pub struct Outcome {
    /// The full wire history after this request, kept for the next one.
    pub wire: Vec<Value>,
    /// The text the user saw as the answer.
    pub answer: String,
}

/// Runs one user request to completion.
pub async fn run(
    session: &Session<'_>,
    mut wire: Vec<Value>,
    agent: bool,
    workspace: &mut Workspace,
    ui: &Ui,
) -> Result<Outcome, String> {
    let mut answer = String::new();
    let mut signatures: Vec<String> = Vec::new();
    let mut nudged = false;
    let mut retried_loop = false;
    let mut unknown_strikes = 0;
    let max_turns = if agent { session.profile.max_turns } else { 1 };
    let mut turn_index = 0;
    while turn_index < max_turns {
        turn_index += 1;
        if ui.cancel.is_cancelled() {
            break;
        }
        // Keep room for the reply: mask old tool output first.
        if session.context_tokens > 0 && estimate_tokens(&wire) > session.context_tokens * 8 / 10 {
            let masked = mask_old_results(&mut wire);
            if masked > 0 {
                ui.thought(&format!(
                    "\n[Consilium: context is nearly full; removed {masked} older tool outputs.]\n"
                ))
                .await;
            }
        }
        let mut body = session.request(&wire, agent);
        if retried_loop {
            // Second try after a loop: stronger repetition penalty.
            body["presence_penalty"] = json!(1.5);
        }
        let turn = session.stream_turn(&body, ui).await?;
        if ui.cancel.is_cancelled() {
            break;
        }
        if let Some(reason) = &turn.stopped {
            if !retried_loop {
                retried_loop = true;
                turn_index -= 1;
                ui.thought(&format!("\n[Consilium: stopped the model because {reason}; retrying once with a stronger repetition penalty.]\n")).await;
                ui.token("\n\n").await;
                continue; // the looping turn is dropped from history
            }
            let note = format!("\n\n(Stopped: the local model got stuck because {reason}. Try a higher effort level or rephrase.)");
            ui.token(&note).await;
            answer.push_str(&note);
            break;
        }
        if let Some((speed, cached)) = turn.stats() {
            ui.thought(&format!(
                "\n[{speed:.1} tok/s · {cached} prompt tokens reused from cache]\n"
            ))
            .await;
        }

        // Structured calls first, then calls written as text.
        let mut calls: Vec<(String, String, Result<Value, String>)> = Vec::new();
        let mut visible = turn.content.clone();
        if agent && !turn.calls.is_empty() {
            for (i, call) in turn.calls.iter().enumerate() {
                let id = if call.id.is_empty() {
                    format!("call_{turn_index}_{i}")
                } else {
                    call.id.clone()
                };
                let parsed = if call.arguments.trim().is_empty() {
                    Ok(json!({}))
                } else if !call.arguments.trim_end().ends_with(['}', ']'])
                    && turn.finish.as_deref() == Some("length")
                {
                    Err("The arguments were cut off by the output limit. Send a shorter call; split large file contents across several edits.".to_string())
                } else {
                    repair_json(&call.arguments).ok_or_else(|| {
                        format!("The arguments are not valid JSON: {}. Send a JSON object; use {{}} when the tool needs none.", call.arguments.chars().take(200).collect::<String>())
                    })
                };
                calls.push((id, call.name.clone(), parsed));
            }
        } else if agent {
            if let Some((recovered, before)) = recover_calls(&turn.content) {
                ui.thought(
                    "\n[Consilium: the model wrote its tool call as text; running it as a call.]\n",
                )
                .await;
                visible = before;
                for (i, call) in recovered.into_iter().enumerate() {
                    calls.push((
                        format!("call_{turn_index}_{i}"),
                        call.name,
                        Ok(call.arguments),
                    ));
                }
            }
        }
        answer.push_str(&canonical_text(&visible));

        if calls.is_empty() {
            let text = canonical_text(&visible);
            if agent && !nudged && announces_a_call(&text) {
                nudged = true;
                wire.push(json!({"role": "assistant", "content": text, "reasoning_content": canonical_text(&turn.reasoning)}));
                wire.push(json!({"role": "user", "content": "(Consilium) Your message says you will use a tool, but it contains no tool call. Make the call now, or give your final answer."}));
                ui.thought("\n[Consilium: the model announced a tool call without making one; nudging it.]\n").await;
                ui.token("\n\n").await;
                answer.push_str("\n\n");
                continue;
            }
            wire.push(json!({"role": "assistant", "content": text, "reasoning_content": canonical_text(&turn.reasoning)}));
            return Ok(Outcome { wire, answer });
        }

        // Record the assistant turn with canonical calls, then run them.
        let mut wire_calls = Vec::new();
        let mut prepared = Vec::new();
        for (id, name, parsed) in calls {
            let resolved = resolve_tool_name(&name, &TOOL_NAMES);
            let arguments = parsed.clone().unwrap_or(json!({}));
            wire_calls.push(json!({
                "id": id,
                "type": "function",
                "function": {"name": resolved.clone().unwrap_or(name.clone()), "arguments": canonical_json(&arguments)}
            }));
            prepared.push((id, name, resolved, parsed));
        }
        wire.push(json!({
            "role": "assistant",
            "content": canonical_text(&visible),
            "reasoning_content": canonical_text(&turn.reasoning),
            "tool_calls": wire_calls
        }));
        if !visible.trim().is_empty() {
            ui.token("\n\n").await;
            answer.push_str("\n\n");
        }

        for (id, written_name, resolved, parsed) in prepared {
            let (name, text) = match (resolved, parsed) {
                (Err(error), _) => {
                    unknown_strikes += 1;
                    ui.thought(&format!("\n▸ {written_name} (unknown tool)\n"))
                        .await;
                    (written_name, format!("Error: {error}"))
                }
                (Ok(name), Err(error)) => {
                    ui.thought(&format!("\n▸ {name} (bad arguments)\n")).await;
                    (name, format!("Error: {error}"))
                }
                (Ok(name), Ok(mut args)) => {
                    let schema = schema_for(&name).unwrap_or(json!({}));
                    coerce_to_schema(&mut args, &schema);
                    let missing = missing_required(&args, &schema);
                    let signature = format!("{name}{}", canonical_json(&args));
                    let repeats = signatures.iter().filter(|s| **s == signature).count();
                    let cycle = in_cycle(&signatures, &signature);
                    signatures.push(signature);
                    ui.thought(&format!("\n▸ {name} · {}\n", describe(&name, &args)))
                        .await;
                    if !missing.is_empty() {
                        (name, format!("Error: missing required parameter{} {}. Send the call again with {}.", if missing.len() == 1 { "" } else { "s" }, missing.join(", "), if missing.len() == 1 { "it" } else { "them" }))
                    } else if repeats + 1 >= IDENTICAL_CALL_LIMIT {
                        (name, format!("Not run: this exact call was already made {repeats} times and its result will not change. Use what it returned, or try a different approach."))
                    } else if cycle {
                        (name, "Not run: the last calls repeat in a cycle without progress. Step back, say what is blocking you, and try a different approach.".to_string())
                    } else {
                        let outcome = workspace.run(&name, &args, &ui.cancel).await;
                        let prefix = if outcome.error
                            && !outcome.text.starts_with("Not run")
                            && !outcome.text.starts_with("exit code")
                        {
                            "Error: "
                        } else {
                            ""
                        };
                        (name, format!("{prefix}{}", outcome.text))
                    }
                }
            };
            let preview: String = text.chars().take(RESULT_PREVIEW).collect();
            let more = if text.chars().count() > RESULT_PREVIEW {
                " …"
            } else {
                ""
            };
            ui.thought(&format!("  ⎿ {}{more}\n", preview.replace('\n', "\n    ")))
                .await;
            wire.push(json!({"role": "tool", "tool_call_id": id, "name": name, "content": canonical_text(&text)}));
        }
        if unknown_strikes >= 3 {
            let note = "\n\n(Stopped: the model kept calling tools that do not exist.)";
            ui.token(note).await;
            answer.push_str(note);
            return Ok(Outcome { wire, answer });
        }
    }
    if turn_index >= max_turns && agent {
        let note = format!("\n\n(Stopped after {max_turns} tool turns, this model's limit for one request. Send \"continue\" to keep going.)");
        ui.token(&note).await;
        answer.push_str(&note);
    }
    Ok(Outcome { wire, answer })
}

/// Qwen4's own encoder strips history text; Qwen3.8 drops a merged system
/// prompt that is not first. Both rules are already met by construction;
/// this check guards against regressions in tests.
pub fn history_is_canonical(wire: &[Value], family: Family) -> bool {
    let first_is_system = wire
        .first()
        .and_then(|m| m.get("role"))
        .and_then(Value::as_str)
        == Some("system");
    let single_system = wire
        .iter()
        .filter(|m| m.get("role").and_then(Value::as_str) == Some("system"))
        .count()
        == 1;
    let trimmed = wire
        .iter()
        .filter_map(|m| m.get("content").and_then(Value::as_str))
        .all(|c| c.trim() == c);
    first_is_system
        && single_system
        && trimmed
        && (family != Family::Qwen38
            || wire
                .iter()
                .any(|m| m.get("role").and_then(Value::as_str) == Some("user")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_loops_but_not_normal_text() {
        let looped = "I'm going to run the command now. ".repeat(300);
        assert!(looping(&looped));
        let tokens = "专门".repeat(2_000);
        assert!(looping(&tokens));
        let normal: String = (0..400)
            .map(|i| format!("Sentence number {i} says something new. "))
            .collect();
        assert!(!looping(&normal));
    }

    #[test]
    fn holds_back_possible_markup() {
        assert_eq!(safe_prefix("Hello <tool_call>{"), 6);
        assert_eq!(safe_prefix("Hello <too"), 6);
        assert_eq!(safe_prefix("a < b and c"), 11);
        assert_eq!(safe_prefix("x <function=bash>"), 2);
    }

    #[test]
    fn merges_system_text_and_trims_history() {
        let history = vec![
            Message {
                role: "system".into(),
                content: " Be brief. ".into(),
            },
            Message {
                role: "user".into(),
                content: "hi\n".into(),
            },
            Message {
                role: "assistant".into(),
                content: " hello ".into(),
            },
            Message {
                role: "user".into(),
                content: "list files".into(),
            },
        ];
        let wire = wire_from_history("BASE", &history);
        assert_eq!(wire[0]["content"], json!("BASE\n\nBe brief."));
        assert_eq!(wire.len(), 4);
        assert!(history_is_canonical(&wire, Family::Qwen38));
    }

    #[test]
    fn masks_only_old_results() {
        let mut wire: Vec<Value> = (0..10)
            .map(|i| json!({"role": "tool", "tool_call_id": i, "content": "x".repeat(100)}))
            .collect();
        assert_eq!(mask_old_results(&mut wire), 4);
        assert!(wire[0]["content"]
            .as_str()
            .unwrap()
            .starts_with("[older tool output removed"));
        assert_eq!(wire[9]["content"], json!("x".repeat(100)));
        assert_eq!(mask_old_results(&mut wire), 0);
    }

    #[test]
    fn finds_short_cycles() {
        let h = |items: &[&str]| items.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert!(in_cycle(&h(&["a", "b", "a"]), "b"));
        assert!(in_cycle(&h(&["a", "b", "c", "a", "b"]), "c"));
        assert!(!in_cycle(&h(&["a", "b", "c"]), "a"));
        assert!(!in_cycle(&h(&["a"]), "a")); // identical calls are counted separately
    }

    #[test]
    fn notices_announced_calls() {
        assert!(announces_a_call("Let me check the config file:"));
        assert!(announces_a_call("I'll run the tests now."));
        assert!(!announces_a_call(
            "The tests pass. All three files were updated."
        ));
        assert!(!announces_a_call("Should I run the tests?"));
    }
}
