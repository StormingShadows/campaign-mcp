# Chronicle 0.4.0 — Vector Grid Map Editor (update package)

Apply by unzipping over the project root (paths are relative to `campaign-mcp/`).
Then: `cargo test` (119 tests) / `cargo clippy --all-targets` (clean) / `cargo fmt --check` (clean).

## What's in this update

1. **Vector grid editor (engine + MCP + Web UI)** — see CHANGELOG 0.4.0 for the full list:
   - `world op=draw_grid`: server-side rasterized ops (point/line/path/rect_outline/rect_fill/
     disc/poly_fill/floodfill + `room`/`corridor` composites with wall paints & labelled doors),
     brushes, tile/terrain/feature/fog paint, merge semantics (unset fields never clobber),
     all-or-nothing caps (32 ops / 2048 cells).
   - `world op=erase_grid` (`erase` | `erase_tile` | `erase_feature`), geometry inferred from
     provided fields (radius→disc, x2/y2→rect, points→path, else point).
   - `world op=tiles`: campaign-scoped tile registry (glyph, terrain, passability & feature
     inheritance — walls are impassable without remembering `passable:false`).
   - `world op=grid_markers`: addressable door/stairs/trap/spawn/POI markers with
     `gm_secret` visibility (stripped from player-perspective snapshots & renders).
   - `world op=render_grid`: token-cheap ASCII render (61×31 window), rulers, counted legend,
     pins, fog masking, `mode="channel:<name>"` saturation heatmaps.
   - `world op=delete_grid`: reference-checked (NPC mobility, positioned places, linked
     cells), refuses with a list unless `force=true`.
   - All reachable through the legacy tool `manage_travel_and_exploration` (new actions) and
     the `world` facade (new ops). Tool count unchanged (99 legacy / 13 Play / 14 CompactFull).

2. **Grid mutations are now event-sourced and rollback-safe** — the design decision that
   matters: 8 new `EventPayload` variants carry before-images; `rollback_to_seq` replays them
   in reverse to unwind grid state exactly (erases restored, deleted grids resurrected with
   cells/markers/place-spatial, grids created after the cut removed, legacy pre-editor grid
   data preserved). `set_cell`, `clear_cell`, `upsert_grid`, the PC-move fog-chart cascade
   and every draw/erase commit through ONE choke point (`CampaignEngine::commit_grid_cells`).
   Draws touching `gm_notes` are logged as `gm_secret` events.

3. **Web Map Studio tab** (`chronicle ui`): canvas editor (paint/line/rect/disc/flood/path/
   marker tools, erase mode, brushes, tile palette, marker manager, fog/pins/markers layers,
   pan/zoom, cell inspector, ASCII preview pane). Verified end-to-end in a headless browser:
   drag-paint → REST → engine → event → DB with the SHA-256 chain staying valid.

4. **Remaining B3 strict-parsing sweep** (the review's leftover silent-drop sites):
   `stage_rules` on progression enrollment, `target_grid_pos` on NPC trips, and non-numeric
   `saturation` in `set_cell` are now hard errors.

5. **Pre-existing lint fixes** (their CI runs `dtolnay/rust-toolchain@stable` — floating, so
   current rustfmt/clippy would already fail on these): duplicated
   `#[allow(clippy::too_many_arguments)]` in `engine/characters.rs`, `manual_div_ceil` in
   `engine/signals_glue.rs`, the `3.14` seed literal in `tests/audit_fixes.rs`. Several files
   contain ONLY rustfmt 1.100 re-wrapping churn (`engine/codex.rs`, `engine/knowledge.rs`,
   `engine/rules.rs`, `maintenance.rs`, `mcp/dispatch_characters.rs`, `tests/pc_cascades_and_drift.rs`,
   `tests/legacy_facade_coverage.rs`) — included so `cargo fmt --check` stays green.

6. **Tests**: `tests/grid_map_editor.rs` (new, 11 tests) pins rasterizer goldens, tile
   inheritance, room/corridor composites, floodfill bounds (a real infinite-expansion bug the
   tests caught), caps all-or-nothing, before-image rollback (draws, erases, markers, tiles,
   grid deletion + resurrection, post-cut-created grids), delete reference refusal, gm_secret
   marker visibility, ASCII render shape, and strict parsing.

## New files
- `src/engine/gridmap.rs` — the editor engine ops (draw/erase/delete/render/markers/tiles).
- `tests/grid_map_editor.rs` — the test suite.

## Modified files (all others)
Models/db/world_sim/engine/mcp glue: `src/models.rs`, `src/db.rs`, `src/world_sim.rs`,
`src/engine/{mod,worldsim_glue,cascades,characters,signals_glue,gridmap}.rs`, `src/compiler.rs`,
`src/search.rs`, `src/mcp/{args,definitions,dispatch_world,facades,mod}.rs`, `src/mcp_schema.rs`,
`src/ui.html` (Map Studio tab), `src/maintenance.rs`, `src/engine/{codex,knowledge,rules}.rs`
(fmt-only), `tests/{audit_fixes,pc_cascades_and_drift,legacy_facade_coverage}.rs`,
`Cargo.toml` (0.4.0), `Cargo.lock`, `CHANGELOG.md`, `README.md`, `.agents/skills/gm-campaign/SKILL.md`.

## Suggested smoke test after applying
```bash
cargo test --test grid_map_editor        # 11 editor tests
./target/debug/chronicle ui --campaign <campaign> --port 7878
#   → "Map Studio" tab: create grid, define a wall tile, draw a room, place a marker,
#     hit "ASCII Preview", then rollback the events from Timeline & Rollback and watch
#     the map rewind.
```
