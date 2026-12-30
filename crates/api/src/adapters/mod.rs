//! How this application talks to the programs around it.

mod anthropic;
mod browser;
pub mod computer;
mod draft;
mod endpoint;
mod helper;
mod lately;
mod lines;
pub mod ollama;
mod openai;
mod painter;
mod qwen_embedding;
mod qwen_guard;
mod qwen_reranker;
mod runner;
pub mod speech;

pub use anthropic::Anthropic;
pub use browser::Browser;
pub use computer::ThisComputer;
pub use endpoint::{Address, Endpoint};
pub use ollama::Ollama;
pub use openai::OpenAi;
pub use painter::{Easel, LonePainter};
pub use qwen_embedding::QwenEmbedding;
pub use qwen_guard::QwenGuard;
pub use qwen_reranker::QwenReranker;
pub use runner::Runner;
pub use speech::{Seat, Speech};
