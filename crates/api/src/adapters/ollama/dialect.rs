//! What sets one family of models apart from the next. To speak with one more, it
//! begins here.

use astor_core::domain::prompt::{Message, Tool};

use super::prompt::coder;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dialect {
    /// Qwen3-Coder 30B and siblings.
    Coder,
    /// Qwen3-Coder-Next.
    CoderNext,
}

impl Dialect {
    /// By the architecture of a model and what it is called, the most reliable name
    /// first. `None` when nothing here speaks its format.
    pub fn of(architecture: &str, names: &[&str]) -> Option<Self> {
        let is_coder = names.iter().any(|name| name.to_lowercase().contains("coder"));
        match architecture {
            "qwen3moe" if is_coder => Some(Self::Coder),
            "qwen3next" if is_coder => Some(Self::CoderNext),
            _ => None,
        }
    }

    /// The conversation as the chat template of the model writes it, up to where the
    /// model goes on.
    pub fn render(self, system: Option<&str>, tools: &[Tool], messages: &[Message]) -> String {
        let mut out = String::with_capacity(8192);
        match self {
            Self::Coder | Self::CoderNext => coder::render(&mut out, self, system, tools, messages),
        }
        out.push_str("<|im_start|>assistant\n");
        out
    }
}
