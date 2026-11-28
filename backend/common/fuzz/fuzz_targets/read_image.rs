//! Feeds arbitrary bytes to the metadata reader, which parses untrusted
//! uploads inside `api`: it must never panic, hang or allocate past its caps.

#![no_main]

use std::io::Cursor;

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let _ = common::metadata::read_image(Cursor::new(data));
});
