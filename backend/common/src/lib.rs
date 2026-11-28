//! Code shared by `api`, `codec` and, from 0.6, `kura-cli`: domain types, the
//! metadata reader, the `Store` facade, configuration and logging setup.
//! It has no database dependency.

pub mod config;
pub mod id;
pub mod logging;
pub mod metadata;
pub mod storage;
