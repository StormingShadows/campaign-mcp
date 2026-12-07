# Chronicle fuzz targets (Section 8)

Dedicated `cargo-fuzz` / libFuzzer harnesses for the parsers that face
untrusted bytes. The crate is detached from the main workspace: normal
`cargo build` / `cargo test` never compile it.

## Prerequisites

    rustup toolchain install nightly
    cargo +nightly install cargo-fuzz

## Run a target

    cargo +nightly fuzz run http_request            -- -max_total_time=120
    cargo +nightly fuzz run chunked_body            -- -max_total_time=120
    cargo +nightly fuzz run base64                  -- -max_total_time=120
    cargo +nightly fuzz run dice_parser             -- -max_total_time=120
    cargo +nightly fuzz run fts_sanitizer           -- -max_total_time=120

Seed corpora live in `corpus/<target>/`. Crash artifacts land in `artifacts/`.

## Targets

| Target            | Surface under test                                        |
| ----------------- | --------------------------------------------------------- |
| `http_request`    | `web::parse_http_request_head` + `url_decode` + `sanitize_header_value` — arbitrary request-line/header/query bytes must never panic and must never yield CRLF-bearing header values |
| `chunked_body`    | `web::read_chunked_body` — RFC 9112 chunk framing with hostile sizes/extensions |
| `base64`          | `engine::decode_base64` — data-URI prefixes, URL-safe alphabet, invalid lengths |
| `dice_parser`     | `dice::roll_dice` — arbitrary dice expressions (NdX, khN/klN, modifiers) |
| `fts_sanitizer`   | `db::sanitize_fts_query` — output must stay operator-free quoted phrases for FTS5 |

A weekly CI job (`.github/workflows/ci.yml`, `fuzz` — manual + scheduled) runs
each target briefly against the seed corpus.
