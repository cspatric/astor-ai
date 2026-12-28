//! Astor as a program: the API that pages use, the worker that answers, and the
//! clients of everything around them. What they do is decided in `astor_core`.

pub mod adapters;
pub mod config;
pub mod http;
pub mod lexicons;
pub mod parts;
pub mod telemetry;
