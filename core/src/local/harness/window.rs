//! Admission is independent of generation. Count only when space gets tight,
//! and check the byte and message limits before sending anything to the worker.

use super::{Family, History, LocalActivity, RequestUi, Session};
use crate::local::context::bytes;
use serde::{de::DeserializeOwned, Deserialize};
use serde_json::{json, Value};
use std::time::Duration;

const TOO_LARGE: &str = "The current request and preserved instructions do not fit this model's context. Shorten the input or select a larger window. No instructions were dropped.";

impl Session<'_> {
    async fn counter<T: DeserializeOwned>(
        &self,
        path: &str,
        body: &Value,
        max_bytes: usize,
    ) -> Result<T, String> {
        let mut response = self
            .client
            .post(format!("{}/{path}", self.base_url))
            .json(body)
            .timeout(Duration::from_secs(45))
            .send()
            .await
            .map_err(|_| "Could not reach the local token counter.")?;
        if !response.status().is_success() {
            return Err(format!(
                "The local engine could not count this input ({}).",
                response.status()
            ));
        }
        let mut data = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| "The token count was interrupted.")?
        {
            if data.len() + chunk.len() > max_bytes {
                return Err("The token count exceeded its reply limit.".into());
            }
            data.extend_from_slice(&chunk);
        }
        serde_json::from_slice(&data)
            .map_err(|_| "Invalid response from local token counter.".into())
    }

    async fn count(&self, body: &Value) -> Result<u64, String> {
        #[derive(Deserialize)]
        struct Count {
            prompt_tokens: u64,
        }
        let n = if self.info.basalt {
            // Use the pack's own chat dialect, including tools and effort.
            // Avoid allocating one JSON Value per returned token.
            #[derive(Deserialize)]
            struct Template {
                prompt: String,
            }
            #[derive(Deserialize)]
            struct Ids {
                tokens: Vec<serde::de::IgnoredAny>,
            }
            let bytes = body.to_string().len();
            let bound = bytes.saturating_mul(8).saturating_add(1024 * 1024);
            let text: Template = self.counter("apply-template", body, bound).await?;
            let bound = text.prompt.len().saturating_mul(12).saturating_add(1024);
            let ids: Ids = self
                .counter("tokenize", &json!({"content":text.prompt}), bound)
                .await?;
            ids.tokens.len() as u64
        } else {
            self.counter::<Count>("v1/chat/count_tokens", body, 1024)
                .await?
                .prompt_tokens
        };
        if n == 0 {
            return Err("Invalid local prompt token count.".into());
        }
        Ok(n)
    }

    pub(super) async fn prepare(
        &self,
        history: &mut History,
        tools: bool,
        window: u64,
        ui: &RequestUi,
    ) -> Result<Value, String> {
        ui.report(LocalActivity::Preflight { window });
        let native = self.info.program_key.is_some();
        let max_rows = if native { 1024 } else { usize::MAX };
        let max_bytes = self.info.request_bytes.unwrap_or(usize::MAX);
        let mut body = self.request(&[], tools);
        ui.tuning.apply(&mut body, native);
        if tools {
            use crate::local::AccessMode;
            let mode = ui.access.as_ref().map(|a| a.settings().mode);
            let calculator = history.select_calculator();
            body["tools"].as_array_mut().unwrap().retain(|tool| {
                tool["function"]["name"].as_str().is_some_and(|name| {
                    (mode != Some(AccessMode::Inspect) || !super::effectful(name))
                        && (name != "calculate" || calculator)
                })
            });
        }
        if native {
            body["context_tokens"] = json!(window);
        }
        let overhead = body.to_string().len();
        let max_output = window.min(u64::from(self.profile.max_output_tokens));
        let reserve = (window / 4).min(max_output).min(
            body["reasoning_budget_tokens"]
                .as_u64()
                .unwrap_or(3072)
                .saturating_add(1024),
        );
        let mut last = None;
        let mut last_rows = 0;
        let mut before = None;
        for pass in 0..=2 {
            let mut messages = history.messages();
            // Qwen3 treats a literal closing thought tag in quoted prose as a
            // delimiter only when the separate reasoning field is absent.
            if native && matches!(self.profile.family, Family::Qwen3 | Family::Qwen38) {
                for message in &mut messages {
                    if message["role"] == "assistant" && message["reasoning_content"].is_null() {
                        message["reasoning_content"] = json!("");
                    }
                }
            }
            let size = bytes(&messages);
            let start = *before.get_or_insert(size);
            let rows = messages.len();
            if let Some(before_bytes) = last {
                ui.report(if before_bytes == size && last_rows == rows {
                    LocalActivity::Unchanged { before_bytes }
                } else {
                    LocalActivity::Compacted {
                        before_bytes,
                        after_bytes: size,
                    }
                });
            }
            let approx = history.estimate(&messages, overhead);
            if native && self.info.hot_prefixes {
                if let Some(id) = &history.response {
                    body["previous_response_id"] = json!(id);
                } else {
                    body.as_object_mut().unwrap().remove("previous_response_id");
                }
            }
            body["messages"] = Value::Array(messages);
            let transport = rows <= max_rows && body.to_string().len() <= max_bytes;
            // Basalt fits generation to its tokenizer automatically. Ask it
            // first if the byte estimate could trigger compaction or refusal.
            // Frost needs an explicit number of positions to reserve.
            let measure = transport
                && if self.info.basalt {
                    pass != 0 || approx.saturating_mul(2).saturating_add(reserve) >= window
                } else {
                    self.info.count_tokens
                        && (pass != 0
                            || approx.saturating_mul(2).saturating_add(max_output) >= window
                            || (size + overhead) as u64 >= window.saturating_sub(max_output))
                };
            let input = if measure {
                let prompt = self.count(&body).await?;
                ui.report(LocalActivity::Measured { prompt });
                prompt
            } else {
                approx
            };
            let available = window.saturating_sub(input);
            if transport && (available >= reserve || pass == 2 || last == Some(size)) {
                let output = available.min(max_output);
                if output == 0 {
                    return Err(TOO_LARGE.into());
                }
                // With --fit-max-tokens the worker settles this against
                // the actual template and tokenizer. A conservative byte
                // estimate must never shorten a Basalt reply.
                body["max_tokens"] = json!(if self.info.basalt { max_output } else { output });
                if let Some(budget) = body["reasoning_budget_tokens"].as_u64() {
                    // A forced close costs one choice. Preserve a visible
                    // answer even when the requested reasoning won't fit.
                    body["reasoning_budget_tokens"] =
                        json!(budget.min(output.saturating_sub((output / 4).clamp(2, 512))));
                }
                if start != size && !ui.monitored() {
                    let qualifier = if measure { "" } else { "~" };
                    ui.thought(&format!("\n[Consilium · compacted {start} → {size} message bytes · {qualifier}{input}/{window} input tokens · {output} available for reply]\n")).await;
                }
                return Ok(body);
            }
            if pass == 2 || last == Some(size) {
                return Err(TOO_LARGE.into());
            }
            let target_tokens = window.saturating_sub(reserve).saturating_sub(window / 8);
            let goal = ((size as u128 * target_tokens as u128) / u128::from(input.max(1)))
                .min(max_bytes.saturating_sub(overhead + 256) as u128)
                .min((size * 7 / 8) as u128) as usize;
            let slice = body["messages"].as_array().unwrap();
            ui.report(LocalActivity::Compacting { before_bytes: size });
            history.compact(slice, if pass == 0 { goal } else { goal / 2 }, max_rows);
            last = Some(size);
            last_rows = rows;
        }
        unreachable!()
    }
}
