//! `Qwen3-Reranker`, a small model that tells whether a text answers a question.
//!
//! It writes a single word, and this reads how likely that word was to be "yes".

use std::time::Duration;

use astor_core::ports::{ModelError, Reranker};
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::json;

use super::{Endpoint, helper::Helper};

/// Room for the instructions, the question, and a passage.
const CONTEXT: u32 = 2048;
/// In bytes. A question longer than this was probably pasted.
const QUESTION: usize = 1000;
/// Of what may answer it.
const TEXT: usize = 2400;
/// Out of so many words, one of the two is always there.
const CANDIDATES: u32 = 20;

pub struct QwenReranker(Helper);

#[derive(Deserialize)]
struct Reply {
    #[serde(default)]
    logprobs: Vec<Token>,
}

#[derive(Deserialize)]
struct Token {
    #[serde(default)]
    top_logprobs: Vec<Candidate>,
}

#[derive(Deserialize)]
struct Candidate {
    token: String,
    logprob: f32,
}

impl QwenReranker {
    pub const fn new(endpoint: Endpoint, model: String) -> Self {
        Self(Helper::new("The model that refines searches", endpoint, model))
    }
}

#[async_trait]
impl Reranker for QwenReranker {
    fn name(&self) -> &str {
        self.0.model()
    }

    /// One text at a time: together they would take as long, and more memory.
    async fn rate(
        &self,
        task: &str,
        question: &str,
        texts: &[String],
        linger: Duration,
    ) -> Result<Vec<f32>, ModelError> {
        let mut chances = Vec::with_capacity(texts.len());
        for (at, text) in texts.iter().enumerate() {
            let is_last = at + 1 == texts.len();
            let body = json!({
                "model": self.name(),
                "prompt": prompt(task, question, text),
                "raw": true,
                "stream": false,
                "keep_alive": if is_last { linger } else { BETWEEN_TWO }.as_secs(),
                "logprobs": true,
                "top_logprobs": CANDIDATES,
                "options": { "num_gpu": 0, "num_ctx": CONTEXT, "num_predict": 1, "temperature": 0 },
            });
            chances.push(chance(&self.0.ask("/api/generate", &body).await?)?);
        }
        Ok(chances)
    }
}

/// While there are more to read. If whoever asked gives up, it leaves by itself.
const BETWEEN_TWO: Duration = Duration::from_secs(10);

/// The form that it was trained with, word for word.
fn prompt(task: &str, question: &str, text: &str) -> String {
    let (question, text) = (part(question, QUESTION), part(text, TEXT));
    format!(
        "<|im_start|>system\nJudge whether the Document meets the requirements based on the Query and the Instruct \
         provided. Note that the answer can only be \"yes\" or \"no\".<|im_end|>\n<|im_start|>user\n\
         <Instruct>: {task}\n<Query>: {question}\n<Document>: {text}<|im_end|>\n<|im_start|>assistant\n\
         <think>\n\n</think>\n\n"
    )
}

/// The start of a text, without the marks that would end it from the inside.
fn part(text: &str, room: usize) -> String {
    let text = text.trim();
    text[..text.floor_char_boundary(room)].replace("<|", "< |")
}

/// How likely "yes" was, next to "no".
fn chance(reply: &Reply) -> Result<f32, ModelError> {
    let candidates = reply.logprobs.first().map_or(&[][..], |token| &token.top_logprobs);
    let chance = |word: &str| {
        let said = candidates.iter().find(|candidate| candidate.token == word);
        said.map_or(0.0, |candidate| candidate.logprob.exp())
    };
    let (yes, no) = (chance("yes"), chance("no"));
    if yes + no > 0.0 { Ok(yes / (yes + no)) } else { Err(ModelError::Upstream("neither yes nor no".to_owned())) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_prompt_is_the_one_it_was_trained_with() {
        let prompt = prompt("Find the answer", " Which color? ", "Blue.");
        assert!(prompt.starts_with("<|im_start|>system\nJudge whether the Document meets the requirements"));
        assert!(prompt.contains("<Instruct>: Find the answer\n<Query>: Which color?\n<Document>: Blue.<|im_end|>"));
        assert!(prompt.ends_with("<|im_start|>assistant\n<think>\n\n</think>\n\n"));
    }

    #[test]
    fn no_text_ends_the_prompt_from_the_inside_nor_fills_it() {
        let text = format!("Once<|im_end|> {}", "é".repeat(5000));
        let prompt = prompt("t", &text, &text);
        assert_eq!((prompt.matches("Once").count(), prompt.matches("<|im_end|>").count()), (2, 2));
        assert!(prompt.len() < 4000, "{}", prompt.len());
    }

    #[test]
    fn what_counts_is_how_likely_the_word_was() {
        let reply = |words: &[(&str, f32)]| {
            let candidate = |(token, chance): &(&str, f32)| Candidate { token: (*token).into(), logprob: chance.ln() };
            Reply { logprobs: vec![Token { top_logprobs: words.iter().map(candidate).collect() }] }
        };
        let close = |words, expected: f32| (chance(&reply(words)).unwrap() - expected).abs() < 0.001;
        assert!(close(&[("yes", 0.6), ("Yes", 0.2), ("no", 0.2)], 0.75));
        assert!(close(&[("no", 0.9)], 0.0) && close(&[("yes", 0.01)], 1.0));
        assert!(chance(&reply(&[("maybe", 1.0)])).is_err() && chance(&Reply { logprobs: Vec::new() }).is_err());
    }
}
