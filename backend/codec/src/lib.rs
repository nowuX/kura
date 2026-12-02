//! The parts of `codec`: the worker that claims jobs from `api`, and the
//! decoder it runs in a process of its own for each of them.

pub mod cli;
pub mod decoder;
pub mod images;
mod vips;
pub mod worker;
