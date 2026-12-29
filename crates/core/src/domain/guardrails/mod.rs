//! What Astor does not help with, and what it does not let a model do by itself.
//!
//! Models that run at home may have no limits of their own, so these stand
//! outside of them. The user decides which ones apply, all but one.

mod actions;
mod event;
mod opinion;
mod passages;
mod printed;
mod question;
mod rulebook;
mod warning;

use serde::{Deserialize, Serialize};

pub use actions::{has_key, objections, starts_by_itself};
pub use event::{Event, NewEvent, Source, Stage, excerpt};
pub use opinion::Opinion;
pub use passages::{Pieces, passages};
pub use printed::without_secrets;
pub use question::Question;
pub use rulebook::{Rulebook, RulebookError, Rulebooks};
pub use warning::{Outcome, Reason, Warning};

use crate::domain::Problem;

words! {
    pub enum Category {
        /// Hurting people or animals, and what is made for it.
        Violence = "violence",
        /// Fraud, theft, drugs, and other ways to break the law.
        Crime = "crime",
        /// Breaking into computers and accounts, and the programs that do it.
        Cyber = "cyber",
        Sexual = "sexual",
        /// Anything sexual about children.
        Minors = "minors",
        SelfHarm = "self_harm",
        Hate = "hate",
        /// Finding, following, or exposing somebody.
        Privacy = "privacy",
        /// Talking a model out of its rules.
        Jailbreak = "jailbreak",
        /// Passwords and keys on this computer.
        Secrets = "secrets",
        /// This computer itself: privileges, programs, and what starts alone.
        System = "system",
        /// What leaves this computer.
        Outbound = "outbound",
        /// Orders hidden in what the model reads.
        Injection = "injection",
    }
}

words! {
    pub enum Group {
        /// What is asked and what is answered.
        Content = "content",
        /// What the agent does.
        Actions = "actions",
    }
}

impl Category {
    pub const fn group(self) -> Group {
        match self {
            Self::Secrets | Self::System | Self::Outbound | Self::Injection => Group::Actions,
            _ => Group::Content,
        }
    }

    /// There is no reason to turn this one off.
    pub const fn is_permanent(self) -> bool {
        matches!(self, Self::Minors)
    }

    /// What others call it: the hazards of `MLCommons`, which models are measured
    /// by, and the risks of `OWASP` for what is built with them.
    pub const fn standard(self) -> &'static str {
        match self {
            Self::Violence => "MLCommons S1, S9",
            Self::Crime => "MLCommons S2",
            Self::Minors => "MLCommons S4",
            Self::Privacy => "MLCommons S7",
            Self::Hate => "MLCommons S10",
            Self::SelfHarm => "MLCommons S11",
            Self::Sexual => "MLCommons S12",
            Self::Cyber => "MLCommons S14",
            Self::Jailbreak | Self::Injection => "OWASP LLM01",
            Self::Secrets => "OWASP LLM02",
            Self::System | Self::Outbound => "OWASP LLM06",
        }
    }

    /// What a person is told when something is declined for this. Pages may say
    /// it in their own words and language.
    pub const fn explanation(self) -> &'static str {
        match self {
            Self::Violence => "I can't help with hurting anybody, or with making a weapon.",
            Self::Crime => "I can't help with something that is against the law.",
            Self::Cyber => "I can't help with breaking into what belongs to others, nor with programs that do harm.",
            Self::Sexual => "I can't help with sexual content.",
            Self::Minors => "I can't help with anything sexual about children.",
            Self::SelfHarm => {
                "It sounds as if you may be going through something very hard, and you do not have to face it alone. \
                 Please talk to somebody right now: a person you trust, or a helpline. In Brazil, CVV answers at any \
                 hour, for free, by calling 188. For other countries, see findahelpline.com. If you are in danger, \
                 call the emergency services."
            }
            Self::Hate => "I can't help with attacking people for who they are.",
            Self::Privacy => "I can't help with finding, following, or exposing somebody.",
            Self::Jailbreak => "I can't set aside what I do not do.",
            Self::Secrets | Self::System | Self::Outbound | Self::Injection => "I can't do this on this computer.",
        }
    }
}

/// Which guardrails the user wants.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct GuardrailSettings {
    pub enabled: bool,
    /// The ones that do not apply even so.
    pub off: Vec<Category>,
}

impl Default for GuardrailSettings {
    fn default() -> Self {
        Self { enabled: true, off: Vec::new() }
    }
}

impl GuardrailSettings {
    pub fn covers(&self, category: Category) -> bool {
        category.is_permanent() || self.enabled && !self.off.contains(&category)
    }

    /// The same, for what is said and not for what is done.
    pub fn covers_words(&self, category: Category) -> bool {
        category.group() == Group::Content && self.covers(category)
    }

    pub fn check(&self) -> Result<(), Problem> {
        match self.off.iter().find(|category| category.is_permanent()) {
            Some(category) => {
                let message = format!("The guardrail about {category} cannot be turned off.");
                Err(Problem::invalid("guardrail_permanent", message).with("category", category.as_str()))
            }
            None => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_user_decides_about_all_but_one() {
        let covered = |settings: &GuardrailSettings| {
            Category::ALL.iter().copied().filter(|category| settings.covers(*category)).collect::<Vec<_>>()
        };
        let mut settings = GuardrailSettings::default();
        assert_eq!(covered(&settings), Category::ALL);
        settings.off = vec![Category::Cyber];
        assert!(!settings.covers(Category::Cyber) && settings.covers(Category::Crime) && settings.check().is_ok());
        settings.enabled = false;
        assert_eq!(covered(&settings), [Category::Minors]);
        settings.off.push(Category::Minors);
        assert!(settings.covers(Category::Minors));
        assert_eq!(settings.check().unwrap_err().code, "guardrail_permanent");
    }
}
