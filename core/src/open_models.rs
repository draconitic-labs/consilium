use serde::Serialize;

/// Curated open-weight families that can be served through Consilium's
/// OpenAI-compatible route. These are suggestions, not claims that a model is
/// installed: the configured server remains the source of truth for model IDs.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct OpenModelInfo {
    pub id: String,
    pub name: String,
    pub family: String,
    pub organization: String,
    pub context_window: u64,
    pub reasoning: bool,
    pub tools: bool,
    pub vision: bool,
    pub source_url: String,
    pub note: String,
}

pub fn open_model_catalog() -> Vec<OpenModelInfo> {
    vec![
        model(
            "meta-llama/Llama-4-Scout-17B-16E-Instruct",
            "Llama 4 Scout",
            "Llama 4",
            "Meta",
            10_000_000,
            false,
            true,
            true,
            "https://github.com/meta-llama/llama-models",
            "Open weights under the Llama 4 Community License, gated on Hugging Face; large server-class deployment.",
        ),
        model(
            "meta-llama/Llama-4-Maverick-17B-128E-Instruct",
            "Llama 4 Maverick",
            "Llama 4",
            "Meta",
            1_000_000,
            false,
            true,
            true,
            "https://github.com/meta-llama/llama-models",
            "Open weights under the Llama 4 Community License, gated on Hugging Face; model ID varies by server.",
        ),
        model(
            "Qwen/Qwen4-35B-A3B",
            "Qwen4 35B-A3B",
            "Qwen4",
            "Qwen",
            1_048_576,
            true,
            true,
            true,
            "https://huggingface.co/Qwen/Qwen4-35B-A3B",
            "Apache-2.0 mixture-of-experts weights with switchable thinking and image input.",
        ),
        model(
            "Qwen/Qwen3.8-27B",
            "Qwen3.8 27B",
            "Qwen3.8",
            "Qwen",
            262_144,
            true,
            true,
            true,
            "https://huggingface.co/Qwen/Qwen3.8-27B",
            "Apache-2.0 weights with switchable thinking and image input.",
        ),
        model(
            "Qwen/Qwen3.5-397B-A17B",
            "Qwen3.5 397B-A17B",
            "Qwen3.5",
            "Qwen",
            262_144,
            true,
            true,
            true,
            "https://huggingface.co/Qwen/Qwen3.5-397B-A17B",
            "Apache-2.0 large mixture-of-experts weights for server-class deployment.",
        ),
        model(
            "Qwen/Qwen3.5-9B",
            "Qwen3.5 9B",
            "Qwen3.5",
            "Qwen",
            262_144,
            true,
            true,
            true,
            "https://huggingface.co/Qwen/Qwen3.5-9B",
            "Apache-2.0 compact weights with thinking and image input.",
        ),
        model(
            "mistralai/Mistral-Small-4-119B-2603",
            "Mistral Small 4 119B A6B",
            "Mistral Small",
            "Mistral AI",
            262_144,
            true,
            true,
            true,
            "https://huggingface.co/mistralai/Mistral-Small-4-119B-2603",
            "Apache-2.0 hybrid instruct, reasoning, and coding MoE checkpoint.",
        ),
        model(
            "mistralai/Ministral-3-14B-Instruct-2512",
            "Ministral 3 14B Instruct",
            "Ministral 3",
            "Mistral AI",
            256_000,
            false,
            true,
            true,
            "https://huggingface.co/mistralai/Ministral-3-14B-Instruct-2512",
            "Apache-2.0 14B multimodal instruction checkpoint; reasoning is in a separate Reasoning variant.",
        ),
        model(
            "mistralai/Devstral-Small-2-24B-Instruct-2512",
            "Devstral Small 2",
            "Devstral",
            "Mistral AI",
            256_000,
            false,
            true,
            true,
            "https://huggingface.co/mistralai/Devstral-Small-2-24B-Instruct-2512",
            "Apache-2.0 24B coding checkpoint with image input.",
        ),
        model(
            "deepseek-ai/DeepSeek-V4.1-Flash-1017",
            "DeepSeek V4.1 Flash",
            "DeepSeek V4",
            "DeepSeek",
            1_000_000,
            true,
            true,
            true,
            "https://huggingface.co/deepseek-ai/DeepSeek-V4.1-Flash-1017",
            "MIT-licensed weights with thinking mode and image input.",
        ),
        model(
            "deepseek-ai/DeepSeek-V4-Pro-0813",
            "DeepSeek V4 Pro",
            "DeepSeek V4",
            "DeepSeek",
            1_048_576,
            true,
            true,
            false,
            "https://huggingface.co/deepseek-ai/DeepSeek-V4-Pro-0813",
            "MIT-licensed weights with low, high, and max reasoning levels.",
        ),
        model(
            "google/gemma-4-31B-it",
            "Gemma 4 31B IT",
            "Gemma 4",
            "Google DeepMind",
            256_000,
            true,
            true,
            true,
            "https://huggingface.co/google/gemma-4-31B-it",
            "Open-weight multimodal instruction model with configurable thinking; read the license on its model card.",
        ),
        model(
            "google/gemma-4-26B-A4B-it",
            "Gemma 4 26B-A4B IT",
            "Gemma 4",
            "Google DeepMind",
            256_000,
            true,
            true,
            true,
            "https://huggingface.co/google/gemma-4-26B-A4B-it",
            "Open-weight mixture-of-experts instruction model with configurable thinking; read the license on its model card.",
        ),
        model(
            "google/gemma-4-E4B-it",
            "Gemma 4 E4B IT",
            "Gemma 4",
            "Google DeepMind",
            128_000,
            true,
            true,
            true,
            "https://huggingface.co/google/gemma-4-E4B-it",
            "Compact open-weight model with configurable thinking and image and audio input; read the license on its model card.",
        ),
        model(
            "openai/gpt-oss-120b",
            "gpt-oss-120b",
            "gpt-oss",
            "OpenAI",
            131_072,
            true,
            true,
            false,
            "https://huggingface.co/openai/gpt-oss-120b",
            "Apache-2.0 reasoning weights with low, medium, and high reasoning levels.",
        ),
        model(
            "openai/gpt-oss-20b",
            "gpt-oss-20b",
            "gpt-oss",
            "OpenAI",
            131_072,
            true,
            true,
            false,
            "https://huggingface.co/openai/gpt-oss-20b",
            "Apache-2.0 compact reasoning weights with low, medium, and high reasoning levels.",
        ),
        model(
            "microsoft/Phi-4-reasoning-plus",
            "Phi-4 Reasoning Plus",
            "Phi-4",
            "Microsoft",
            32_768,
            true,
            true,
            false,
            "https://huggingface.co/microsoft/Phi-4-reasoning-plus",
            "MIT-licensed 14B reasoning checkpoint with a documented 32K context window.",
        ),
        model(
            "microsoft/Phi-4-mini-instruct",
            "Phi-4 Mini Instruct",
            "Phi-4",
            "Microsoft",
            131_072,
            false,
            true,
            false,
            "https://huggingface.co/microsoft/Phi-4-mini-instruct",
            "MIT-licensed compact instruction model with a 128K context window and function-calling format.",
        ),
        model(
            "zai-org/GLM-5.3-Flash",
            "GLM-5.3 Flash",
            "GLM-5.3",
            "Z.ai",
            1_048_576,
            true,
            true,
            true,
            "https://huggingface.co/zai-org/GLM-5.3-Flash",
            "MIT-licensed Flash model of the GLM family, with thinking and image input.",
        ),
        model(
            "moonshotai/Kimi-K2.7-Code",
            "Kimi K2.7 Code",
            "Kimi K2.7",
            "Moonshot AI",
            256_000,
            true,
            true,
            true,
            "https://huggingface.co/moonshotai/Kimi-K2.7-Code",
            "Open weights under a modified MIT license; a coding model with thinking always on and image input.",
        ),
    ]
}

#[allow(clippy::too_many_arguments)]
fn model(
    id: &str,
    name: &str,
    family: &str,
    organization: &str,
    context_window: u64,
    reasoning: bool,
    tools: bool,
    vision: bool,
    source_url: &str,
    note: &str,
) -> OpenModelInfo {
    OpenModelInfo {
        id: id.to_string(),
        name: name.to_string(),
        family: family.to_string(),
        organization: organization.to_string(),
        context_window,
        reasoning,
        tools,
        vision,
        source_url: source_url.to_string(),
        note: note.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_covers_requested_open_weight_families_without_duplicate_ids() {
        let catalog = open_model_catalog();
        for family in [
            "Llama 4",
            "Qwen4",
            "Mistral Small",
            "DeepSeek V4",
            "Gemma 4",
            "gpt-oss",
            "Phi-4",
            "GLM-5.3",
            "Kimi K2.7",
        ] {
            assert!(catalog.iter().any(|model| model.family == family));
        }
        let mut ids = catalog.iter().map(|model| &model.id).collect::<Vec<_>>();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), catalog.len());
    }

    #[test]
    fn catalog_preserves_documented_context_and_checkpoint_sources() {
        let catalog = open_model_catalog();
        let get = |id: &str| {
            catalog
                .iter()
                .find(|model| model.id == id)
                .unwrap_or_else(|| panic!("missing catalog model {id}"))
        };

        assert_eq!(get("Qwen/Qwen4-35B-A3B").context_window, 1_048_576);
        assert_eq!(get("Qwen/Qwen3.8-27B").context_window, 262_144);
        assert_eq!(
            get("deepseek-ai/DeepSeek-V4-Pro-0813").context_window,
            1_048_576
        );
        assert_eq!(get("openai/gpt-oss-120b").context_window, 131_072);
        assert_eq!(get("microsoft/Phi-4-reasoning-plus").context_window, 32_768);
        assert_eq!(get("microsoft/Phi-4-mini-instruct").context_window, 131_072);
        assert_eq!(get("zai-org/GLM-5.3-Flash").context_window, 1_048_576);
        for model in &catalog {
            if !model.id.starts_with("meta-llama/") {
                assert!(model.source_url.ends_with(&model.id), "{}", model.id);
            }
        }
    }

    #[test]
    fn catalog_names_a_license_or_points_to_the_model_card() {
        for model in open_model_catalog() {
            let note = &model.note;
            assert!(
                [
                    "Apache-2.0",
                    "MIT",
                    "Llama 4 Community License",
                    "model card"
                ]
                .iter()
                .any(|license| note.contains(license)),
                "{} does not say where its license is: {note}",
                model.id
            );
        }
    }
}
