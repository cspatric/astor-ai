//! The "hands" of Astor: the only process that touches the user's files or
//! runs commands. It knows nothing about chats, models, or the database.

mod error;
mod paths;
mod text;
mod tools;

pub use paths::Root;
