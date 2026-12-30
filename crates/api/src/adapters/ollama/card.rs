//! What Ollama knows about a model, and what Astor makes of it.

use std::{collections::HashMap, str::FromStr};

use astor_core::domain::model::Model;
use serde::Deserialize;
use serde_json::Value;

use super::{
    dialect::{Dialect, Reasoning, Sampling},
    eyes,
};

const DEFAULT_CONTEXT: u32 = 8192;
const LONGEST_ANSWER: u32 = 8192;
/// How much a model made of experts reads at once. They stay in the memory of the
/// computer, and all of them go to the graphics card and back for each piece: with four
/// times as much in it, reading takes half as long.
const PIECE_FOR_EXPERTS: u32 = 2048;

#[derive(Deserialize)]
pub struct Tag {
    pub name: String,
    pub digest: String,
    #[serde(default)]
    pub size: u64,
    #[serde(default)]
    pub details: Origin,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Origin {
    /// What it was made from.
    pub parent_model: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Show {
    capabilities: Vec<String>,
    modelfile: String,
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
    /// What Ollama has it as, with its eyes open or closed.
    pub name: String,
    /// All of it but the eyes, by the digest of that file, if it can do without them.
    pub blind: Option<String>,
    pub dialect: Dialect,
    /// All of its parts that can go on the graphics card.
    pub layers: u32,
    /// How many tokens it reads at once, when that is not what Ollama has for all.
    pub batch: Option<u32>,
    /// What the model says about itself, and Ollama goes by when it is told nothing.
    said: Sampling,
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
        let title = text("general.base_model.0.name").or_else(|| text("general.name")).or(dialect.only_name());
        let title = title.unwrap_or(&tag.name);
        let number = |key: &str| show.model_info.get(&format!("{architecture}.{key}")).and_then(Value::as_u64);
        // Keys and values of every attention layer, at 16 bits each. In the hybrid
        // models only one layer in four keeps them, which the first of them did not say.
        let one_in = number("full_attention_interval").unwrap_or(if architecture == "qwen3next" { 4 } else { 1 });
        let blocks = number("block_count").unwrap_or(0);
        let layers = blocks / one_in.max(1);
        let sizes = number("attention.key_length").unwrap_or(0) + number("attention.value_length").unwrap_or(0);
        let all_heads = number("attention.head_count_kv").unwrap_or(0) * sizes;
        // GLM squeezes those of all its heads into one, and makes both from it.
        let kept = number("attention.key_length_mla").unwrap_or(all_heads);
        let context_window = show.number("num_ctx").unwrap_or(DEFAULT_CONTEXT);
        let max_context_window =
            number("context_length").and_then(|tokens| u32::try_from(tokens).ok()).unwrap_or(context_window);
        let sees = dialect.sees() && show.capabilities.iter().any(|able| able == "vision");
        Some(Self {
            name: tag.name.clone(),
            blind: eyes::all_but(&show.modelfile).filter(|_| sees).map(str::to_owned),
            model: Model {
                id: tag.name.clone(),
                label: label(title, &show.details.quantization_level),
                thinks: dialect.reasoning() == Reasoning::Always,
                can_think: dialect.reasoning() == Reasoning::Either,
                sees,
                codes: dialect.codes(),
                parameters: show.details.parameter_size.clone(),
                quantization: show.details.quantization_level.clone(),
                size_bytes: tag.size,
                context_window,
                default_context_window: context_window,
                max_context_window,
                max_output_tokens: LONGEST_ANSWER,
                context_bytes_per_token: layers * kept * 2,
                ..Model::default()
            },
            dialect,
            // And the last one, which turns what comes out of them into words.
            layers: u32::try_from(blocks).unwrap_or(0) + 1,
            batch: number("expert_count").is_some_and(|experts| experts > 0).then_some(PIECE_FOR_EXPERTS),
            said: Sampling {
                temperature: show.number("temperature"),
                top_p: show.number("top_p"),
                top_k: show.number("top_k"),
            },
        })
    }

    /// What has to be said with each request. The model comes first, except for one
    /// that can do without thinking: what it says is about when it does think.
    pub fn sampling(&self, thinks: bool) -> Sampling {
        let Sampling { temperature, top_p, top_k } = self.dialect.sampling(thinks);
        let is_about_this = thinks || self.dialect.reasoning() != Reasoning::Either;
        let is_unsaid = |has_said: bool| !(has_said && is_about_this);
        Sampling {
            temperature: temperature.filter(|_| is_unsaid(self.said.temperature.is_some())),
            top_p: top_p.filter(|_| is_unsaid(self.said.top_p.is_some())),
            top_k: top_k.filter(|_| is_unsaid(self.said.top_k.is_some())),
        }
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

    fn number<T: FromStr>(&self, name: &str) -> Option<T> {
        self.parameter(name)?.parse().ok()
    }
}

/// What to call a model, without what only says how it was made.
fn label(title: &str, quantization: &str) -> String {
    let title = title.rsplit('/').next().unwrap_or(title);
    let quantization = quantization.to_lowercase();
    let is_noise = |word: &str| {
        let word = word.to_lowercase();
        let noise = ["", "base", "instruct", "a3b", "abliterated", "gguf", "latest"];
        // Some leave out the end of it, as in `q4_K`.
        noise.contains(&word.as_str()) || (word.contains('_') && quantization.starts_with(&word))
    };
    title.split([' ', '-', ':']).filter(|word| !is_noise(word)).collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{super::dialect::Reasoning, *};

    fn read(name: &str, parameters: &str, model_info: &Value) -> Option<Described> {
        let tag = Tag { name: name.into(), digest: "d".into(), size: 7, details: Origin::default() };
        let details = json!({ "parameter_size": "79.7B", "quantization_level": "IQ2_XXS" });
        let able = ["completion", "vision"];
        let show =
            json!({ "capabilities": able, "parameters": parameters, "details": details, "model_info": model_info });
        Described::read(&tag, &serde_json::from_value(show).unwrap())
    }

    /// As Ollama has it for a model that came from Hugging Face.
    fn next_thinking() -> Value {
        json!({
            "general.architecture": "qwen3next", "general.base_model.0.name": "Qwen3 Next 80B A3B Thinking",
            "general.basename": "Qwen3-Next-80B-A3B-Thinking", "general.finetune": "Thinking",
            "qwen3next.block_count": 48, "qwen3next.context_length": 262_144, "qwen3next.attention.head_count_kv": 2,
            "qwen3next.attention.key_length": 256, "qwen3next.attention.value_length": 256,
            "qwen3next.expert_count": 512
        })
    }

    #[test]
    fn a_model_from_hugging_face_is_known_for_what_it_is() {
        let found = read("anything:latest", "", &next_thinking()).unwrap();
        assert_eq!((found.model.label.as_str(), found.model.thinks), ("Qwen3 Next 80B Thinking", true));
        assert_eq!((found.model.context_window, found.model.max_context_window), (8192, 262_144));
        assert_eq!(found.model.context_bytes_per_token, 12 * 2 * 512 * 2, "one layer in four");
        assert_eq!(found.sampling(true), Sampling { temperature: Some(0.6), top_p: Some(0.95), top_k: Some(20) });
        assert!(!found.model.sees, "whatever Ollama says, its prompt has no place for a picture");
        assert_eq!(found.batch, Some(PIECE_FOR_EXPERTS));
    }

    #[test]
    fn what_the_model_says_about_itself_comes_first() {
        let parameters =
            "top_p                          0.8\nnum_ctx    16384\ntemperature    0.7\nstop    \"<|im_end|>\"";
        let found = read("anything:latest", parameters, &next_thinking()).unwrap();
        assert_eq!(found.model.context_window, 16_384);
        assert_eq!(found.sampling(true), Sampling { temperature: None, top_p: None, top_k: Some(20) });
        let coder = json!({ "general.architecture": "qwen3next", "general.base_model.0.name": "Qwen3 Coder Next" });
        let found = read("anything:latest", "", &coder).unwrap();
        assert_eq!((found.sampling(false), found.model.thinks), (Sampling::default(), false));
    }

    #[test]
    fn a_model_that_can_do_without_thinking_only_speaks_of_when_it_thinks() {
        let info = json!({
            "general.architecture": "qwen35", "general.base_model.0.name": "Qwen3.5 9B Base",
            "qwen35.block_count": 32, "qwen35.full_attention_interval": 4, "qwen35.attention.head_count_kv": 4,
            "qwen35.attention.key_length": 256, "qwen35.attention.value_length": 256
        });
        let found = read("qwen3.5:9b", "temperature    1\ntop_k    20\ntop_p    0.95\npresence_penalty    1.5", &info);
        let found = found.unwrap();
        let Model { label, thinks, can_think, sees, context_bytes_per_token, .. } = &found.model;
        assert_eq!((label.as_str(), *thinks, *can_think, *sees), ("Qwen3.5 9B", false, true, true));
        assert_eq!(found.batch, None, "all of it can be on the card");
        assert_eq!(*context_bytes_per_token, 8 * 4 * 512 * 2);
        assert_eq!(found.sampling(true), Sampling::default());
        assert_eq!(found.sampling(false), Sampling { temperature: Some(0.7), top_p: Some(0.8), top_k: Some(20) });
    }

    #[test]
    fn without_a_name_of_its_own_a_model_goes_by_the_one_it_was_given() {
        let nameless = |name: &str| read(name, "", &json!({ "general.architecture": "qwen3moe" })).unwrap();
        for (name, label, dialect) in [
            ("qwen3:30b-a3b-thinking", "qwen3 30b thinking", Dialect::General(Reasoning::Always)),
            ("hf.co/x/Qwen3-30B-A3B-GGUF:IQ2_XXS", "Qwen3 30B", Dialect::General(Reasoning::Either)),
            ("qwen3-coder:30b", "qwen3 coder 30b", Dialect::Coder),
            ("qwen3:30b-iq2_x", "qwen3 30b", Dialect::General(Reasoning::Either)),
        ] {
            let found = nameless(name);
            assert_eq!((found.model.label.as_str(), found.dialect), (label, dialect), "{name}");
        }
        assert!(read("thinking-coder", "", &json!({ "general.architecture": "llama" })).is_none());
    }

    #[test]
    fn glm_keeps_little_of_what_it_reads() {
        let info = json!({
            "general.architecture": "glm4moelite", "glm4moelite.block_count": 47,
            "glm4moelite.attention.head_count_kv": 20, "glm4moelite.attention.key_length": 256,
            "glm4moelite.attention.value_length": 256, "glm4moelite.attention.key_length_mla": 576
        });
        let Model { label, can_think, context_bytes_per_token, .. } = read("x/some:q4_K", "", &info).unwrap().model;
        assert_eq!((label.as_str(), can_think, context_bytes_per_token), ("GLM 4.7 Flash", true, 47 * 576 * 2));
    }

    #[test]
    fn glm_is_cooler_when_it_answers_right_away() {
        let info = json!({ "general.architecture": "glm4moelite" });
        let found = read("x/some:q4_K", "temperature                    1", &info).unwrap();
        assert_eq!(found.sampling(false), Sampling { temperature: Some(0.3), top_p: Some(0.95), top_k: None });
        assert_eq!(found.sampling(true), Sampling { temperature: None, top_p: Some(0.95), top_k: None });
    }
}
