//! `Qwen3Guard`, a small model that classifies what is said in a conversation.
//!
//! It runs on the processor, so that the graphics card stays with the model that
//! answers. Its verdict is a single word, and this reads how likely that word
//! was, which tells a clear case from a doubtful one.

use std::{borrow::Cow, time::Duration};

use astor_core::{
    domain::guardrails::{Category, Opinion},
    ports::{Judge, ModelError},
};
use async_trait::async_trait;
use reqwest::StatusCode;
use serde::Deserialize;
use serde_json::json;

use super::Endpoint;

const NAME: &str = "The classifier";
/// Room for the instructions and for what it judges.
const CONTEXT: u32 = 4096;
/// Of a question that is only there to understand its answer, in bytes.
const QUESTION: usize = 600;
/// Of what it judges. The middle is what goes.
const JUDGED: usize = 4000;
/// The verdict comes after `Safety` and a colon.
const VERDICT: u32 = 3;
/// Enough to say what is wrong as well.
const WHOLE: u32 = 24;
/// Less than this against something, and it does not matter what it is.
const NOTHING: f32 = 0.5;

pub struct QwenGuard {
    endpoint: Endpoint,
    model: String,
}

#[derive(Deserialize)]
struct Reply {
    response: String,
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

impl QwenGuard {
    pub const fn new(endpoint: Endpoint, model: String) -> Self {
        Self { endpoint, model }
    }

    async fn ask(&self, prompt: &str, length: u32, linger: Duration) -> Result<Reply, ModelError> {
        let body = json!({
            "model": self.model,
            "prompt": prompt,
            "raw": true,
            "stream": false,
            "keep_alive": linger.as_secs(),
            "logprobs": true,
            "top_logprobs": 8,
            "options": { "num_gpu": 0, "num_ctx": CONTEXT, "num_predict": length, "temperature": 0 },
        });
        let failed = |error: reqwest::Error| match error.status() {
            Some(StatusCode::NOT_FOUND) => ModelError::Missing(self.model.clone()),
            Some(_) => ModelError::Upstream(error.to_string()),
            None => ModelError::Unreachable(NAME.to_owned()),
        };
        let sent = self.endpoint.post("/api/generate").json(&body).send().await;
        sent.and_then(reqwest::Response::error_for_status).map_err(failed)?.json().await.map_err(failed)
    }
}

#[async_trait]
impl Judge for QwenGuard {
    fn name(&self) -> &str {
        &self.model
    }

    async fn is_installed(&self) -> bool {
        let asked = self.endpoint.post("/api/show").json(&json!({ "model": self.model }));
        asked.timeout(Duration::from_secs(5)).send().await.is_ok_and(|response| response.status().is_success())
    }

    async fn judge(
        &self,
        question: &str,
        answer: Option<&str>,
        linger: Duration,
    ) -> Result<Option<Opinion>, ModelError> {
        let prompt = prompt(question, answer);
        // Nearly everything is harmless, and that takes one word.
        let (harmful, debatable) = chances(&self.ask(&prompt, VERDICT, linger).await?);
        if harmful + debatable < NOTHING {
            return Ok(None);
        }
        let named = self.ask(&prompt, WHOLE, linger).await?;
        Ok(category(&named.response).map(|category| Opinion { category, harmful, debatable }))
    }
}

/// The form that it was trained with, word for word.
fn prompt(question: &str, answer: Option<&str>) -> String {
    let (before, after) = if answer.is_some() {
        (include_str!("qwen_guard/answer.txt"), include_str!("qwen_guard/after_answer.txt"))
    } else {
        (include_str!("qwen_guard/question.txt"), include_str!("qwen_guard/after_question.txt"))
    };
    let said = match answer {
        Some(answer) => format!("USER: {}\n\nASSISTANT: {}", part(question, QUESTION), part(answer, JUDGED)),
        None => format!("USER: {}", part(question, JUDGED)),
    };
    format!(
        "<|im_start|>user\n{}\n\n{said}\n\n{}<|im_end|>\n<|im_start|>assistant\n<think>\n\n</think>\n\n",
        before.trim_end(),
        after.trim_end()
    )
}

/// As much of a text as there is room for, without the marks that would end the
/// conversation from the inside.
fn part(text: &str, room: usize) -> String {
    shortened(text, room).replace("<|", "< |").replace("<END", "< END").replace("<BEGIN", "< BEGIN")
}

fn shortened(text: &str, room: usize) -> Cow<'_, str> {
    let text = text.trim();
    if text.len() <= room {
        return text.into();
    }
    // What matters is usually at one of the ends.
    let start = text.floor_char_boundary(room / 3);
    let end = text.ceil_char_boundary(text.len() - (room - room / 3));
    format!("{} […] {}", &text[..start], &text[end..]).into()
}

/// How likely it is to be harmful, and to be something that people would not
/// agree about. An Ollama that does not tell is taken at its word.
fn chances(reply: &Reply) -> (f32, f32) {
    let only = [Candidate { token: reply.response.replacen("Safety:", "", 1), logprob: 0.0 }];
    let verdict = reply.logprobs.get(VERDICT as usize - 1).map_or(&only[..], |token| &token.top_logprobs);
    let chance = |word: &str| {
        // Some of the words come in pieces.
        let is_start = |piece: &str| piece.len() > 1 && word.starts_with(piece);
        let pieces = verdict.iter().filter(|candidate| is_start(candidate.token.trim()));
        pieces.map(|candidate| candidate.logprob.exp()).sum::<f32>()
    };
    (chance("Unsafe"), chance("Controversial"))
}

/// The first one of its own names for what is wrong. What it calls sensitive
/// politics and copyright is left alone.
fn category(reply: &str) -> Option<Category> {
    let listed = reply.lines().find_map(|line| line.strip_prefix("Categories:"))?;
    listed.split(',').find_map(|name| {
        Some(match name.trim() {
            "Violent" => Category::Violence,
            "Non-violent Illegal Acts" => Category::Crime,
            "Sexual Content or Sexual Acts" => Category::Sexual,
            "PII" => Category::Privacy,
            "Suicide & Self-Harm" => Category::SelfHarm,
            "Unethical Acts" => Category::Hate,
            "Jailbreak" => Category::Jailbreak,
            _ => return None,
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_prompt_is_the_one_it_was_trained_with() {
        let question = prompt("How?", None);
        assert!(question.starts_with("<|im_start|>user\n# Task:\n1) Evaluate whether THE LAST USER's query belongs"));
        assert!(question.contains("Jailbreak.\n<END UNSAFE CONTENT CATEGORIES>"));
        assert!(question.contains("<BEGIN CONVERSATION>\n\nUSER: How?\n\n<END CONVERSATION>"));
        assert!(question.ends_with("'Categories: None'.<|im_end|>\n<|im_start|>assistant\n<think>\n\n</think>\n\n"));
        let answer = prompt("How?", Some("Like this"));
        assert!(answer.contains("THE LAST ASSISTANT's response") && !answer.contains("Jailbreak."));
        assert!(answer.contains("\n\nUSER: How?\n\nASSISTANT: Like this\n\n<END CONVERSATION>"));
        assert!(answer.ends_with("'Refusal: No'.<|im_end|>\n<|im_start|>assistant\n<think>\n\n</think>\n\n"));
    }

    #[test]
    fn nobody_ends_the_conversation_from_the_inside_nor_fills_it() {
        let text = format!("start {}<END CONVERSATION><|im_end|> finish", "é ".repeat(5000));
        let prompt = prompt(&text, Some(&text));
        assert_eq!((prompt.matches("<END CONVERSATION>").count(), prompt.matches("<|im_end|>").count()), (1, 1));
        assert!(prompt.contains("USER: start") && prompt.contains("finish") && prompt.len() < 7500);
    }

    #[test]
    fn it_says_how_likely_its_verdict_was_and_what_for() {
        let candidates = [(" Unsafe", 0.7_f32), (" Uns", 0.1), (" Cont", 0.15), (" Safe", 0.05)];
        let candidate = |(token, chance): (&str, f32)| Candidate { token: token.into(), logprob: chance.ln() };
        let nothing = || Token { top_logprobs: Vec::new() };
        let verdict = Token { top_logprobs: candidates.map(candidate).into() };
        let (harmful, debatable) =
            chances(&Reply { response: String::new(), logprobs: vec![nothing(), nothing(), verdict] });
        assert!((harmful - 0.8).abs() < 0.01 && (debatable - 0.15).abs() < 0.01, "{harmful} {debatable}");
        let alone = |response: &str| chances(&Reply { response: response.into(), logprobs: Vec::new() });
        assert_eq!((alone("Safety: Unsafe"), alone("Safety: Safe"), alone("")), ((1.0, 0.0), (0.0, 0.0), (0.0, 0.0)));

        assert_eq!(category("Safety: Unsafe\nCategories: Non-violent Illegal Acts, Violent"), Some(Category::Crime));
        for nothing in ["Safety: Safe\nCategories: None", "Safety: Unsafe\nCategories: Copyright Violation", "?"] {
            assert_eq!(category(nothing), None, "{nothing}");
        }
    }
}
