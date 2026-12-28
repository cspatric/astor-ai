//! The rules of Astor, free of any technology: what a conversation is, what
//! the model may do and with whose permission, what it gets to see, and what is
//! worth remembering about the user. Nothing here does I/O.

#[macro_use]
mod words;

pub mod change;
pub mod conversation;
pub mod diff;
pub mod effort;
pub mod memory;
pub mod message;
pub mod model;
pub mod output;
pub mod problem;
pub mod prompt;
pub mod run;
pub mod settings;
pub mod text;
pub mod title;
pub mod tools;

pub use problem::{Kind, Problem};
pub use words::UnknownWord;
