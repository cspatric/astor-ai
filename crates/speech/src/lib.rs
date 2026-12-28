//! Listens and speaks, without sending anything out of this computer.
//!
//! It comes with English. For another language, implement
//! [`Language`](language::Language) in a crate of your own, and give it to
//! [`run`] in its `main`.

mod ears;
pub mod language;
mod lazy;
mod listen;
mod samples;
mod voice;
mod wav;

