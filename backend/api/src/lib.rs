//! `api`: the public HTTP API, the single database writer, and the worker API
//! that `codec` claims jobs from. The binary in `main.rs` only wires this up.

pub mod access;
pub mod accounts;
pub mod albums;
pub mod app;
pub mod background;
pub mod backup;
pub mod cli;
pub mod client_ip;
pub mod error;
pub mod events;
pub mod extract;
pub mod health;
pub mod ingest;
pub mod jobs;
pub mod local_disk;
pub mod middleware;
pub mod names;
pub mod openapi;
pub mod repository;
pub mod routes;
pub mod search_text;
pub mod server;
pub mod uploads;
pub mod web;
pub mod workers;
