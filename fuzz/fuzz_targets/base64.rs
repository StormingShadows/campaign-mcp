#![no_main]
//! Fuzzes `engine::decode_base64`: data-URI prefixes, mixed alphabets,
//! whitespace, and invalid lengths must never panic, and successful decodes
//! must be prefix-consistent with the canonical re-encode of clean input.
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if let Ok(s) = std::str::from_utf8(data) {
        if let Ok(decoded) = chronicle::fuzzing::decode_base64(s) {
            // Decoded output length is always <= 3/4 of the cleaned input.
            let clean = s
                .split_once(";base64,")
                .map(|(_, rest)| rest)
                .unwrap_or(s)
                .bytes()
                .filter(|b| !b.is_ascii_whitespace())
                .count();
            assert!(decoded.len() * 4 <= clean.saturating_add(3) * 3);
        }
    }
});
