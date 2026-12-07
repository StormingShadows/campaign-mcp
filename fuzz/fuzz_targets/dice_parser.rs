#![no_main]
//! Fuzzes `dice::roll_dice` with arbitrary expressions (NdX, khN/klN keeps,
//! signed modifiers, overflow-sized dice). Must never panic; only Ok or Err.
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if let Ok(expr) = std::str::from_utf8(data) {
        if expr.len() <= 256 {
            let _ = chronicle::fuzzing::roll_dice(expr, Some(42));
        }
    }
});
