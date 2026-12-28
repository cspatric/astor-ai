//! The "hands" of Astor: the only process that touches the user's files or
//! runs commands. It knows nothing about chats, models, or the database.

mod error;
mod http;
mod paths;
mod supervisor;
mod text;
mod tools;

pub use http::{Runner, router};
pub use paths::Root;
pub use supervisor::{SUPERVISE, supervise};
pub use tools::command::Commands;
