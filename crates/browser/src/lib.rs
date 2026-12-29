//! The part of Astor that reaches the internet: it searches the web and reads
//! its pages. A model chooses the addresses, and pages can talk models into
//! things, so it opens nothing but public ones, and knows nothing worth stealing:
//! no chats, no files, no keys.

mod address;
mod document;
mod error;
mod feed;
mod fetch;
mod html;
mod http;
mod parts;
mod reach;
mod read;
mod recent;
mod robots;
mod roster;
mod search;
mod searxng;
mod text;
mod tree;

pub use error::{Failure, Kind};
pub use fetch::Limits;
pub use http::{Browser, router};
pub use reach::{Internet, Reach};
pub use search::Engine;
pub use searxng::Searxng;
