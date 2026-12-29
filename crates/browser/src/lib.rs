//! The part of Astor that reaches the internet: it searches the web and reads
//! its pages. A model chooses the addresses, and pages can talk models into
//! things, so it opens nothing but public ones, and knows nothing worth stealing:
//! no chats, no files, no keys.

mod error;
mod reach;

pub use error::{Failure, Kind};
pub use reach::{Internet, Reach};
