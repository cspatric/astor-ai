//! An answer while it comes in.
//!
//! A model that thinks is only asked for as much as it may think. When it has not
//! ended by then, the thought is ended for it, and it is asked to go on from there.
//! So it is when Ollama gives up on a drawing. For everybody else, that is still one
//! answer.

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
    dialect::{Dialect, Reasoning},
    prompt::shows_calls,
    repetition::Watch,
    thought::{Parts, Splitter},
};

/// How often to go on after Ollama has given up on an answer.
const MOST_INTERRUPTIONS: u32 = 12;

/// How a request ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum End {
    Stopped(StopReason),
    /// Ollama does not let a model write the same thing more than 30 times in a row,
    /// which is what drawings and wide tables are made of. Astor has its own idea of
    /// what a loop is.
    Interrupted,
}

pub struct Answer {
    splitter: Splitter,
    assembler: Assembler,
    repetition: Watch,
    /// All that comes after the prompt, just as the model has it.
    raw: String,
    dialect: Dialect,
    /// Whether it thinks first.
    thinks: bool,
    phase: Option<Phase>,
    /// When it began to think.
    began: Option<Instant>,
    usage: Usage,
    /// What was written before the current request.
    written: u32,
    max_tokens: u32,
    /// How much of that it may think. None, once it no longer does.
    thinking_tokens: u32,
    /// How many more times it may be interrupted.
    patience: u32,
}

impl Answer {
    pub fn new(dialect: Dialect, request: &Request) -> Self {
        // Astor asks for a word or two, and what has to be in a format cannot begin
        // with a thought.
        let has_time = !matches!(request.purpose, Purpose::Chore) && request.format.is_none();
        let thinks = dialect.reasoning() != Reasoning::Never && has_time && request.thinking_tokens > 0;
        let opening = dialect.opening(thinks);
        let may_quote = shows_calls(request.system.as_deref(), &request.messages);
        Self {
            splitter: Splitter::after(opening),
            assembler: Assembler::new(request.tools.clone(), dialect.calls(), may_quote),
            repetition: Watch::default(),
            raw: opening.to_owned(),
            dialect,
            thinks,
            phase: None,
            began: None,
            usage: Usage::default(),
            written: 0,
            max_tokens: request.max_tokens,
            thinking_tokens: if thinks { request.thinking_tokens } else { 0 },
            // What has to be in a format would begin again instead of going on.
            patience: if request.format.is_none() { MOST_INTERRUPTIONS } else { 0 },
        }
    }

    /// What the model has to go on from, after the prompt.
    pub fn raw(&self) -> &str {
        &self.raw
    }

    pub fn thinks(&self) -> bool {
        self.thinks
    }

    pub fn has_begun(&self) -> bool {
        self.usage.output_tokens > 0
    }

    /// How many tokens to ask for now. Whatever it thinks, it does first.
    pub fn room(&self) -> u32 {
        let limit = if self.thinking_tokens > 0 { self.max_tokens.min(self.thinking_tokens) } else { self.max_tokens };
        limit.saturating_sub(self.usage.output_tokens)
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
            // The prompt had what was written before. How much of it the first request
            // had to read, only that one could tell.
            self.usage.input_tokens = usage.input_tokens.saturating_sub(self.written);
            self.usage.cached_tokens = if self.written == 0 { usage.cached_tokens } else { 0 };
        }
        self.usage.output_tokens = self.written + usage.output_tokens;
    }

    /// Why the answer ends here, or nothing when the model has to be asked to go on
    /// from where it stopped.
    pub fn settle(&mut self, end: End, on_written: OnWritten<'_>) -> Option<StopReason> {
        let has_advanced = self.usage.output_tokens > self.written;
        self.written = self.usage.output_tokens;
        let stop = match end {
            End::Stopped(stop) => stop,
            End::Interrupted if !has_advanced || self.patience == 0 => StopReason::Repetition,
            End::Interrupted => {
                self.patience -= 1;
                if !self.splitter.is_thinking() {
                    // It was done thinking, so that limit is of no use any more.
                    self.thinking_tokens = 0;
                }
                if self.room() > 0 {
                    return None;
                }
                StopReason::MaxTokens
            }
        };
        let had_a_limit = std::mem::take(&mut self.thinking_tokens) > 0;
        if self.splitter.is_thinking() {
            let parts = self.splitter.stop();
            self.take(parts, on_written);
            self.raw.push_str(&self.dialect.enough());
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
            // It may well say what it has thought over many times.
            self.repetition = Watch::default();
            on_written(Written::Phase(phase));
        }
    }
}
