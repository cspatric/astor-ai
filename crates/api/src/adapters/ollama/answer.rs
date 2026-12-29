//! An answer while it comes in.
//!
//! A model that thinks is only asked for as much as it may think. When it has not
//! ended by then, the thought is ended for it, and it is asked to go on from there.
//! For everybody else, that is still one answer.

use std::time::Instant;

use astor_core::{
    domain::{
        prompt::{Block, StopReason, Usage},
        run::Phase,
    },
    ports::{Completion, OnWritten, Purpose, Request, Written},
};

use super::{
    assembler::{Assembled, Assembler},
    dialect::Dialect,
    prompt::shows_calls,
    repetition::Watch,
    thought::{self, Parts, Splitter},
};

pub struct Answer {
    splitter: Splitter,
    assembler: Assembler,
    repetition: Watch,
    /// All that comes after the prompt, just as the model has it.
    raw: String,
    phase: Option<Phase>,
    /// When it began to think.
    began: Option<Instant>,
    usage: Usage,
    /// What was written before the current request.
    written: u32,
    max_tokens: u32,
    /// How much it may still think. None, once it was told to stop.
    thinking_tokens: u32,
}

impl Answer {
    pub fn new(dialect: Dialect, request: &Request) -> Self {
        // Astor asks for a word or two, and what has to be in a format cannot begin
        // with a thought.
        let has_time = !matches!(request.purpose, Purpose::Chore) && request.format.is_none();
        let thinks = dialect.thinks() && has_time && request.thinking_tokens > 0;
        let opening = dialect.opening(thinks);
        let may_quote = shows_calls(request.system.as_deref(), &request.messages);
        Self {
            splitter: Splitter::after(opening),
            assembler: Assembler::new(request.tools.clone(), dialect.calls(), may_quote),
            repetition: Watch::default(),
            raw: opening.to_owned(),
            phase: None,
            began: None,
            usage: Usage::default(),
            written: 0,
            max_tokens: request.max_tokens,
            thinking_tokens: if thinks { request.thinking_tokens } else { 0 },
        }
    }

    /// What the model has to go on from, after the prompt.
    pub fn raw(&self) -> &str {
        &self.raw
    }

    pub fn has_begun(&self) -> bool {
        self.usage.output_tokens > 0
    }

    /// How many tokens to ask for now.
    pub fn room(&self) -> u32 {
        let left = self.max_tokens.saturating_sub(self.usage.output_tokens);
        if self.thinking_tokens > 0 { left.min(self.thinking_tokens) } else { left }
    }

    /// Takes in what came, and says when it is better to stop there.
    pub fn push(&mut self, text: &str, on_written: OnWritten<'_>) -> Option<StopReason> {
        self.usage.output_tokens += 1;
        self.raw.push_str(text);
        let parts = self.splitter.push(text);
        self.take(parts, on_written);
        if self.splitter.is_thinking() && self.thinking_tokens == 0 {
            // It was not asked to think.
            return Some(StopReason::MaxTokens);
        }
        self.repetition.push(text).then_some(StopReason::Repetition)
    }

    /// What the server counted, in the end of a request.
    pub fn count(&mut self, usage: Usage) {
        if self.usage.input_tokens == 0 {
            // The prompt had what was written before.
            self.usage.input_tokens = usage.input_tokens.saturating_sub(self.written);
            self.usage.cached_tokens = usage.cached_tokens.min(self.usage.input_tokens);
        }
        self.usage.output_tokens = self.written + usage.output_tokens;
    }

    /// Why the answer ends here, or nothing when the model has to be asked to go on
    /// from where it stopped.
    pub fn settle(&mut self, stop: StopReason, on_written: OnWritten<'_>) -> Option<StopReason> {
        self.written = self.usage.output_tokens;
        let had_a_limit = std::mem::take(&mut self.thinking_tokens) > 0;
        if self.splitter.is_thinking() {
            let parts = self.splitter.stop();
            self.take(parts, on_written);
            self.raw.push_str(thought::ENOUGH);
            self.repetition = Watch::default();
        } else if !had_a_limit || stop != StopReason::MaxTokens {
            return Some(stop);
        }
        (self.room() == 0).then_some(StopReason::MaxTokens)
    }

    pub fn finish(mut self, stop: StopReason, on_written: OnWritten<'_>) -> Completion {
        let parts = self.splitter.stop();
        self.take(parts, on_written);
        let (rest, Assembled { mut blocks, mut defects, clean }) = self.assembler.finish();
        rest.into_iter().for_each(&mut *on_written);
        if matches!(stop, StopReason::Cancelled | StopReason::Repetition) {
            blocks.retain(|block| !matches!(block, Block::ToolUse { .. }));
            defects.clear();
        }
        let called = blocks.iter().any(|block| matches!(block, Block::ToolUse { .. }));
        let stop_reason = if called && stop == StopReason::EndTurn { StopReason::ToolUse } else { stop };
        let finished = matches!(stop_reason, StopReason::EndTurn | StopReason::ToolUse);
        Completion {
            blocks,
            defects,
            raw: (clean && finished).then_some(self.raw),
            stop_reason,
            usage: self.usage,
            ..Completion::cancelled()
        }
    }

    fn take(&mut self, Parts { thought, said }: Parts, on_written: OnWritten<'_>) {
        if self.splitter.is_thinking() || !thought.is_empty() {
            self.enter(Phase::Thinking, on_written);
        }
        if !thought.is_empty() {
            self.began.get_or_insert_with(Instant::now);
            self.assembler.think(&thought).into_iter().for_each(&mut *on_written);
        }
        if !self.splitter.is_thinking()
            && let Some(began) = self.began.take()
        {
            on_written(self.assembler.end_thought(began.elapsed()));
        }
        if !said.is_empty() {
            self.enter(Phase::Writing, on_written);
            self.assembler.push(&said).into_iter().for_each(&mut *on_written);
        }
    }

    fn enter(&mut self, phase: Phase, on_written: OnWritten<'_>) {
        if self.phase.replace(phase) != Some(phase) {
            on_written(Written::Phase(phase));
        }
    }
}
