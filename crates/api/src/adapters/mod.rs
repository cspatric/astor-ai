//! How this application talks to the programs around it.

mod endpoint;
mod ndjson;
pub mod ollama;
mod runner;
pub mod speech;

pub use endpoint::{Address, Endpoint};
pub use ollama::Ollama;
pub use runner::Runner;
pub use speech::{Seat, Speech};
