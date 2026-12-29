//! What each effort level changes. Most models here do not think before they
//! answer, so more effort has to buy something real: looking at more, planning
//! first, more steps, and reviewing the work before calling it done. The ones that
//! do think also get more time for it.

use crate::domain::conversation::Effort;

const LOW: &str =
    "For this request, be quick: read only what is indispensable, make the smallest change that solves it, and stop.";

const HIGH: &str = "For this request, take your time and be thorough:
- If it needs changes, look at every file involved first, then write a short numbered plan, then carry it out.
- Handle edge cases and errors, not only the common path.
- After the last change, check the result: run the tests or the program if there is a way to.
- If it is a question, reason step by step before you conclude. If it is small talk, just answer.";

const MAX: &str = "- Before a plan for changes, compare two ways of doing them and choose the better one.
- Search for every other place the change affects, such as callers, tests, and documentation, and update them.";

const REVIEW: &str = "Before you finish, review your own work. These are all the changes made for this request:

{changes}

Compare them with what was asked. Look for bugs, missing cases, broken references, leftovers, and anything asked for that is still missing. Read the code around the changes, or run the tests, if that helps. If something is wrong, fix it by calling functions, and then say in one to three sentences what you corrected. Do not change what already works: no polishing, reordering, or extras that nobody asked for. If nothing is wrong, answer with one short sentence saying that you reviewed it and it is right, in the user's language.";

impl Effort {
    pub fn max_steps(self) -> usize {
        match self {
            Self::Low => 15,
            Self::Medium => 40,
            Self::High => 80,
            Self::Max => 150,
        }
    }

    /// How many searches and pages are plenty for one answer. Small models go on
    /// looking long after they have found it, and somebody is waiting.
    pub fn plenty_of_lookups(self) -> usize {
        match self {
            Self::Low => 2,
            Self::Medium => 4,
            Self::High => 8,
            Self::Max => 16,
        }
    }

    /// How many tokens a model may spend thinking before each answer. Left alone,
    /// it may go on for minutes.
    pub fn thinking_tokens(self) -> u32 {
        match self {
            Self::Low => 256,
            Self::Medium => 1024,
            Self::High => 3072,
            Self::Max => 8192,
        }
    }

    /// Whether a model that can also answer at once should think first.
    pub fn is_worth_a_thought(self) -> bool {
        matches!(self, Self::High | Self::Max)
    }

    /// How many times the model is asked to go over what it changed.
    pub fn reviews(self) -> usize {
        match self {
            Self::Low | Self::Medium => 0,
            Self::High => 1,
            Self::Max => 2,
        }
    }

    /// One part in this many of the context window may go to one tool result.
    pub fn tool_output_share(self) -> u32 {
        match self {
            Self::Low => 10,
            Self::Medium | Self::High => 5,
            Self::Max => 4,
        }
    }

    pub fn guidance(self) -> Option<String> {
        match self {
            Self::Low => Some(LOW.to_owned()),
            Self::Medium => None,
            Self::High => Some(HIGH.to_owned()),
            Self::Max => Some(format!("{HIGH}\n{MAX}")),
        }
    }
}

pub fn review_request(changes: &str) -> String {
    REVIEW.replace("{changes}", changes)
}
