//! How this application talks to the programs around it.

mod anthropic;
mod browser;
mod draft;
mod endpoint;
mod lately;
mod lines;
pub mod ollama;
mod openai;
mod qwen_guard;
mod runner;
pub mod speech;

pub use anthropic::Anthropic;
pub use browser::Browser;
pub use endpoint::{Address, Endpoint};
pub use ollama::Ollama;
pub use openai::OpenAi;
pub use qwen_guard::QwenGuard;
pub use runner::Runner;
pub use speech::{Seat, Speech};
