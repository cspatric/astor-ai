//! What sets one family of models apart from the next. To speak with one more, it
//! begins here.

use astor_core::domain::prompt::{Block, Message, Tool};

use super::{
    parser::Syntax,
    prompt::{coder, general, glm, qwen35},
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
    /// Qwen3.5, which also sees.
    Qwen35,
    /// Qwen3.8, which differs in what it is told about its earlier answers.
    Qwen38,
    /// GLM-4.7-Flash.
    Glm,
}

/// Whether a model thinks before it answers.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Reasoning {
    /// It knows no other way, although it can be made to believe that it has.
    Always,
    /// It can do both, and has to be told.
    Either,
    #[default]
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
            // The two of them have the same architecture.
            "qwen35" | "qwen35moe" => {
                let is_later = names.iter().any(|name| name.contains("3.8"));
                return Some(if is_later { Self::Qwen38 } else { Self::Qwen35 });
            }
            // There is only one of these.
            "glm4moelite" => return Some(Self::Glm),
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

    pub fn reasoning(self) -> Reasoning {
        match self {
            Self::Coder | Self::CoderNext => Reasoning::Never,
            Self::General(reasoning) => reasoning,
            Self::Qwen35 | Self::Qwen38 | Self::Glm => Reasoning::Either,
        }
    }

    /// Whether its prompt has a place for pictures. The model needs eyes as well.
    pub fn sees(self) -> bool {
        matches!(self, Self::Qwen35 | Self::Qwen38)
    }

    /// Whether its models were made to program.
    pub fn codes(self) -> bool {
        matches!(self, Self::Coder | Self::CoderNext)
    }

    pub fn calls(self) -> Syntax {
        match self {
            Self::Coder | Self::CoderNext | Self::Qwen35 | Self::Qwen38 => Syntax::Tags,
            Self::General(_) => Syntax::Json,
            Self::Glm => Syntax::Pairs,
        }
    }

    /// What to call its models when they do not say it, if there is only one.
    pub fn only_name(self) -> Option<&'static str> {
        (self == Self::Glm).then_some("GLM 4.7 Flash")
    }

    /// What only comes after the end of an answer.
    pub fn stops(self) -> &'static [&'static str] {
        match self {
            Self::Glm => &["<|user|>", "<|observation|>", "<|system|>", "<|endoftext|>", "<tool_response>"],
            _ => &["<|im_start|>", "<|im_end|>", "<|endoftext|>", "<tool_response>"],
        }
    }

    /// What the people who made the model recommend, which depends on whether it
    /// thinks before that answer.
    pub fn sampling(self, thinks: bool) -> Sampling {
        let plain = Sampling { temperature: Some(0.7), top_p: Some(0.8), top_k: Some(20) };
        let thoughtful = |temperature| Sampling { temperature: Some(temperature), top_p: Some(0.95), top_k: Some(20) };
        match self {
            Self::Coder | Self::CoderNext => Sampling::default(),
            Self::General(Reasoning::Either) | Self::Qwen35 | Self::Qwen38 if !thinks => plain,
            Self::General(_) => thoughtful(0.6),
            Self::Qwen35 | Self::Qwen38 => thoughtful(1.0),
            // They recommend 1.0 for most tasks. Cooler, it gets fewer details wrong
            // when it answers right away.
            Self::Glm if !thinks => Sampling { temperature: Some(0.3), top_p: Some(0.95), top_k: None },
            Self::Glm => Sampling { top_k: None, ..thoughtful(1.0) },
        }
    }

    /// The conversation as the chat template of the model writes it, up to where the
    /// model goes on.
    pub fn render(self, system: Option<&str>, tools: &[Tool], messages: &[Message]) -> String {
        let mut out = String::with_capacity(8192);
        match self {
            Self::Coder | Self::CoderNext => coder::render(&mut out, self, system, tools, messages),
            Self::General(_) => general::render(&mut out, system, tools, messages),
            Self::Qwen35 | Self::Qwen38 => qwen35::render(&mut out, self, system, tools, messages),
            Self::Glm => glm::render(&mut out, system, tools, messages),
        }
        out.push_str(if self == Self::Glm { glm::ANSWER } else { "<|im_start|>assistant\n" });
        out
    }

    /// The same up to where the words of the last message go, for when they are still
    /// to come. It has to be the very start of what the model reads once they have.
    pub fn render_open(self, system: Option<&str>, tools: &[Tool], messages: &[Message]) -> String {
        /// Stands for them. It is in no text, and nobody takes it for a space.
        const WORDS: &str = "\u{1}";
        let mut messages = messages.to_vec();
        if let Some(last) = messages.last_mut() {
            last.blocks.push(Block::text(WORDS));
        }
        let mut prompt = self.render(system, tools, &messages);
        prompt.truncate(prompt.rfind(WORDS).unwrap_or(prompt.len()));
        prompt
    }

    /// How the answer begins, before the model writes anything.
    pub fn opening(self, thinks: bool) -> &'static str {
        match self.reasoning() {
            _ if self == Self::Glm => {
                if thinks {
                    thought::OPEN
                } else {
                    thought::CLOSE
                }
            }
            Reasoning::Never => "",
            _ if thinks => thought::BEGUN,
            Reasoning::Always => thought::DONE,
            Reasoning::Either => thought::SKIPPED,
        }
    }

    /// Ends a thought that has gone on for too long, with the space that the model
    /// leaves around the tag.
    pub fn enough(self) -> String {
        let (before, after) = if self == Self::Glm { ("", "") } else { ("\n", "\n\n") };
        [thought::ENOUGH, before, thought::CLOSE, after].concat()
    }
}

#[cfg(test)]
mod tests {
    use astor_core::domain::prompt::Role;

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
        assert_eq!(Dialect::of("qwen35", &["Qwen3.5 9B Base", "qwen3.5:9b"]), Some(Dialect::Qwen35));
        assert_eq!(Dialect::of("qwen35", &["Huihui-Qwen3.8", "x:27b"]), Some(Dialect::Qwen38));
        assert_eq!(Dialect::of("glm4moelite", &["x-coder:latest"]), Some(Dialect::Glm));
        assert_eq!(Dialect::of("llama", &["Thinking Coder"]), None);
    }

    #[test]
    fn what_is_read_ahead_is_the_start_of_what_comes_next() {
        let user = |blocks: &[&str]| Message {
            role: Role::User,
            blocks: blocks.iter().map(|text| Block::text(*text)).collect(),
            raw: None,
        };
        let answer = Message { role: Role::Assistant, ..user(&["Hello."]) };
        let either = Dialect::General(Reasoning::Either);
        for dialect in [Dialect::Coder, Dialect::CoderNext, either, Dialect::Qwen35, Dialect::Qwen38, Dialect::Glm] {
            for (before, notes) in
                [(vec![], vec!["<context>\nToday\n</context>"]), (vec![user(&["Hi."]), answer.clone()], vec![])]
            {
                let with = |more: &[&str]| [before.clone(), vec![user(&[&notes, more].concat())]].concat();
                let ahead = dialect.render_open(Some("Be brief."), &[], &with(&[]));
                let whole = dialect.render(Some("Be brief."), &[], &with(&["Fix <b>it</b>."]));
                let rest = whole.strip_prefix(&ahead).unwrap_or_else(|| panic!("{dialect:?}: {ahead:?} {whole:?}"));
                assert!(rest.starts_with("Fix <b>it</b>."), "{dialect:?}: {rest:?}");
            }
        }
    }

    #[test]
    fn a_model_is_told_whether_to_think_in_its_own_way() {
        let openings = |dialect: Dialect| [true, false].map(|thinks| dialect.opening(thinks));
        assert_eq!(openings(Dialect::General(Reasoning::Always)), [thought::BEGUN, thought::DONE]);
        for can_do_both in [Dialect::General(Reasoning::Either), Dialect::Qwen35, Dialect::Qwen38] {
            assert_eq!(openings(can_do_both), [thought::BEGUN, thought::SKIPPED]);
        }
        assert_eq!(openings(Dialect::Glm), [thought::OPEN, thought::CLOSE]);
        for never in [Dialect::General(Reasoning::Never), Dialect::Coder, Dialect::CoderNext] {
            assert_eq!(openings(never), [""; 2]);
        }
    }
}
