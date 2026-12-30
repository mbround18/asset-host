//! What a person's own computer adds to the asset host: uploading files from it, and making
//! pictures on its GPU.

mod mcp;
mod painter;

pub use mcp::Companion;
pub use painter::{Painter, Painting, Unpainted, Wish};
