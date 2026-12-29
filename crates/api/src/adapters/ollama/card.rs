//! What Ollama knows about a model, and what Astor makes of it.

use std::collections::HashMap;

use astor_core::domain::model::Model;
use serde::Deserialize;
use serde_json::Value;

use super::dialect::Dialect;

const DEFAULT_CONTEXT: u32 = 8192;
const LONGEST_ANSWER: u32 = 8192;

#[derive(Deserialize)]
pub struct Tag {
    pub name: String,
    pub digest: String,
    #[serde(default)]
    size: u64,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Show {
    parameters: String,
    details: Details,
    model_info: HashMap<String, Value>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Details {
    parameter_size: String,
    quantization_level: String,
}

#[derive(Debug, Clone)]
pub struct Described {
    pub model: Model,
    pub dialect: Dialect,
}

impl Described {
    /// `None` when the model speaks in a format that this project does not.
    pub fn read(tag: &Tag, show: &Show) -> Option<Self> {
        let text = |key: &str| show.model_info.get(key).and_then(Value::as_str);
        let architecture = text("general.architecture")?;
        // The last one is what the user calls it, which may be anything.
        let names: Vec<&str> = ["general.base_model.0.name", "general.name", "general.basename", "general.finetune"]
            .into_iter()
            .filter_map(text)
            .chain([tag.name.as_str()])
            .collect();
        let dialect = Dialect::of(architecture, &names)?;
        let title = text("general.base_model.0.name").or_else(|| text("general.name")).unwrap_or(&tag.name);
        let number = |key: &str| show.model_info.get(&format!("{architecture}.{key}")).and_then(Value::as_u64);
        // Keys and values of every attention layer, at 16 bits each. In the hybrid
        // models only one layer in four keeps them.
        let layers = number("block_count").unwrap_or(0) / if architecture == "qwen3next" { 4 } else { 1 };
        let sizes = number("attention.key_length").unwrap_or(0) + number("attention.value_length").unwrap_or(0);
        let context_window =
            show.parameter("num_ctx").and_then(|tokens| tokens.parse().ok()).unwrap_or(DEFAULT_CONTEXT);
        let max_context_window =
            number("context_length").and_then(|tokens| u32::try_from(tokens).ok()).unwrap_or(context_window);
        Some(Self {
            model: Model {
                id: tag.name.clone(),
                label: label(title, &show.details.quantization_level),
                parameters: show.details.parameter_size.clone(),
                quantization: show.details.quantization_level.clone(),
                size_bytes: tag.size,
                context_window,
                default_context_window: context_window,
                max_context_window,
                max_output_tokens: LONGEST_ANSWER,
                context_bytes_per_token: layers * number("attention.head_count_kv").unwrap_or(0) * sizes * 2,
                ..Model::default()
            },
            dialect,
        })
    }
}

impl Show {
    /// One of the parameters that the model comes with, which Ollama writes one in
    /// each line.
    fn parameter(&self, name: &str) -> Option<&str> {
        self.parameters.lines().find_map(|line| {
            let (known, value) = line.trim().split_once(char::is_whitespace)?;
            (known == name).then(|| value.trim())
        })
    }
}

/// What to call a model, without what only says how it was made.
fn label(title: &str, quantization: &str) -> String {
    let title = title.rsplit('/').next().unwrap_or(title);
    let is_noise = |word: &str| {
        let noise = ["", "instruct", "a3b", "abliterated", "gguf", "latest"];
        noise.contains(&word.to_lowercase().as_str()) || word.eq_ignore_ascii_case(quantization)
    };
    title.split([' ', '-', ':']).filter(|word| !is_noise(word)).collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn read(name: &str, parameters: &str, model_info: &Value) -> Option<Described> {
        let tag = Tag { name: name.into(), digest: "d".into(), size: 7 };
        let details = json!({ "parameter_size": "79.7B", "quantization_level": "IQ2_XXS" });
        let show = json!({ "parameters": parameters, "details": details, "model_info": model_info });
        Described::read(&tag, &serde_json::from_value(show).unwrap())
    }

    /// As Ollama has it for a model that came from Hugging Face.
    fn coder_next() -> Value {
        json!({
            "general.architecture": "qwen3next", "general.base_model.0.name": "Qwen3 Coder Next",
            "qwen3next.block_count": 48, "qwen3next.context_length": 262_144, "qwen3next.attention.head_count_kv": 2,
            "qwen3next.attention.key_length": 256, "qwen3next.attention.value_length": 256
        })
    }

    #[test]
    fn a_model_from_hugging_face_is_known_for_what_it_is() {
        let found = read("anything:latest", "", &coder_next()).unwrap();
        assert_eq!((found.model.label.as_str(), found.dialect), ("Qwen3 Coder Next", Dialect::CoderNext));
        assert_eq!((found.model.context_window, found.model.max_context_window), (8192, 262_144));
        assert_eq!(found.model.context_bytes_per_token, 12 * 2 * 512 * 2, "one layer in four");
        let parameters = "top_p                          0.8\nnum_ctx    16384\nstop    \"<|im_end|>\"";
        assert_eq!(read("anything:latest", parameters, &coder_next()).unwrap().model.context_window, 16_384);
    }

    #[test]
    fn without_a_name_of_its_own_a_model_goes_by_the_one_it_was_given() {
        let named = |name: &str, architecture| read(name, "", &json!({ "general.architecture": architecture }));
        for (name, label) in [
            ("qwen3-coder:30b", "qwen3 coder 30b"),
            ("hf.co/x/Qwen3-Coder-30B-A3B-Instruct-GGUF:IQ2_XXS", "Qwen3 Coder 30B"),
        ] {
            let found = named(name, "qwen3moe").unwrap();
            assert_eq!((found.model.label.as_str(), found.dialect), (label, Dialect::Coder), "{name}");
        }
        assert!(named("coder", "llama").is_none());
    }
}
