# Changelog

## 0.4.0 — Vector Grid Map Editor: Draw, Erase, Markers, Tiles, ASCII Render + Web Map Studio

### Vector 2D Map Grid Editor (engine + MCP + Web UI)
- **Server-side vector drawing** (`world op=draw_grid`, up to 32 ops per call): `point`,
  `line`, `path`, `rect_outline`, `rect_fill`, `disc`, `poly_fill`, `floodfill`, plus the
  `room` and `corridor` composites (floor + wall paints + labelled doors that auto-place
  `door` markers). Brushes (`square`/`disc`/`cross`, size 1–8) dilate any geometry. Caps are
  all-or-nothing: 32 ops / 2048 cells per call (hard errors, never silent truncation).
- **Erase toolkit**: `erase_grid` (mode `erase` | `erase_tile` | `erase_feature`) with the
  same geometry inference (radius → disc, x2/y2 → rect, points → path, else point).
  `erase_feature` strips a feature without deleting cells.
- **Tile registry** (`world op=tiles`): campaign-scoped `TileDef`s (slug, single ASCII glyph,
  terrain, features, passability, indoor). Tiles kill the `passable:false` footgun: drawing
  with a wall tile inherits impassability. Engine ships with zero tiles (clean-and-fresh);
  the narrator/UI defines them at runtime.
- **Addressable map markers** (`world op=grid_markers`): first-class door/stairs/trap/
  spawn/POI/custom markers with `public`/`gm_secret` visibility — gm_secret markers are
  stripped from player-perspective snapshots and renders.
- **Grid deletion** (`world op=delete_grid`): reference-checked (NPC mobility profiles,
  positioned places, place-linked cells), refuses with a list unless `force=true`.
- **Model-native ASCII render** (`world op=render_grid`): token-cheap windowed render
  (61×31 cap) with rulers, counted legend, marker glyphs, character pins and fog masking;
  `mode="channel:<name>"` renders any saturation channel as a 0-9 digit heatmap.
- **Web Map Studio tab** (`chronicle ui`): canvas editor with paint/line/rect/disc/flood/
  path/marker tools, erase mode, brushes, tile palette, marker management, fog/pin/marker
  layer toggles, pan/zoom, cell inspector and a live ASCII preview pane.
- **Grid mutations are now fully event-sourced and rollback-safe**: 8 new `EventPayload`
  variants (`MapGridUpserted`, `MapGridDeleted`, `MapGridCellsUpserted`,
  `MapGridCellsErased`, `GridMarkerUpserted`, `GridMarkerRemoved`, `TileDefUpserted`,
  `TileDefRemoved`) carry before-images; `rollback_to_seq` replays them in reverse to undo
  grid state exactly — including erasing/restoring cells, resurrecting deleted grids
  (with their cells, markers and place-spatial links) and removing grids created after the
  cut. Legacy grid data predating these events is preserved exactly. `set_cell`,
  `clear_cell`, `upsert_grid`, the PC move fog-chart cascade and draw ops all commit through
  one choke point (`commit_grid_cells`).
- **Grid hardening**: `set_cell` capped at 128 cells per call; grid dimensions now accept up
  to 1000×1000 (was 100); `upsert_grid` logs its before-image.
- **Snapshot enrichment**: `get_grid` / `/api/maps/<id>` now include the grid's markers
  (visibility-filtered).
- **Strict parsing sweep (B3 discipline)**: `stage_rules` on progression enrollment,
  `target_grid_pos` on NPC trips, and non-numeric `saturation` values in `set_cell` are now
  hard errors (previously silent drops) — 11 new tests in `tests/grid_map_editor.rs`
  (119 total) pin rasterizers, caps, rollback undo, references, visibility and renders.

## Unreleased → 0.3.1 — P3 Security, PC Cascade/Drift Hardening & Rules-Layer Validation

### Security, Epistemic Isolation & Audit (P3 + B5)
- **Shipped P3 security layer** (verified in `tests/p3_security_and_scopes.rs`): per-tool
  scoped tokens (`CHRONICLE_SCOPED_TOKENS`), HMAC-SHA256 audit log signatures
  (`CHRONICLE_AUDIT_KEY`), and at-rest authenticated encryption for `gm_secret` content
  (`CHRONICLE_SECRET_KEY`).
- **Secret-safe `events_fts` (B5):** `gm_secret` events are no longer indexed into
  `events_fts` (and legacy secret rows are scrubbed on DB open / backup restore). Direct
  `search_events_fts` enforces `LOWER(e.visibility) != 'gm_secret'`, while GM-scope
  `search_history` merges matches directly from `events` via `list_gm_secret_events`.
- **Atomic rollback backups (B6):** `rollback_to_seq` now captures its pre-rollback
  snapshot via `VACUUM INTO` instead of `wal_checkpoint` + `fs::copy`.

### Rules Validation, Cascades & Living-World Hygiene (B1, B3, B8, F)
- **Strict rules-layer parsing (B3):** `upsert_ruleset_profile` (preset overrides),
  `resolve_contest` (`participants`), `draw_random_table` (`context`), `manage_encounter`
  (`participants`, `participant`, `resource_deltas`, `add_conditions`, `remove_conditions`),
  and `seed` parameters across all MCP tools now validate strictly before committing
  instead of silently dropping malformed inputs via `.ok()` / `filter_map`.
- **Canonical NPC mobility vocabulary (B1):** Dead-character mobility halt cascade now
  writes `"stationary"` (`MOBILITY_MODE_STATIONARY`) instead of `"static"`.
- **Side-effect-free routine affordability validation (B8):** `tick_routines` simulates
  denomination change-making in memory during guard/affordability checks (mutating SQLite
  only in commit phase) and emits a `ROUTINE_SHORTFALL` signal when only a subset of
  elapsed cycles are affordable.
- **PC cascades & drift diagnostics:** Added event-sourced `SkillRemoved` /
  `TechniqueRemoved`, extended `StageTransitionRule` with `dirty_fields` reporting,
  multi-separator outfit pruning + reverse Equipment -> Outfit drift alerts, and 6 new
  `diagnose_campaign` staleness detectors (`tests/pc_cascades_and_drift.rs`).
- **Performance & serve ergonomics (F):** Cached `profile_advertises_tool` lookups via
  `OnceLock`; moved `.chronicle-serve.env` into each campaign folder so multi-campaign
  switching preserves per-campaign secrets cleanly.

### Director Contract, Diegetic Refusals, Coverage Guardrail & E3 Rules (C2, C3, C4, E3)
- **Director & Supervisor contract + `actor_id` attribution (C2):** Added
  `DIRECTOR_CONTRACT.md` plus `--actor-id` / `CHRONICLE_DEFAULT_ACTOR_ID` support so
  Director-originated mutations stamp `actor_id` into `events` and the SHA-256 v2 hash.
- **Centralized diegetic refusal voice (C3):** Routed in-world mechanical and epistemic
  blocks (unknown claims, deceased actors, insufficient funds/inventory, impassable routes,
  unread texts, GM-screen reads, technique scarcity/cooldown) through `src/diegetic.rs`
  (`[The World refuses] ...`) while keeping schema/parameter validation errors strictly
  structured.
- **Legacy-to-facade coverage guardrail (C4):** Added `tests/legacy_facade_coverage.rs`
  proving every legacy tool maps cleanly to a `CompactFull` facade op with verified help
  and runtime dispatch (and fixed `economy(op='set_item_weight')` routing).
- **Typed condition modifiers & technique enforcement (E3):** Added structured `modifier`
  + `modifier_scopes` to `StatusCondition` (with prose-drift hydration warnings), and
  structured `cost_resource`/`cost_amount`/`cooldown_hours`/`cooldown_rounds` + event-sourced
  `TechniqueUsed` enforcement in `resolve_check`.

## 0.3.0 — True Materialized Projections, Rollback-Safe Attachment Files, Fuzzing

Third review pass: the M5 "full" upgrade (persistent materialized projections advanced
incrementally instead of full-ledger replays), the last M2 rollback edge (attachment
backing files follow the DB through renames, merges and deletes), the L9 response
sanitizer fix, dedicated cargo-fuzz targets (Section 8), and a documented P3 product
roadmap. All 74 tests pass with zero clippy warnings.

### Performance — Persistent Materialized Projections (M5 full)

- **Incremental materialization instead of full replay.** Character and place current
  state is persisted per entity in new `projections` + `projection_watermark` tables
  (baseline image, folded `CharacterCurrent`/`PlaceCurrent`, and the seq list of the
  events that fed it). After a mutation, the next read loads only the tail (events past
  the watermark), re-folds just the touched entities, and persists the touched rows —
  no more replaying the entire ledger per read. Full-log reads hydrate event bodies from
  the stored seq lists in batched queries, so the `load_all_*_projections` API contract
  is unchanged.
- **One fold implementation.** The per-event state transitions were extracted from
  `project_character`/`project_place` into shared `apply_*_payload` /
  `*_event_relevant` helpers used by BOTH the full-replay fold and the incremental
  tail application — the two paths cannot drift.
- **Correctness coverage.** Every edge the incremental path cannot prove safe (entity
  with a missing row that was not created/renamed in the tail, baseline edits without a
  touching event, world-clock changes, present-character drift, renames/merges, deletes,
  watermark ahead of the ledger after `rollback_to_seq`/`restore_backup`, unparsable or
  schema-drifted rows) either falls back to one full replay that re-materializes
  everything, or is handled explicitly (alias-lineage history recovery for rename
  targets, per-place present-list reconciliation, clock-context re-folds). New
  `tests/materialized_projections.rs` proves byte-identical equivalence to forced full
  replays after every mutation kind, across engine restarts, across rollbacks, and after
  deliberate cache corruption.
- **Self-healing & admin tooling.** `rollback_to_seq` and `restore_from_backup` wipe the
  cache inside their transactions; any inconsistency degrades to a full replay. New
  `chronicle rebuild-projections -c <campaign>` forces a rebuild from a full replay.
- **State-only loaders.** New public `projection::load_all_character_states` /
  `load_all_place_states` return baseline + current without event logs (O(tail));
  `load_all_place_projections`' internal present-character pass and the inventory
  search now use them, eliminating a hidden full character replay on every place read.
- **Benchmark.** The opt-in load benchmark now reports the post-mutation read cost with
  materialization against a forced full replay: ~3x faster at 7.6k events, widening
  with ledger size.

### Integrity — rollback-safe attachment files (M2 final edge)

- Rolling back across an attachment **rename** now renames the backing file back on
  disk (the DB row was already restored from its before-image snapshot; the bytes
  physically moved at rename time). Chained renames unwind in reverse order, and the
  undo preserves legacy public-location layouts for `gm_secret` files.
- Attachment **merges** and `remove_backing_file` deletes no longer unlink bytes: they
  move them to `<campaign>/.attachment-trash/{public,gm_secret}/` (timestamped, at the
  campaign root — never inside the web-served `docs/` tree). `rollback_to_seq`
  reconciles every attachment row with the filesystem and restores missing backing
  files from the newest trashed copy, making rollbacks across merges/deletes lossless.
- `diagnose_campaign` reports trashed files (`ATTACHMENT_TRASH_PRESENT`) and unreferenced
  files squatting in the attachment directories (`ORPHAN_ATTACHMENT_FILE`), both as info
  findings. Trash is safe to delete manually once the campaign state is settled.

### Remote-MCP response sanitization (L9)

- `sanitize_http_response_value` now rewrites only values that ARE host paths under the
  campaign root (optionally behind a `file://` scheme, with a path-boundary check) down
  to campaign-relative paths. GM-authored prose that merely CONTAINS the campaign root
  as a substring is left byte-for-byte untouched (the old substring replace mangled
  narrative text that happened to mention the campaign directory).

### Fuzzing (Section 8)

- New detached `fuzz/` cargo-fuzz crate with five libFuzzer targets for the
  untrusted-byte parsers — `http_request` (request head parsing + `url_decode` +
  header value sanitization, with CRLF-free header invariants), `chunked_body`
  (hostile RFC 9112 framing), `base64`, `dice_parser`, and `fts_sanitizer` (sanitized
  queries must decompose into quoted lowercase phrases only) — plus seed corpora and a
  weekly/manual CI smoke job. The HTTP request parser was refactored into a
  socket-free `parse_http_request_head` so fuzzers can drive it purely from bytes, and
  a `test_fuzz_surface_invariants_on_seed_corpus` regression replays the same
  invariants in the normal test suite. Also fixed a broken CI push filter
  (`branches: ain, master]` → `[main, master]`).

### Roadmap (documented, not implemented)

Multi-user authentication with per-tool read/write/admin scopes, HMAC/asymmetric audit
signatures on top of the SHA-256 v2 chain, and at-rest encryption for `gm_secret`
content are P3 product-level features — tracked in the README roadmap section.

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
