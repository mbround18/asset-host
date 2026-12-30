//! What a person's own computer adds to the asset host: uploading files from it, and making
//! pictures on its GPU.

mod docker;
mod drafts;
mod keeper;
mod mcp;
mod painter;

pub use docker::Docker;
pub use drafts::Drafts;
pub use keeper::{Keeper, Later, Runner, State};
pub use mcp::Companion;
pub use painter::{Painter, Painting, Unpainted, Wish};

/// A folder that only the person can look into.
fn private_folder(path: &std::path::Path) -> std::io::Result<()> {
    let mut new = std::fs::DirBuilder::new();
    new.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut new, 0o700);
    new.create(path)
}
