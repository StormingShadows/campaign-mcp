# Changelog

## 0.2.0 — Security, Integrity & Scale Hardening

Comprehensive hardening pass over the entire codebase: every critical and high-severity
finding from the Chronicle technical review is fixed, the extensibility (P2) items are
implemented, and the two monolith modules (`engine.rs` 15k lines, `mcp.rs` 8.7k lines)
are restructured into domain submodules. All 62 tests pass (34 existing + 28 new
hardening regressions) with zero clippy warnings.

### Critical security fixes

- **C1 (mitigated)** — CORS is now **deny-by-default**. The previous wildcard
  `Access-Control-Allow-Origin: *` let any website call a local Chronicle server from a
  victim's browser. Allowed origins are now opt-in via `--cors-origin <origin>` (repeatable)
  or `CHRONICLE_CORS_ORIGINS`; non-browser MCP clients are unaffected.
- **C2** — All engine arithmetic is overflow-proof. `advance_time` rejects absurd minute
  counts (previously: i32 year overflow panic that poisoned the engine mutex and
  permanently 400'd the server); `WorldClock::advance` is fully saturating; dice modifiers
  are bounded and totals use `checked_add`.
- **C3** — `/api/docs/` path traversal on Windows (drive letters `C:`, UNC paths) is closed
  by rejecting `\`/`:` and canonicalizing both sides of the join.
- **C4** — CRLF response-header injection via attachment `mime_type` is blocked twice:
  `import_attachment` only accepts plain `type/subtype` tokens, and every HTTP header
  value is sanitized of control bytes at write time.
- **C5** — The event ledger can no longer fork: the prev-hash read and all inserts run
  inside one `BEGIN IMMEDIATE` transaction (concurrent writers serialize on the SQLite
  write lock), backed by a `UNIQUE INDEX` on `events(prev_hash)` for legacy databases
  where creation gracefully degrades to a plain index.

### High-severity fixes

- **H1** — `commit_turn` is now atomic. Every tool execution runs inside a transaction;
  nested actions stack savepoints, so a failing action rolls back the entire turn
  (events, projections, receipts) instead of leaving a partial commit.
- **H2** — Event + projection-table writes share one transaction boundary via a new
  `CampaignDb::transaction()` helper with panic-safe RAII rollback guards.
- **H3** — Negative item quantities can no longer duplicate items: `remove_item` rejects
  non-positive quantities and the projection layer guards hand-crafted events.
- **H4** — The GM-secret wall now covers every read path: `search_history`/`search_events`
  (new `include_gm_secrets` filter), `get_attachment`/`search_attachments`,
  `get_item`/`search_items` (gm_notes redaction), and `read_campaign_file` for both
  `lore:` targets and compiled `doc:lore/...` documents.
- **H5** — OAuth 2.1 enforcement: PKCE with S256 is mandatory (plain rejected), the token
  endpoint requires `client_id`, confidential clients must authenticate (`client_secret`
  post or HTTP Basic), `redirect_uri` must match exactly, dynamic registration validates
  redirect URIs (https or loopback http only, no control bytes), and both registration and
  token endpoints are rate-limited with bounded stores.
- **H6** — Stored-XSS chain closed: attachments are served with `Content-Security-Policy:
  sandbox` + `Content-Disposition: attachment` (images inline), the Web UI gets a
  locked-down CSP, all responses carry `X-Content-Type-Options: nosniff` +
  `Referrer-Policy: no-referrer`, and the remaining unescaped UI interpolations
  (equipment/technique names, text readers) are escaped.

### Extensibility (P2)

- **M1** — New events hash **every** ledger column (affected entities, actor, causal
  links, visibility — new `compute_event_hash_v2`), so tampering with any column breaks
  verification. Legacy events keep validating through the v1 digest.
- **M2** — `rollback_to_seq` is now a single transaction: unwind, event deletion and
  projected-table rebuild either complete fully or not at all. (Known limitation: content
  *edits* recorded before the rollback point are not reverted — only post-rollback
  creations are deleted.)
- **M3** — New `entity_aliases` table: renames/merges register old→new aliases so event
  queries and projections keep the entity's full history; `delete_entity` cleans up.
- **M5** — Watermarked read caches: all-character/all-place projections and status chain
  verification are keyed by the ledger high-water mark, so status polling between
  mutations skips the full replay/rehash.
- **M6** — Incremental doc compilation: identical files are never rewritten (stable
  mtimes for sync tools), and read paths (`resources/read`, ChatGPT `fetch`) serve
  compiled docs without forcing a recompile.
- **M7** — Bounded resources: HTTP header line/count caps, connection cap (64
  concurrent, 503 beyond), search limits clamped to 500 per page, bounded OAuth stores.
- **M8** — Tool profiles are now **enforced** at dispatch: under `play`/`compact-full`,
  only advertised tools are callable (escape hatch: `CHRONICLE_ALLOW_ALL_TOOLS=1`).
  The CLI and internal facades keep full access.
- **M10** — Backups use SQLite `VACUUM INTO` (transactionally consistent snapshots even
  under concurrent writes) with collision-safe filenames.
- CI workflow (fmt + clippy `-D warnings` + tests on Linux/macOS/Windows), zero clippy
  warnings, `cargo fmt` clean.

### Restructure

`engine.rs` (15,043 lines) and `mcp.rs` (8,733 lines) are split into focused domain
modules (`src/engine/`, `src/mcp/`) with unchanged public APIs — pure code movement, no
behavior drift.

### Documentation

- README tool counts corrected (98 tools), Codex CLI example config header fixed
  (`mcp_servers.`), new `--cors-origin` flag documented in `--help`.
