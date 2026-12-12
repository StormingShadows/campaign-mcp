# Chronicle Director & Supervisor Contract (v1.0)

This specification defines the boundary between **Chronicle's live Narrator** (the remote/interactive GM model running turn-by-turn scenes over MCP) and the **Director & Supervisor** (the out-of-band operator or supervisor agent responsible for pacing, hygiene, living-world supervision, and ledger integrity).

---

## 1. Architecture & Process Separation

- **Out-of-Band Supervision:** The Director operates out-of-band in its own process and failure domain, independent of the live Narrator session.
- **Read Path (Strictly Read-Only):** For fast, unfiltered diagnostic inspection of SQLite state, the Director MAY read `<campaign>/campaign.db` directly **strictly in read-only mode** (`sqlite3` URI `?mode=ro` or `PRAGMA query_only = ON`) or via Chronicle CLI/MCP read tools.
- **Write Path (Strictly Engine-Mediated):** Every state mutation MUST flow through the Chronicle engine (`chronicle mcp --actor-id director`, `chronicle tool --actor-id director`, or the Rust `chronicle` library) so that:
  1. Every mutation is recorded in the SHA-256 v2 hash-chained event ledger (and HMAC-signed when `CHRONICLE_AUDIT_KEY` is configured).
  2. Materialized projections (`projections` / `projection_watermark`), FTS5 indices (`events_fts`, `lore_fts`, etc.), before-image rollback snapshots (`entity_snapshots`), and compiled Markdown docs (`docs/` and `docs/gm/`) stay atomically synchronized.
  3. **Raw SQL writes (`INSERT`/`UPDATE`/`DELETE`) against `campaign.db` are forbidden** during normal operation. If emergency offline DB surgery is ever required, it MUST follow the offline protocol: stop live server → `VACUUM INTO` backup → edit → `chronicle rebuild-projections` → `chronicle status` (verify hash chain) → `chronicle diagnose` → restart.

---

## 2. Provenance Attribution (`actor_id`)

- Director-originated invocations MUST stamp `actor_id = "director"` (or a distinct supervisor slug such as `"director:<role>"`) via:
  - CLI flag: `--actor-id director` on `chronicle mcp` or `chronicle tool`, OR
  - Environment variable: `CHRONICLE_DEFAULT_ACTOR_ID=director`.
- When an event has no explicit in-world character `actor_id`, `CampaignDb::append_event_causal` stamps the configured default `actor_id` into `events.actor_id` and binds it cryptographically into `compute_event_hash_v2` without polluting in-world `event_entities` lookups.

---

## 3. Scope of Authority

### What the Director MAY Observe
- Full GM-perspective campaign state: event ledger, projections, clocks, active signals, Director's Channel directives, NPC goals/routines/mobility, epistemic knowledge graphs, relationships, and `gm_secret` registers (using `<campaign>/.chronicle-serve.env` keys when `CHRONICLE_SECRET_KEY` / `CHRONICLE_AUDIT_KEY` are enabled).

### What the Director MAY Mutate
- **Director's Channel Directives:** Author, update, pause, resume, and resolve `DIRECTOR_DIRECTIVE` signals (`scene(op="signals", sub_action="direct"|"pause"|"resume"|"resolve")`) to steer pacing, NPC agency, tone, and collision windows.
- **Campaign Hygiene & Synchronization:** Run `admin(op="diagnose"|"cleanup"|"backup"|"compile_docs"|"reclassify"|"rename_or_merge"|"delete_entity")`, retire settled clocks/signals, normalize duplicate/drifted entity fields, and reconcile projection/sheet inconsistencies against the canonical event ledger.
- **Living-World Setup:** Seed or maintain off-screen NPC profiles, goals, routines, mobility configurations, and world clocks when needed to keep the world alive between sessions.

### What the Director MUST NEVER Touch
- **Live Player Narration:** The Director never writes scene prose directly to the player or overrides the Narrator's sovereign in-scene rulings mid-turn.
- **Epistemic / GM-Secret Firewall:** The Director never leaks `gm_secret` lore, `gm_notes`, covert NPC movements, or unreached future `stage_rules` into public registers or player-visible surfaces.
- **Ledger History Rewriting:** Never edit or delete rows in `events` via SQL; time-travel uses `rollback_to_event` only (which captures an atomic `VACUUM INTO` pre-rollback backup).

---

## 4. Mandatory Invariant Duties

Before concluding any supervision/sanitization pass, the Director MUST verify:

1. **Backup Before Bulk Edits:** Capture a labeled `VACUUM INTO` backup via `admin(op="backup")` before multi-entity cleanup or schema hygiene passes.
2. **Cryptographic Ledger Integrity:** Run `chronicle status -c <campaign>` (with `CHRONICLE_AUDIT_KEY` loaded when enabled) and confirm `SHA-256 Chain: VERIFIED` (and zero HMAC mismatches).
3. **Diagnostic Hygiene:** Run `admin(op="diagnose")` and inspect critical/warning codes (including PC drift detectors: `ACTIVE_OUTFIT_DANGLING`, `ACTIVE_OUTFIT_DRIFT`, `STALE_VISUAL_PROMPT_METRICS`, `STALE_PROFILE_STAGE_REF`, `STALE_LINKED_TECHNIQUE`, `SKILL_MISSING_METADATA`, and `TICK_PARTIAL_FAILURE`).
4. **Signal & Clock Discipline:** Confirm settled clocks are marked `completed`/`cancelled` with `cadence_hours = null` and `auto_reset = false`, and resolve obsolete signals so the Narrator's context stays crisp and high-signal.
