//! What sets one family of models apart from the next. To speak with one more, it
//! begins here.

use astor_core::domain::prompt::{Message, Tool};

use super::{
    parser::Syntax,
    prompt::{coder, general},
    thought,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dialect {
    /// Qwen3-Coder 30B and siblings.
    Coder,
    /// Qwen3-Coder-Next.
    CoderNext,
    /// Every other Qwen3.
    General(Reasoning),
}

/// Whether a model thinks before it answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reasoning {
    /// It knows no other way, although it can be made to believe that it has.
    Always,
    /// It can do both, and has to be told.
    Either,
    Never,
}

/// How much a model may stray from the most likely word.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Sampling {
    pub temperature: Option<f32>,
    pub top_p: Option<f32>,
    pub top_k: Option<u32>,
}

impl Dialect {
    /// By the architecture of a model and what it is called, the most reliable name
    /// first. `None` when nothing here speaks its format.
    pub fn of(architecture: &str, names: &[&str]) -> Option<Self> {
        let coder = match architecture {
            "qwen3moe" => Self::Coder,
            "qwen3next" => Self::CoderNext,
            _ => return None,
        };
        // From the word that says the most to the one that says the least.
        let words = [
            ("coder", coder),
            ("thinking", Self::General(Reasoning::Always)),
            ("instruct", Self::General(Reasoning::Never)),
        ];
        let told = |name: &&str| {
            let name = name.to_lowercase();
            words.iter().find(|(word, _)| name.contains(word)).map(|(_, dialect)| *dialect)
        };
        Some(names.iter().find_map(told).unwrap_or(Self::General(Reasoning::Either)))
    }

    /// Whether what the model thinks is worth waiting for. Those that can do without
    /// it are asked to.
    pub fn thinks(self) -> bool {
        self == Self::General(Reasoning::Always)
    }

    pub fn calls(self) -> Syntax {
        match self {
            Self::Coder | Self::CoderNext => Syntax::Tags,
            Self::General(_) => Syntax::Json,
        }
    }

    /// What the people who made the model recommend.
    pub fn sampling(self) -> Sampling {
        match self {
            Self::Coder | Self::CoderNext => Sampling::default(),
            Self::General(_) => Sampling { temperature: Some(0.6), top_p: Some(0.95), top_k: Some(20) },
        }
    }

    /// The conversation as the chat template of the model writes it, up to where the
    /// model goes on.
    pub fn render(self, system: Option<&str>, tools: &[Tool], messages: &[Message]) -> String {
        let mut out = String::with_capacity(8192);
        match self {
            Self::Coder | Self::CoderNext => coder::render(&mut out, self, system, tools, messages),
            Self::General(_) => general::render(&mut out, system, tools, messages),
        }
        out.push_str("<|im_start|>assistant\n");
        out
    }

    /// How the answer begins, before the model writes anything.
    pub fn opening(self, thinks: bool) -> &'static str {
        match self {
            Self::General(Reasoning::Always) if thinks => thought::BEGUN,
            Self::General(Reasoning::Always) => thought::DONE,
            Self::General(Reasoning::Either) => thought::SKIPPED,
            Self::General(Reasoning::Never) | Self::Coder | Self::CoderNext => "",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_model_is_known_by_its_architecture_and_its_names() {
        let next = |names: &[&str]| Dialect::of("qwen3next", names);
        let general = |reasoning| Some(Dialect::General(reasoning));
        assert_eq!(next(&["Qwen3 Coder Next", "x:latest"]), Some(Dialect::CoderNext));
        assert_eq!(next(&["x", "my-coder:latest"]), Some(Dialect::CoderNext));
        assert_eq!(Dialect::of("qwen3moe", &["Qwen3 Coder 30B A3B Instruct"]), Some(Dialect::Coder));
        assert_eq!(next(&["Qwen3 Next 80B A3B Thinking"]), general(Reasoning::Always));
        assert_eq!(next(&["qwen3-next:80b-a3b-thinking-q4_K_M"]), general(Reasoning::Always));
        assert_eq!(next(&["Qwen3 Next 80B A3B Instruct", "thinking-coder"]), general(Reasoning::Never));
        assert_eq!(Dialect::of("qwen3moe", &["Qwen3 30B A3B"]), general(Reasoning::Either));
        assert_eq!(Dialect::of("llama", &["Thinking Coder"]), None);
    }

    #[test]
    fn only_a_model_that_has_to_think_is_let_to() {
        let opening = |reasoning, thinks| Dialect::General(reasoning).opening(thinks);
        assert_eq!([true, false].map(|thinks| opening(Reasoning::Always, thinks)), [thought::BEGUN, thought::DONE]);
        assert_eq!([true, false].map(|thinks| opening(Reasoning::Either, thinks)), [thought::SKIPPED; 2]);
        assert_eq!([opening(Reasoning::Never, true), Dialect::Coder.opening(true)], [""; 2]);
    }
}
