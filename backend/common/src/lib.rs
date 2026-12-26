//! Code shared by `api`, `codec` and, from 0.6, `kura-cli`: domain types, the
//! public API's types, the metadata reader, the `Store` facade, the worker
//! API's types and client, configuration and logging setup.
//! It has no database dependency.
//!
//! The `server` feature, on by default, is what only `api`, `codec` and other
//! workers need. Without it, as the CLI builds it, the crate also builds for
//! macOS and Windows.

pub mod api;
#[cfg(feature = "server")]
pub mod bench;
#[cfg(feature = "server")]
pub mod config;
pub mod id;
#[cfg(feature = "server")]
pub mod logging;
pub mod metadata;
#[cfg(feature = "server")]
pub mod shutdown;
#[cfg(feature = "server")]
pub mod storage;
pub mod text;
#[cfg(feature = "server")]
pub mod worker;
