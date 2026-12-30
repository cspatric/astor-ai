//! What the user can adjust, and the limits of each choice.

use std::{collections::BTreeMap, ops::RangeInclusive, time::Duration};

use serde::{Deserialize, Serialize};

use crate::domain::{
    Problem,
    conversation::{Effort, Mode},
    guardrails::GuardrailSettings,
    model::Model,
    tools::Reach,
};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
#[allow(clippy::struct_excessive_bools, reason = "each one is a switch of its own")]
pub struct Settings {
    pub user_name: String,
    pub custom_instructions: String,
    /// What new conversations have. Without it, Astor chooses for each message.
    pub default_model: Option<String>,
    pub default_mode: Mode,
    pub default_effort: Effort,
    /// Context window by model id, where it differs from the model's own.
    pub context_windows: BTreeMap<String, u32>,
    /// Percentage of the window that a conversation may fill before its start
    /// is summarized.
    pub summarize_at: u32,
    /// For the program in front of the API: send a dictated message as soon as it
    /// is transcribed. Nothing here uses it.
    pub send_after_dictation: bool,
    /// Who understands speech, in the languages that more than one transcriber
    /// knows. Without a choice, it is the best one for each language.
    pub transcriber: Option<String>,
    /// Who reads the answers, for each language by its two letters. Without a
    /// choice, it is the first voice there is.
    pub voices: BTreeMap<String, String>,
    /// Minutes without use after which the model and the voice leave the memory
    /// and the graphics card.
    pub release_after: u32,
    /// Keep what the user tells about themselves, for the next conversations.
    pub learn_about_me: bool,
    /// Let the agent search the web and read pages.
    pub web_access: bool,
    /// Let the agent find what was said in other conversations.
    pub recall_conversations: bool,
    pub guardrails: GuardrailSettings,
    pub roles: Roles,
}

/// Who does what, by the id of the model. Without a choice it is the most fitting
/// one on this computer.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Roles {
    /// Programs, and works in the folder.
    pub code: Option<String>,
    /// Reasons about what is hard, before it answers.
    pub thinking: Option<String>,
    /// Talks about everything else.
    pub talk: Option<String>,
    /// Looks at pictures, for itself and for the models that cannot.
    pub sight: Option<String>,
    /// Knows how computers are attacked, and how they are kept safe.
    pub security: Option<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            user_name: String::new(),
            custom_instructions: String::new(),
            default_model: None,
            default_mode: Mode::default(),
            default_effort: Effort::default(),
            context_windows: BTreeMap::new(),
            summarize_at: 65,
            send_after_dictation: false,
            transcriber: None,
            voices: BTreeMap::new(),
            release_after: 1,
            learn_about_me: true,
            web_access: true,
            recall_conversations: true,
            guardrails: GuardrailSettings::default(),
            roles: Roles::default(),
        }
    }
}

impl Settings {
    pub const MAX_INSTRUCTIONS: usize = 4000;

    /// How much of the window may fill up before the summary.
    pub const SUMMARIZE_AT: RangeInclusive<u32> = 40..=80;

    /// Up to a working day.
    pub const RELEASE_AFTER: RangeInclusive<u32> = 1..=480;

    /// How long what was used stays ready for the next time.
    pub fn linger(&self) -> Duration {
        Duration::from_mins(self.release_after.into())
    }

    /// The voices chosen, whatever their language.
    pub fn voices(&self) -> Vec<String> {
        self.voices.values().filter(|voice| !voice.is_empty()).cloned().collect()
    }

    /// Where a model may look. What was said to the ones on this computer stays there.
    pub fn reach(&self, model: &Model) -> Reach {
        Reach { internet: self.web_access, conversations: self.recall_conversations && !model.is_remote }
    }

    /// The model with the window that the user chose for it.
    pub fn apply_to(&self, model: Model) -> Model {
        let chosen = self.context_windows.get(&model.id).copied();
        model.with_context(chosen)
    }

    pub fn check(&self) -> Result<(), Problem> {
        if self.custom_instructions.chars().count() > Self::MAX_INSTRUCTIONS {
            let message = format!("The instructions can have up to {} characters.", Self::MAX_INSTRUCTIONS);
            return Err(Problem::invalid("instructions_too_long", message).with("max", Self::MAX_INSTRUCTIONS));
        }
        if !Self::SUMMARIZE_AT.contains(&self.summarize_at) {
            let (min, max) = (*Self::SUMMARIZE_AT.start(), *Self::SUMMARIZE_AT.end());
            let message = format!("The automatic summary must happen between {min}% and {max}% of the context.");
            return Err(Problem::invalid("summary_out_of_range", message).with("min", min).with("max", max));
        }
        if !Self::RELEASE_AFTER.contains(&self.release_after) {
            let (min, max) = (*Self::RELEASE_AFTER.start(), *Self::RELEASE_AFTER.end());
            let message = format!("The memory can be released after {min} to {max} minutes without use.");
            return Err(Problem::invalid("release_out_of_range", message).with("min", min).with("max", max));
        }
        if self.context_windows.values().any(|window| *window < Model::SMALLEST_CONTEXT) {
            let message = format!("The context needs at least {} tokens.", Model::SMALLEST_CONTEXT);
            return Err(Problem::invalid("context_too_small", message).with("min", Model::SMALLEST_CONTEXT));
        }
        self.guardrails.check()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn choices_out_of_range_are_explained() {
        let code = |change: fn(&mut Settings)| {
            let mut settings = Settings::default();
            change(&mut settings);
            settings.check().err().map(|problem| problem.code)
        };
        assert_eq!(code(|_| {}), None);
        assert_eq!(code(|s| s.custom_instructions = "x".repeat(4001)).as_deref(), Some("instructions_too_long"));
        assert_eq!(code(|s| s.summarize_at = 90).as_deref(), Some("summary_out_of_range"));
        assert_eq!(code(|s| s.release_after = 0).as_deref(), Some("release_out_of_range"));
        let tiny = |s: &mut Settings| s.context_windows = [("m".to_owned(), 10)].into();
        assert_eq!(code(tiny).as_deref(), Some("context_too_small"));
    }

    #[test]
    fn what_was_said_here_is_not_for_a_model_elsewhere() {
        let near = Model::named("near");
        let far = Model { is_remote: true, ..Model::named("far") };
        let on = Settings::default();
        let off = Settings { recall_conversations: false, ..Settings::default() };
        let reaches = [(&on, &near), (&on, &far), (&off, &near)].map(|(settings, model)| settings.reach(model));
        assert_eq!(
            reaches.map(|reach| (reach.internet, reach.conversations)),
            [(true, true), (true, false), (true, false)]
        );
    }

    #[test]
    fn settings_saved_by_an_older_version_still_open() {
        let old: Settings = serde_json::from_str(r#"{"user_name":"Ana","unknown":1}"#).unwrap();
        assert_eq!((old.user_name.as_str(), old.summarize_at, old.learn_about_me), ("Ana", 65, true));
    }
}
