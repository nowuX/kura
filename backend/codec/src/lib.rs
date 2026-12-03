//! The parts of `codec`: the worker that claims jobs from `api`, the decoder
//! it runs in a process of its own for each of them, and the ffprobe and
//! ffmpeg children that take a video's frame.

pub mod cli;
pub mod decoder;
pub mod images;
pub mod subprocess;
pub mod video;
mod vips;
pub mod worker;
