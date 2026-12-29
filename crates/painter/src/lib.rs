//! The part of Astor that paints. The model for it takes the whole graphics
//! card and a good part of the memory, which the models that write also want. So
//! it is there only while there is something to paint.

mod canvas;
mod engine;
mod http;

pub use engine::Engine;
pub use http::router;
