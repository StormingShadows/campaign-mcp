#![no_main]
//! Fuzzes `web::read_chunked_body`: hostile RFC 9112 chunk framing (absurd
//! sizes, non-hex sizes, chunk extensions, missing CRLFs, trailing garbage)
//! must never panic — only succeed or return an error.
use libfuzzer_sys::fuzz_target;
use std::io::Cursor;

fuzz_target!(|data: &[u8]| {
    let mut cursor = Cursor::new(data.to_vec());
    let _ = chronicle::fuzzing::read_chunked_body(&mut cursor);
});
