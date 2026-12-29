//! Listens and speaks, without sending anything out of this computer.
//!
//! It comes with English. For another language, implement
//! [`Language`](language::Language) in a crate of your own, and give it to
//! [`run`] in its `main`, before or after the ones you want to keep.

mod card;
mod ears;
mod http;
pub mod language;
mod lazy;
mod listen;
mod samples;
mod service;
mod voice;
mod wav;

pub use service::run;
