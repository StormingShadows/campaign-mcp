#![recursion_limit = "512"]

pub mod autonomy;
pub mod cascades;
pub mod compiler;
pub mod context;
pub mod crypto;
pub mod db;
pub mod dice;
pub mod diegetic;
pub mod engine;
pub mod maintenance;
pub mod mcp;
pub mod mcp_schema;
pub mod mechanics;
pub mod models;
pub mod oauth;
pub mod projection;
pub mod routines;
pub mod search;
pub mod signals;
pub mod web;
pub mod world_sim;

/// Hidden stability surface for the `fuzz/` cargo-fuzz targets (Section 8 of
/// the security review). NOT a public API — only exists so the fuzz crate can
/// drive the raw parsers (HTTP head, chunked bodies, base64, dice, FTS query
/// sanitizer) with arbitrary bytes.
#[doc(hidden)]
pub mod fuzzing {
    pub use crate::db::sanitize_fts_query;
    pub use crate::dice::roll_dice;
    pub use crate::engine::decode_base64;
    pub use crate::web::parse_http_request_head;
    pub use crate::web::read_chunked_body;
    pub use crate::web::sanitize_header_value;
    pub use crate::web::url_decode;
}
