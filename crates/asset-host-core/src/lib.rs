//! What an asset is: its kind, its public address, its labels, and what a file has to be before
//! it's accepted. Nothing here knows about HTTP, storage or the database.

mod address;
mod asset;
mod check;
mod labels;
mod strip;

pub use address::{Address, Format, Kind, NotAnAddress};
pub use asset::{About, Asset, Generated};
pub use check::{Checked, Limits, Refused, check};
pub use labels::{Labels, UnusableLabel};
