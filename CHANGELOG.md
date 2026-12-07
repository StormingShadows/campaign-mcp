# Changelog

## 0.2.1 — Remaining Review Items: Auth Edges, Docs GM Screen, Rollback Restore

Follow-up pass closing every remaining item from the 0.2.0 technical review verification:
the partial-fix edges on C1/H4/M2, all low-severity items (L3–L8), documentation-drift
automation (M9), and the Section-8 test-suite roadmap (property tests, load benchmark,
`cargo audit`, cross-platform release builds). All 64 tests pass (plus the opt-in load benchmark) with zero clippy warnings.

### Security (remaining edges)

- **C1 (complete)** — Binding to a non-loopback address (`--host 0.0.0.0`, LAN IP, public
  IP) now **refuses to start** without `--token` or `--oauth`; the risk can be accepted
  explicitly with the new `--unsafe-expose` flag. Additionally, all browser-initiated
  cross-site state-changing requests (POST/PUT/PATCH/DELETE) are rejected via dual
  `Sec-Fetch-Site` + `Origin`/`Host` validation (CSRF defense for unauthenticated local
  deployments; non-browser MCP clients and the remote OAuth consent flow are unaffected).
- **L6** — The static Bearer token is compared in **constant time** (no byte-by-byte
  timing leak) and the `Bearer` scheme is now parsed case-insensitively (`BEARER x`
  works per RFC 9110). The `/oauth/ui-login` fallback path uses the same compare.
- **L8** — MCP protocol version negotiation: `initialize` answers with the client's
  version when supported (`2025-06-18` / `2025-03-26` / `2024-11-05`) and with the
  server's latest otherwise (instead of echoing arbitrary strings). Streamable HTTP
  requests carrying an unsupported `MCP-Protocol-Version` header are rejected with 400.
- **L4** — OAuth is strictly opt-in via `--oauth`; `CHRONICLE_OAUTH_SECRET` alone no
  longer silently enables the OAuth surface (a warning is logged instead). The generated
  GM passphrase is printed to **stderr** so piped/redirected stdout never captures it.

### Integrity (remaining edges)

- **M2 (complete)** — `rollback_to_seq` now **restores edited, deleted and renamed
  entities** to their state at the rollback point, not just post-rollback creations.
  Every GM-driven edit/rename/delete captures the row's before-image into a new
  `entity_snapshots` table keyed by the mutating event's sequence number; rollback
  restores the earliest snapshot past the target sequence (the exact state at that
  point), unwinds chained renames in reverse order, resurrects deleted entities (with
  their attached histories), and purges the now-meaningless snapshots — all inside the
  existing atomic rollback transaction. Legacy events (pre-0.2.1) have no snapshots and
  keep the previous delete-creations-only behavior.
- **H4 (complete)** — The compiled `docs/` tree is now **player-shareable**: `gm_secret`
  lore/texts/attachments are reduced to sealed stubs, GM-note fields (character/place
  `notes`, `StoryText.gm_notes`, `CatalogItem.gm_notes`, attachment `extracted_notes`,
  avatar transformation data, gm_secret titles) are redacted, unread texts are sealed,
  and gm_secret history details / event summaries are masked. Full-fidelity pages are
  mirrored under **`docs/gm/`** (one directory deeper, with its own INDEX.md, links
  retargeted to the public tree). Raw `gm_secret` attachment bytes are stored under
  `docs/gm/attachments/files/` (visibility changes move the file between trees;
  pre-existing files keep working via fallback resolution). The GM-facing MCP `fetch`
  connector tool serves the GM mirror, so authenticated GM reads lose nothing.
  Known edge: rolling back across an attachment *rename* does not rename the backing
  file back (the diagnostic `ATTACHMENT_FILE_MISSING` flags it; re-import to fix).

### CLI / UX

- **L3** — Opening an uninitialized directory no longer auto-creates an empty database
  that later explodes with a cryptic error. All commands that require an initialized
  campaign (including `ui`/`mcp --transport http`) fail fast with an actionable message
  (`chronicle init <dir> --name "..."`).
- **L5** — Renaming an attachment now renames the backing file on disk and keeps
  `stored_filename` / `relative_path` in sync (merge removes the orphaned file when no
  surviving row references it), so `diagnose` never reports a missing file after a rename.

### Testing & CI (Section 8 roadmap)

- **Property-based tests** (`tests/property_tests.rs`, proptest): dice totals always
  within algebraic bounds for arbitrary count/sides/modifier/keep combinations, seeded
  rolls deterministic, malformed expressions never panic, `slugify` idempotent with a
  stable charset, arbitrary FTS queries never panic, and non-positive item quantities
  are clamped (H3 regression).
- **Load benchmark** (`tests/load_benchmark.rs`, `--ignored`): seeds ~300 entities /
  7.5k events and reports timings for mutations, cached reads, hash-chain verification,
  full doc compile and FTS search.
- **M9 automation** — `tests/readme_tool_counts.rs` verifies in CI that every total tool
  count cited in README.md matches the actual tool surface (and play-profile counts
  match `ToolProfile::Play`), so documentation can no longer drift silently.
- **CI** — new `cargo audit` job (dependency vulnerability scanning, `--deny warnings`)
  and a cross-platform **release workflow** (`.github/workflows/release.yml`) building
  linux-gnu/linux-musl/macOS-arm64/macOS-x64/windows binaries with smoke tests on `v*`
  tags; fixed the `branches: ain, master]` typo that silently disabled push triggers.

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
