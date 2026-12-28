//! How this application talks to the programs around it.

mod endpoint;
mod ndjson;
mod runner;
pub mod speech;

pub use endpoint::{Address, Endpoint};
pub use runner::Runner;
pub use speech::Speech;
