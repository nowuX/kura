//! The decoder: the image step in a `codec decode` process of its own for each
//! job (design/architecture.md), so a file that crashes, hangs or exhausts a
//! decoder takes only its own job with it.

mod answer;
mod child;
mod process;

pub use child::run;
pub use process::{Decoder, Output};
