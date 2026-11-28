//! The storage layer: every file is addressed by a [`Key`]
//! (`library/<user>/2026/2026-11-17/IMG_0001.jpg`), never by a path, and only
//! [`Store`] knows where keys live on disk.

mod key;
mod name;
mod store;

pub use key::{DerivedKind, InvalidKey, Key};
pub use name::{PortableName, stored_file_name};
pub use store::{ServeBody, Store, StoreError};
