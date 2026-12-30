//! Per-model behaviour for local mode, kept as data.
//!
//! Values come from the model cards, chat templates, llama.cpp issues and
//! published community measurements.

use serde_json::{json, Map, Value};

/// Explicit choices in an open local session. None leaves each model's
/// chat, tool and reasoning presets intact.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LocalTuning {
    pub temperature_hundredths: Option<u16>,
    pub top_p_hundredths: Option<u16>,
    pub top_k: Option<u16>,
    pub placement: Placement,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Placement {
    #[default]
    Auto,
    MapExperts,
    WithoutAmd,
}

impl LocalTuning {
    pub(super) fn apply(&self, body: &mut Value, native: bool) {
        if let Some(n) = self.temperature_hundredths {
            body["temperature"] = json!(f64::from(n) / 100.0);
        }
        if let Some(n) = self.top_p_hundredths {
            body["top_p"] = json!(f64::from(n) / 100.0);
        }
        if let Some(n) = self.top_k {
            body["top_k"] = json!(n);
        }
        // Zero disables top-k in Basalt. Draconitic uses the full
        // vocabulary when the field is absent and rejects an empty set.
        if native && body.get("top_k").and_then(Value::as_u64) == Some(0) {
            body.as_object_mut().unwrap().remove("top_k");
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Family {
    /// Qwen4-35B-A3B and other Qwen 4 checkpoints (hybrid MoE).
    Qwen4,
    /// Dense Qwen3 with a binary thinking switch.
    Qwen3,
    /// Qwen3.8-27B (dense, hybrid attention).
    Qwen38,
    /// Thinking Machines' Inkling 2 Mini.
    Inkling,
    Gemma,
    Glimmer,
    MiniCpm,
    Mistral,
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
    /// Explicit override. By default each request can use all remaining context.
    pub max_output_tokens: u32,
    /// Runaway action guard, shared by all models and configurable.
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

    /// Shared by the settings preview and each request. None leaves
    /// sampling to the engine.
    pub fn sampling(&self, agent: bool, effort: Option<&str>) -> Option<Sampling> {
        let level = self.effort(effort);
        if matches!(self.family, Family::Qwen3 | Family::Qwen38)
            && level.is_some_and(|e| e.level == "off")
        {
            Some(Sampling {
                temperature: if agent { 0.2 } else { 0.7 },
                top_p: 0.8,
                ..QWEN_THINKING
            })
        } else if agent {
            self.agent_sampling
        } else {
            self.chat_sampling
        }
    }

    /// Adds sampling and reasoning fields to a chat-completions request.
    /// `levels` are the reasoning levels the engine reports for the loaded
    /// model (`/v1/engine`, or `/props` for external servers), so a
    /// level the chat template rejects with an HTTP 400 is never sent.
    pub fn apply(
        &self,
        body: &mut Map<String, Value>,
        agent: bool,
        effort: Option<&str>,
        levels: &[String],
    ) {
        if let Some(s) = self.sampling(agent, effort) {
            body.insert("temperature".into(), json!(s.temperature));
            body.insert("top_p".into(), json!(s.top_p));
            body.insert("top_k".into(), json!(s.top_k));
            body.insert("min_p".into(), json!(s.min_p));
            body.insert("presence_penalty".into(), json!(s.presence_penalty));
        }
        // The harness fills the remaining window after token counting.
        if self.max_output_tokens != u32::MAX {
            body.insert("max_tokens".into(), json!(self.max_output_tokens));
        }
        if let Some(effort) = self.effort(effort) {
            if let Some(level) = pick_level(effort.level, levels) {
                if self.family == Family::Glimmer {
                    body.insert(
                        "chat_template_kwargs".into(),
                        json!({"reasoning_effort":level}),
                    );
                } else {
                    body.insert("reasoning_effort".into(), json!(level));
                }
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
    // The Basalt endpoint advertises its thinking switch as "none".
    if wanted == "off" && levels.iter().any(|level| level == "none") {
        return Some("none".into());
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
    // A smaller generation budget is a user preference, never a limit
    // inferred from model size. Keep the autonomous tool-loop guard separate.
    let configured = |key: &str| {
        std::env::var(key)
            .ok()
            .and_then(|v| v.parse::<u32>().ok())
            .filter(|&n| n > 0)
    };
    let max_output_tokens = configured("CONSILIUM_LOCAL_MAX_OUTPUT").unwrap_or(u32::MAX);
    let max_turns = configured("CONSILIUM_LOCAL_MAX_TURNS").unwrap_or(60);
    let id = model_id.to_ascii_lowercase().replace(['_', ' '], "-");
    let has = |needle: &str| id.contains(needle);
    if id == "nemochonk" || has("mistral-5-") {
        ModelProfile {
            family: Family::Mistral,
            label: "Mistral 5",
            efforts: [
                (
                    "low",
                    Effort {
                        level: "low",
                        budget: Some(96),
                    },
                ),
                (
                    "medium",
                    Effort {
                        level: "high",
                        budget: Some(256),
                    },
                ),
                (
                    "high",
                    Effort {
                        level: "high",
                        budget: Some(512),
                    },
                ),
                (
                    "max",
                    Effort {
                        level: "max",
                        budget: None,
                    },
                ),
            ],
            has_efforts: true,
            chat_sampling: Some(Sampling {
                temperature: 0.3,
                top_p: 0.95,
                top_k: 40,
                min_p: 0.,
                presence_penalty: 0.,
            }),
            agent_sampling: None,
            max_output_tokens,
            max_turns,
            context: 65_536,
        }
    } else if has("qwen4") || has("qwen-4") {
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
            max_output_tokens,
            max_turns,
            context: 65_536,
        }
    } else if id == "qwen38" {
        // Native Qwen3.8 can disable thinking. Its enabled levels are
        // different from Qwen3.5 even though both use qwen35 tensors.
        let mut native = profile_for("qwen35");
        native.family = Family::Qwen38;
        native.label = "Qwen 3.8";
        for ((_, effort), level) in native
            .efforts
            .iter_mut()
            .zip(["off", "low", "medium", "xhigh"])
        {
            effort.level = level;
        }
        native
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
            max_output_tokens,
            max_turns,
            context: 32_768,
        }
    } else if matches!(id.as_str(), "qwen3" | "qwen35") || has("qwen3-8b") || has("qwen-3-8b") {
        // Qwen3-8B supports thinking on/off, without Qwen4's intermediate levels.
        let thinking = Some(Sampling {
            temperature: 0.6,
            ..QWEN_THINKING
        });
        ModelProfile {
            family: Family::Qwen3,
            label: if id == "qwen35" { "Qwen 3.5" } else { "Qwen 3" },
            efforts: [
                (
                    "low",
                    Effort {
                        level: "off",
                        budget: None,
                    },
                ),
                (
                    "medium",
                    Effort {
                        level: "high",
                        budget: Some(1536),
                    },
                ),
                (
                    "high",
                    Effort {
                        level: "high",
                        budget: Some(4096),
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
            chat_sampling: thinking,
            agent_sampling: thinking,
            max_output_tokens,
            max_turns,
            context: 16_384,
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
                        level: "minimal",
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
                        level: "max",
                        budget: None,
                    },
                ),
            ],
            has_efforts: true,
            chat_sampling: Some(sampling),
            agent_sampling: Some(Sampling {
                temperature: 0.6,
                ..sampling
            }),
            max_output_tokens,
            max_turns,
            context: 65_536,
        }
    } else if has("muse-glimmer") || has("museglimmer") {
        let mut efforts = GENERIC_EFFORTS;
        efforts[3].1.level = "xhigh";
        let sampling = Sampling {
            top_k: 64,
            ..QWEN_THINKING
        };
        ModelProfile {
            family: Family::Glimmer,
            label: "Muse Glimmer 1.5",
            efforts,
            has_efforts: true,
            chat_sampling: Some(sampling),
            agent_sampling: Some(sampling),
            max_output_tokens,
            max_turns,
            context: 65_536,
        }
    } else if has("minicpm5") {
        let sampling = Sampling {
            temperature: 0.7,
            top_p: 0.85,
            top_k: 0,
            ..QWEN_THINKING
        };
        ModelProfile {
            family: Family::MiniCpm,
            label: "MiniCPM 5",
            efforts: if id == "minicpm5-moe" {
                profile_for("qwen3").efforts
            } else {
                GENERIC_EFFORTS
            },
            has_efforts: id == "minicpm5-moe",
            chat_sampling: Some(sampling),
            agent_sampling: Some(sampling),
            max_output_tokens,
            max_turns,
            context: 32_768,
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
            efforts: if id == "gemma4" {
                profile_for("qwen3").efforts
            } else {
                GENERIC_EFFORTS
            },
            has_efforts: id == "gemma4",
            chat_sampling: Some(sampling),
            agent_sampling: Some(sampling),
            max_output_tokens,
            max_turns,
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
            max_output_tokens,
            max_turns,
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
    #[test]
    fn draconitic_templates_choose_only_the_levels_they_accept() {
        for (id, levels) in [
            ("qwen35", ["off", "high", "high", "high"]),
            ("qwen38", ["off", "low", "medium", "xhigh"]),
        ] {
            let profile = super::profile_for(id);
            assert_eq!(profile.efforts.map(|(_, e)| e.level), levels);
            assert_eq!(profile.context, 16_384);
        }
    }

    use super::*;

    #[test]
    fn frost_chat_profiles_use_publisher_sampling() {
        for ext in ["gguf", "basalt"] {
            let p = profile_for(&format!("Muse-Glimmer-1.5-30B-Unbound.{ext}"));
            let mut body = Map::new();
            p.apply(&mut body, false, Some("max"), &[]);
            assert_eq!(body["top_k"], 64);
            assert_eq!(body["chat_template_kwargs"]["reasoning_effort"], "xhigh");
            assert!(!body.contains_key("reasoning_budget_tokens"));
        }
        let p = profile_for("MiniCPM5-15B-A2.5B-Unbound-Q4_K_M.gguf");
        assert_eq!(p.chat_sampling.unwrap().top_p, 0.85);
        assert!(!p.has_efforts);
    }

    #[test]
    fn disabling_top_k_respects_the_selected_engine_after_overrides() {
        for (native, expected) in [(false, Some(0)), (true, None)] {
            for (default, explicit) in [(0, None), (20, Some(0)), (0, Some(40))] {
                let mut body = json!({"top_k":default,"top_p":0.95});
                LocalTuning {
                    top_k: explicit,
                    ..Default::default()
                }
                .apply(&mut body, native);
                let wanted = if explicit == Some(40) {
                    Some(40)
                } else {
                    expected
                };
                assert_eq!(body.get("top_k").and_then(Value::as_u64), wanted);
                assert_eq!(body["top_p"], 0.95);
            }
        }
    }

    #[test]
    fn sampling_preview_tracks_reasoning_and_agent_settings() {
        let p = profile_for("qwen38");
        assert_eq!(p.sampling(false, Some("low")).unwrap().temperature, 0.7);
        assert_eq!(p.sampling(true, Some("low")).unwrap().temperature, 0.2);
        assert_eq!(p.sampling(true, Some("max")).unwrap().temperature, 0.6);
        assert!(profile_for("nemochonk").sampling(true, None).is_none());
        for name in [
            "qwen38",
            "muse-glimmer",
            "inkling2_loop",
            "gemma4",
            "minicpm5_moe",
            "qwen4",
            "nemochonk",
        ] {
            let p = profile_for(name);
            for (id, _) in p.efforts {
                for tools in [true, false] {
                    let s = p.sampling(tools, Some(id));
                    let mut body = Map::new();
                    p.apply(&mut body, tools, Some(id), &[]);
                    assert_eq!(
                        body.get("temperature").and_then(Value::as_f64),
                        s.map(|x| x.temperature)
                    );
                    assert_eq!(
                        body.get("top_k").and_then(Value::as_i64),
                        s.map(|x| x.top_k)
                    );
                    assert_eq!(
                        body.get("top_p").and_then(Value::as_f64),
                        s.map(|x| x.top_p)
                    );
                }
            }
        }
    }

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
        let basalt = ["max", "none"].map(String::from);
        assert_eq!(pick_level("off", &basalt).as_deref(), Some("none"));
        assert_eq!(pick_level("high", &basalt).as_deref(), Some("max"));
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
        assert_eq!(body["reasoning_effort"], json!("max"));
        assert_eq!(body["temperature"], json!(0.6));
        profile_for("Inkling-2-Mini").apply(&mut body, false, Some("max"), &[]);
        assert_eq!(body["temperature"], json!(1.0));
        assert_eq!(body["reasoning_effort"], "max");
        for (levels, expected) in [
            (vec!["high", "max"], "max"),
            (vec!["high", "xhigh"], "xhigh"),
            (vec!["high", "medium"], "high"),
        ] {
            let levels = levels.into_iter().map(String::from).collect::<Vec<_>>();
            profile_for("inkling2").apply(&mut body, false, Some("max"), &levels);
            assert_eq!(body["reasoning_effort"], expected);
        }
        assert!(!body.contains_key("reasoning_budget_tokens"));
    }

    #[test]
    fn dense_qwen_uses_the_binary_thinking_contract() {
        let q = profile_for("Qwen3-8B-Q4_K_M");
        let levels = ["off", "high"].map(String::from);
        let mut body = Map::new();
        q.apply(&mut body, true, Some("low"), &levels);
        assert_eq!(body["reasoning_effort"], "off");
        assert_eq!(body["temperature"], 0.2);
        q.apply(&mut body, false, Some("low"), &levels);
        assert_eq!(body["temperature"], 0.7);
        assert!(!body.contains_key("reasoning_budget_tokens"));
        q.apply(&mut body, true, None, &levels);
        assert_eq!(body["reasoning_effort"], "high");
        assert_eq!(body["temperature"], 0.6);
        assert_eq!(body["reasoning_budget_tokens"], 1536);
    }
}
