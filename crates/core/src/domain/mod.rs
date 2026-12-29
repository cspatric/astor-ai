//! The rules of Astor, free of any technology: what a conversation is, what
//! the model may do and with whose permission, what it gets to see, and what is
//! worth remembering about the user. Nothing here does I/O.

#[macro_use]
mod words;

pub mod addresses;
pub mod budget;
pub mod change;
pub mod computer;
pub mod conversation;
pub mod diagram;
pub mod diff;
pub mod effort;
pub mod file;
pub mod guardrails;
pub mod meaning;
pub mod memory;
pub mod message;
pub mod model;
pub mod notes;
pub mod output;
mod patterns;
pub mod picture;
mod plain;
pub mod problem;
pub mod progress;
pub mod promise;
pub mod prompt;
pub mod recall;
pub mod routing;
pub mod run;
pub mod settings;
pub mod sorter;
pub mod text;
pub mod thread;
pub mod title;
pub mod tools;
pub mod transcript;
pub mod unasked;
pub mod web;

pub use problem::{Kind, Problem};
pub use words::UnknownWord;
