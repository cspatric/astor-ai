//! The rules of Astor, free of any technology: what a conversation is, what
//! the model may do and with whose permission, what it gets to see, and what is
//! worth remembering about the user. Nothing here does I/O.

#[macro_use]
mod words;

pub mod problem;
pub mod text;

pub use problem::{Kind, Problem};
pub use words::UnknownWord;
