#![no_main]
//! Fuzzes `web::parse_http_request_head` (request line + headers + query
//! string) plus `url_decode` and `sanitize_header_value`. Arbitrary bytes must
//! never panic, and any successfully parsed head must keep header values free
//! of CR/LF (they are echoed into HTTP response headers).
use libfuzzer_sys::fuzz_target;
use std::io::Cursor;

fuzz_target!(|data: &[u8]| {
    let mut cursor = Cursor::new(data.to_vec());
    if let Ok(Some(head)) = chronicle::fuzzing::parse_http_request_head(&mut cursor) {
        // Parsed invariants: method is uppercased ASCII, header values can
        // never carry CR/LF into a response header split.
        assert!(!head.method.is_empty());
        for v in head.headers.values() {
            assert!(!v.contains('\r') && !v.contains('\n'));
        }
        // The remaining bytes double as a chunked-body stream.
        let _ = chronicle::fuzzing::read_chunked_body(&mut cursor);
    }
    // Text helpers must be total over arbitrary UTF-8.
    if let Ok(s) = std::str::from_utf8(data) {
        let _ = chronicle::fuzzing::url_decode(s);
        let sanitized = chronicle::fuzzing::sanitize_header_value(s);
        assert!(!sanitized.chars().any(|c| c.is_ascii_control()));
    }
});
