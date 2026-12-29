//! What Astor is and does, free of any technology.
//!
//! - [`domain`]: the rules. Plain data and functions, without I/O.
//! - [`ports`]: what the rest needs from the outside world, as small traits.
//! - [`agent`]: the loop that lets a model act.
//! - [`conversations`]: what a person can ask of a conversation.
//! - [`memory`]: getting to know the user, and telling new conversations.
//! - [`recall`]: finding what was said in other conversations.
//! - [`jobs`]: background work, and the worker that runs it.
//! - [`gateway`]: one door to every model, whoever serves it.
//! - [`router`]: who answers, when the user leaves the choice to Astor.
//! - [`guarded`]: what is asked and answered goes through it, both ways.
//! - [`sighted`]: has pictures seen, or told to the models that cannot see.
//! - [`mod@line`]: who gets to use the graphics card next.
//! - [`room`]: makes a voice fit in it.
//!
//! Drivers and frameworks live in other crates, which depend on this one and
//! never the other way around. The one thing shared with the outside is
//! `astor-protocol`, the vocabulary of the tools, which the runner speaks too.

pub mod agent;
pub mod conversations;
pub mod domain;
pub mod follow;
pub mod gateway;
pub mod guarded;
pub mod jobs;
pub mod line;
pub mod memory;
pub mod ports;
pub mod recall;
pub mod recorder;
pub mod room;
pub mod router;
pub mod sighted;
pub mod stop;
#[cfg(any(test, feature = "testing"))]
pub mod testing;
