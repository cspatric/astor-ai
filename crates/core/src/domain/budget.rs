//! How the context window is shared by the prompt, the tools, and the answer.

use crate::domain::{
    conversation::Effort,
    model::Model,
    prompt::{Message, Tool},
};

const FIRST_GUESS_CHARS_PER_TOKEN: f64 = 3.2;

#[derive(Debug, Clone, Copy)]
pub struct Budget {
    window: u32,
    summarize_at: u32,
    longest_answer: u32,
    thinks: bool,
    effort: Effort,
    chars_per_token: f64,
}

impl Budget {
    pub fn new(model: &Model, summarize_at: u32, effort: Effort) -> Self {
        Self {
            window: model.context_window,
            summarize_at,
            longest_answer: model.max_output_tokens,
            thinks: model.thinks || (model.can_think && effort.is_worth_a_thought()),
            effort,
            chars_per_token: FIRST_GUESS_CHARS_PER_TOKEN,
        }
    }

    /// With time to think for whoever can, even at an effort that saves it.
    #[must_use]
    pub const fn for_a_hard_question(self, model: &Model) -> Self {
        Self { thinks: model.thinks || model.can_think, ..self }
    }

    /// Follows changes made while the agent works, keeping what it has learned.
    #[must_use]
    pub fn or_as_learned_by(self, earlier: Option<&Self>) -> Self {
        Self { chars_per_token: earlier.map_or(self.chars_per_token, |earlier| earlier.chars_per_token), ..self }
    }

    /// Prompts larger than this get summarized first.
    pub fn prompt_limit(&self) -> u32 {
        self.window / 100 * self.summarize_at
    }

    /// Room for an answer after a prompt of this many characters.
    pub fn answer_tokens(&self, prompt_chars: usize) -> u32 {
        const SMALLEST: u32 = 512;
        (self.window / 4).min(self.longest_answer).min(self.left(prompt_chars)).max(SMALLEST)
    }

    /// How much of what is `wanted` the model may think before that answer. As much
    /// room has to be left for the answer itself.
    pub fn thinking_tokens(&self, wanted: u32, prompt_chars: usize) -> u32 {
        /// With fewer than this, it is told to stop as soon as it begins.
        const FEWEST: u32 = 64;
        let tokens = wanted.min(self.left(prompt_chars) / 2);
        if self.thinks && tokens >= FEWEST { tokens } else { 0 }
    }

    fn left(&self, prompt_chars: usize) -> u32 {
        self.window.saturating_sub(self.tokens(prompt_chars) + 128)
    }

    pub fn tool_output_bytes(&self) -> usize {
        (self.window / self.effort.tool_output_share()) as usize * 3
    }

    /// Learns the real ratio from the count reported by the model.
    pub fn calibrate(&mut self, chars: usize, tokens: u32) {
        if tokens > 500 {
            #[allow(clippy::cast_precision_loss)]
            let ratio = chars as f64 / f64::from(tokens);
            self.chars_per_token = ratio.clamp(2.0, 5.0);
        }
    }

    pub fn tokens(&self, chars: usize) -> u32 {
        #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let tokens = (chars as f64 / self.chars_per_token).ceil() as u32;
        tokens
    }
}

/// Characters in a whole prompt.
pub fn size(system: &str, tools: &[Tool], messages: &[Message]) -> usize {
    let tools: usize = tools.iter().map(|tool| tool.description.len() + tool.input_schema.to_string().len()).sum();
    system.len() + tools + messages.iter().map(Message::length).sum::<usize>()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn budget(effort: Effort) -> Budget {
        Budget::new(&Model { context_window: 16_384, ..Model::named("m") }, 65, effort)
    }

    #[test]
    fn answers_get_the_room_that_is_left() {
        let budget = budget(Effort::Medium);
        assert_eq!(budget.answer_tokens(1000), 4096);
        assert!(budget.answer_tokens(48_000) < 1400);
        assert_eq!(budget.answer_tokens(90_000), 512);
        assert!(self::budget(Effort::Low).tool_output_bytes() < budget.tool_output_bytes());
    }

    #[test]
    fn a_thought_leaves_as_much_room_for_the_answer() {
        let model = Model { context_window: 16_384, thinks: true, ..Model::named("m") };
        let budget = Budget::new(&model, 65, Effort::Medium);
        assert_eq!(budget.thinking_tokens(1024, 1000), 1024);
        assert_eq!(budget.thinking_tokens(20_000, 32_000), (16_384 - 10_000 - 128) / 2);
        assert_eq!([budget.thinking_tokens(1024, 51_900), budget.thinking_tokens(10, 1000)], [0, 0], "not worth it");
        assert_eq!(self::budget(Effort::Max).thinking_tokens(1024, 1000), 0, "it cannot");
    }

    #[test]
    fn a_hard_question_gets_a_thought_from_whoever_can() {
        let thinks = |model: &Model| {
            Budget::new(model, 65, Effort::Medium).for_a_hard_question(model).thinking_tokens(1024, 1000) > 0
        };
        assert!(thinks(&Model { can_think: true, ..Model::named("m") }));
        assert!(thinks(&Model { thinks: true, ..Model::named("m") }));
        assert!(!thinks(&Model::named("m")));
    }

    #[test]
    fn who_can_do_without_a_thought_does_unless_it_is_worth_it() {
        let model = Model { can_think: true, ..Model::named("m") };
        let thinks = |effort| Budget::new(&model, 65, effort).thinking_tokens(1024, 1000) > 0;
        let efforts = [Effort::Low, Effort::Medium, Effort::High, Effort::Max];
        assert_eq!(efforts.map(thinks), [false, false, true, true]);
    }

    #[test]
    fn the_real_count_replaces_the_guess() {
        let mut budget = budget(Effort::Medium);
        budget.calibrate(100, 40);
        assert_eq!(budget.tokens(3200), 1000, "too little text to learn from");
        budget.calibrate(4000, 1000);
        assert_eq!(budget.tokens(3200), 800);
        assert_eq!(self::budget(Effort::High).or_as_learned_by(Some(&budget)).tokens(3200), 800);
    }
}
