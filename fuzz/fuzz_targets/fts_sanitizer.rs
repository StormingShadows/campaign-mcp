#![no_main]
//! Fuzzes `db::sanitize_fts_query`: the sanitized query must decompose into
//! nothing but lowercase quoted phrases joined by OR — no unquoted FTS5
//! operators (AND/OR/NOT/NEAR, `"`, `*`, `(`, `)`, `:`) can survive, so
//! hostile user text can never alter FTS5 query structure.
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if let Ok(q) = std::str::from_utf8(data) {
        let sanitized = chronicle::fuzzing::sanitize_fts_query(q);
        if sanitized.is_empty() {
            return;
        }
        for part in sanitized.split(" OR ") {
            let Some(inner) = part
                .strip_prefix('"')
                .and_then(|p| p.strip_suffix("\"*"))
                .or_else(|| part.strip_prefix('"').and_then(|p| p.strip_suffix('"')))
            else {
                panic!("sanitized FTS token is not a quoted phrase: {part:?}");
            };
            assert!(
                !inner.contains('"')
                    && !inner.contains('*')
                    && !inner.contains('(')
                    && !inner.contains(')')
                    && !inner.contains(':')
                    && !inner.contains('^')
                    && !inner.contains('-'),
                "FTS5 operator survived sanitization: {inner:?}"
            );
            assert!(
                inner
                    .chars()
                    .all(|c| c.is_alphanumeric() || c == '_')
                    || inner.chars().all(|c| !c.is_ascii()),
                "quoted token contains raw operator bytes: {inner:?}"
            );
        }
    }
});
