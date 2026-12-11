//! Per-model behaviour for local mode, kept as data.
//!
//! The values come from the models' cards and chat templates, llama.cpp's
//! issue tracker and published community measurements.

use serde_json::{json, Map, Value};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Family {
    /// Qwen4-35B-A3B and other Qwen 4 checkpoints (hybrid MoE).
    Qwen4,
    /// Qwen3.8-27B (dense, hybrid attention).
    Qwen38,
    /// Thinking Machines' Inkling 2 Mini.
    Inkling,
    Gemma,
    Generic,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Sampling {
    pub temperature: f64,
    pub top_p: f64,
    pub top_k: i64,
    pub min_p: f64,
    pub presence_penalty: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Effort {
    /// The chat template's own level name.
    pub level: &'static str,
    /// Reasoning tokens before the engine closes the think block. `None`
    /// leaves reasoning unbounded (Inkling: the maintainers advise against
    /// the budget sampler and recommend native effort levels instead).
    pub budget: Option<u32>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ModelProfile {
    pub family: Family,
    pub label: &'static str,
    /// Consilium effort ids (`low`, `medium`, `high`, `max`) mapped to the
    /// template's levels. Empty for models without reasoning effort.
    pub efforts: [(&'static str, Effort); 4],
    pub has_efforts: bool,
    /// Sampling for chat turns and for tool-loop turns.
    pub chat_sampling: Option<Sampling>,
    pub agent_sampling: Option<Sampling>,
    /// Output cap for one model turn.
    pub max_output_tokens: u32,
    /// Tool-loop turns before the harness stops the task.
    pub max_turns: u32,
    /// Default context length for a server Consilium starts.
    pub context: u32,
}

impl ModelProfile {
    pub fn effort(&self, consilium_effort: Option<&str>) -> Option<Effort> {
        if !self.has_efforts {
            return None;
        }
        let wanted = consilium_effort.unwrap_or("medium");
        self.efforts
            .iter()
            .find(|(id, _)| *id == wanted)
            .or_else(|| self.efforts.iter().find(|(id, _)| *id == "medium"))
            .map(|(_, effort)| *effort)
    }

    /// Adds sampling and reasoning fields to a chat-completions request.
    /// `levels` are the reasoning levels the engine reports for the loaded
    /// model (`/v1/engine`, or `/props` from llama.cpp's server), so a
    /// level the chat template rejects with an HTTP 400 is never sent.
    pub fn apply(
        &self,
        body: &mut Map<String, Value>,
        agent: bool,
        effort: Option<&str>,
        levels: &[String],
    ) {
        let sampling = if agent {
            self.agent_sampling
        } else {
            self.chat_sampling
        };
        if let Some(s) = sampling {
            body.insert("temperature".into(), json!(s.temperature));
            body.insert("top_p".into(), json!(s.top_p));
            body.insert("top_k".into(), json!(s.top_k));
            body.insert("min_p".into(), json!(s.min_p));
            body.insert("presence_penalty".into(), json!(s.presence_penalty));
        }
        body.insert("max_tokens".into(), json!(self.max_output_tokens));
        if let Some(effort) = self.effort(effort) {
            if let Some(level) = pick_level(effort.level, levels) {
                body.insert("reasoning_effort".into(), json!(level));
            }
            if let Some(budget) = effort.budget {
                body.insert("reasoning_budget_tokens".into(), json!(budget));
            }
        }
    }
}

/// The wanted level when the template accepts it; otherwise the closest
/// lower level it does accept. With no level list, the wanted level.
fn pick_level(wanted: &str, levels: &[String]) -> Option<String> {
    if levels.is_empty() || levels.iter().any(|level| level == wanted) {
        return Some(wanted.to_string());
    }
    const ORDER: [&str; 7] = ["minimal", "low", "medium", "high", "xhigh", "max", "ultra"];
    let rank = |name: &str| ORDER.iter().position(|o| *o == name);
    let target = rank(wanted)?;
    levels
        .iter()
        .filter_map(|level| rank(level).map(|r| (r, level)))
        .filter(|(r, _)| *r <= target)
        .max_by_key(|(r, _)| *r)
        .or_else(|| {
            levels
                .iter()
                .filter_map(|level| rank(level).map(|r| (r, level)))
                .min_by_key(|(r, _)| *r)
        })
        .map(|(_, level)| level.clone())
}

const QWEN_THINKING: Sampling = Sampling {
    temperature: 1.0,
    top_p: 0.95,
    top_k: 20,
    min_p: 0.0,
    presence_penalty: 0.0,
};

pub fn profile_for(model_id: &str) -> ModelProfile {
    let id = model_id.to_ascii_lowercase().replace(['_', ' '], "-");
    let has = |needle: &str| id.contains(needle);
    if has("qwen4") || has("qwen-4") {
        // Model card sampling. Presence 1.5 plus a reasoning budget fixed the
        // "I'm going to run the command now" narration loop in tool sessions
        // (Qwen4 HF discussion #123). Effort `off` is never used: Qwen4 then
        // often ignores earlier turns (#121). Low effort with a ~3K budget is
        // the community's measured sweet spot; 6K for harder steps.
        ModelProfile {
            family: Family::Qwen4,
            label: "Qwen 4",
            efforts: [
                (
                    "low",
                    Effort {
                        level: "low",
                        budget: Some(1024),
                    },
                ),
                (
                    "medium",
                    Effort {
                        level: "low",
                        budget: Some(3072),
                    },
                ),
                (
                    "high",
                    Effort {
                        level: "high",
                        budget: Some(8192),
                    },
                ),
                (
                    "max",
                    Effort {
                        level: "xhigh",
                        budget: None,
                    },
                ),
            ],
            has_efforts: true,
            chat_sampling: Some(QWEN_THINKING),
            agent_sampling: Some(Sampling {
                presence_penalty: 1.5,
                ..QWEN_THINKING
            }),
            max_output_tokens: 32_768,
            max_turns: 60,
            context: 65_536,
        }
    } else if has("qwen3.8") || has("qwen3-8-") || has("qwen-3.8") || has("arete") {
        // Qwen3.8's template accepts xhigh, medium and low only, and raises
        // on `high`. Arete-27B is a Qwen3.8-27B fine-tune and shares it.
        ModelProfile {
            family: Family::Qwen38,
            label: "Qwen 3.8",
            efforts: [
                (
                    "low",
                    Effort {
                        level: "low",
                        budget: Some(1024),
                    },
                ),
                (
                    "medium",
                    Effort {
                        level: "low",
                        budget: Some(3072),
                    },
                ),
                (
                    "high",
                    Effort {
                        level: "medium",
                        budget: Some(8192),
                    },
                ),
                (
                    "max",
                    Effort {
                        level: "xhigh",
                        budget: None,
                    },
                ),
            ],
            has_efforts: true,
            chat_sampling: Some(QWEN_THINKING),
            agent_sampling: Some(Sampling {
                presence_penalty: 1.5,
                ..QWEN_THINKING
            }),
            max_output_tokens: 32_768,
            max_turns: 60,
            context: 32_768,
        }
    } else if has("inkling") {
        // Generation config: temperature 1, top-p 1, top-k 0, min-p 0, and
        // never greedy (loops on 111 of 300 prompts at temperature 0). The
        // card asks for output and turn limits.
        let sampling = Sampling {
            temperature: 1.0,
            top_p: 1.0,
            top_k: 0,
            min_p: 0.0,
            presence_penalty: 0.0,
        };
        ModelProfile {
            family: Family::Inkling,
            label: "Inkling 2 Mini",
            efforts: [
                (
                    "low",
                    Effort {
                        level: "low",
                        budget: None,
                    },
                ),
                (
                    "medium",
                    Effort {
                        level: "low",
                        budget: None,
                    },
                ),
                (
                    "high",
                    Effort {
                        level: "medium",
                        budget: None,
                    },
                ),
                (
                    "max",
                    Effort {
                        level: "high",
                        budget: None,
                    },
                ),
            ],
            has_efforts: true,
            chat_sampling: Some(sampling),
            agent_sampling: Some(sampling),
            max_output_tokens: 16_384,
            max_turns: 40,
            context: 65_536,
        }
    } else if has("gemma") {
        let sampling = Sampling {
            temperature: 1.0,
            top_p: 0.95,
            top_k: 64,
            min_p: 0.0,
            presence_penalty: 0.0,
        };
        ModelProfile {
            family: Family::Gemma,
            label: "Gemma",
            efforts: GENERIC_EFFORTS,
            has_efforts: false,
            chat_sampling: Some(sampling),
            agent_sampling: Some(sampling),
            max_output_tokens: 8_192,
            max_turns: 30,
            context: 32_768,
        }
    } else {
        ModelProfile {
            family: Family::Generic,
            label: "Local model",
            efforts: GENERIC_EFFORTS,
            has_efforts: false,
            chat_sampling: None,
            agent_sampling: None,
            max_output_tokens: 8_192,
            max_turns: 30,
            context: 16_384,
        }
    }
}

const GENERIC_EFFORTS: [(&str, Effort); 4] = [
    (
        "low",
        Effort {
            level: "low",
            budget: None,
        },
    ),
    (
        "medium",
        Effort {
            level: "medium",
            budget: None,
        },
    ),
    (
        "high",
        Effort {
            level: "high",
            budget: None,
        },
    ),
    (
        "max",
        Effort {
            level: "high",
            budget: None,
        },
    ),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn families_follow_the_model_name() {
        assert_eq!(profile_for("Qwen4-35B-A3B-UD-Q4_K_M").family, Family::Qwen4);
        assert_eq!(
            profile_for("unsloth/Qwen3.8-27B-GGUF").family,
            Family::Qwen38
        );
        assert_eq!(
            profile_for("Inkling-2-Mini-UD-Q4_K_XL").family,
            Family::Inkling
        );
        assert_eq!(profile_for("gemma-4-E4B-it-Q4_K_M").family, Family::Gemma);
        assert_eq!(profile_for("mistral-small").family, Family::Generic);
    }

    #[test]
    fn levels_the_template_rejects_are_never_sent() {
        let qwen38 = ["xhigh", "medium", "low"].map(String::from);
        assert_eq!(pick_level("high", &qwen38).as_deref(), Some("medium"));
        assert_eq!(pick_level("low", &qwen38).as_deref(), Some("low"));
        let qwen4 = ["xhigh", "high", "low", "off"].map(String::from);
        assert_eq!(pick_level("medium", &qwen4).as_deref(), Some("low"));
        assert_eq!(pick_level("high", &[]).as_deref(), Some("high"));
    }

    #[test]
    fn qwen4_agent_turns_get_the_loop_fix() {
        let mut body = Map::new();
        profile_for("Qwen4-35B-A3B").apply(&mut body, true, None, &[]);
        assert_eq!(body["presence_penalty"], json!(1.5));
        assert_eq!(body["reasoning_effort"], json!("low"));
        assert_eq!(body["reasoning_budget_tokens"], json!(3072));
    }

    #[test]
    fn inkling_never_gets_a_budget() {
        let mut body = Map::new();
        profile_for("Inkling-2-Mini").apply(&mut body, true, Some("max"), &[]);
        assert!(!body.contains_key("reasoning_budget_tokens"));
        assert_eq!(body["reasoning_effort"], json!("high"));
        assert_eq!(body["temperature"], json!(1.0));
    }
}
