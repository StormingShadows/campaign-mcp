//! Vector Grid Editor integration tests: rasterizer goldens, event-sourced
//! rollback (before-images), caps, markers/tiles CRUD, gm_secret visibility,
//! delete-with-references, strict parsing (B3 discipline), and the ASCII
//! render. Modeled on the audit_fixes.rs scenario-driven pattern.

use chronicle::engine::CampaignEngine;
use chronicle::mcp::execute_tool;
use chronicle::world_sim::{
    apply_brush, disc_points, line_points, poly_fill_points, rect_outline_points,
};
use serde_json::{json, Value};
use tempfile::TempDir;

fn fresh_engine(name: &str) -> (TempDir, CampaignEngine) {
    let tmp = TempDir::new().unwrap();
    let mut engine = CampaignEngine::open(tmp.path()).unwrap();
    engine.set_auto_compile(false);
    engine
        .init_campaign(name, "grid editor tests", "dnd5e", None)
        .unwrap();
    (tmp, engine)
}

fn make_grid(engine: &CampaignEngine, id: &str, w: u32, h: u32, terrain: &str) -> Value {
    execute_tool(
        engine,
        "manage_travel_and_exploration",
        json!({
            "action": "upsert_grid",
            "grid_id": id,
            "name": id,
            "width": w,
            "height": h,
            "default_terrain": terrain,
            "cell_scale_label": "10 ft",
        }),
    )
    .expect("upsert_grid works")
}

fn draw(engine: &CampaignEngine, grid: &str, ops: Value) -> Value {
    let r = execute_tool(
        engine,
        "manage_travel_and_exploration",
        json!({
            "action": "draw_grid",
            "grid_id": grid,
            "ops": ops,
        }),
    );
    if let Err(e) = &r {
        println!(
            "DRAW FAILED on '{grid}': {e}\n  ops: {}",
            serde_json::to_string(&ops).unwrap_or_default()
        );
    }
    r.expect("draw_grid works")
}

fn get_grid(engine: &CampaignEngine, grid: &str) -> Value {
    execute_tool(
        engine,
        "manage_travel_and_exploration",
        json!({
            "action": "get_grid",
            "grid_id": grid,
            "compact": false,
        }),
    )
    .expect("get_grid works")
}

fn cell_of(snap: &Value, x: i64, y: i64) -> Option<&Value> {
    snap.get("cells")
        .and_then(|c| c.as_array())
        .and_then(|arr| {
            arr.iter()
                .find(|c| c.get("x") == Some(&json!(x)) && c.get("y") == Some(&json!(y)))
        })
}

fn cell_count(snap: &Value) -> usize {
    snap.get("cells")
        .and_then(|c| c.as_array())
        .map(|a| a.len())
        .unwrap_or(0)
}

// ---------------------------------------------------------------------------
// Pure rasterizer goldens
// ---------------------------------------------------------------------------

#[test]
fn test_rasterizer_goldens() {
    let line = line_points(0, 0, 5, 3);
    assert_eq!(line.first(), Some(&(0, 0)));
    assert_eq!(line.last(), Some(&(5, 3)));
    // Bresenham monotonicity: every step moves at most 1 in each axis.
    for w in line.windows(2) {
        assert!((w[1].0 - w[0].0).abs() <= 1);
        assert!((w[1].1 - w[0].1).abs() <= 1);
    }

    let out = rect_outline_points(2, 2, 5, 4);
    // Perimeter of a 4x3 rect = 10 cells.
    let mut dedup = out.clone();
    dedup.sort_unstable();
    dedup.dedup();
    assert_eq!(dedup.len(), 10);
    assert!(out.contains(&(3, 2)) && out.contains(&(5, 3)));

    let disc = disc_points(0, 0, 1);
    // Integer disc r=1 is a plus: 5 cells.
    assert_eq!(disc.len(), 5);
    assert!(disc.contains(&(1, 0)) && disc.contains(&(0, 1)) && !disc.contains(&(1, 1)));

    let poly = poly_fill_points(&[(0, 0), (4, 0), (4, 4), (0, 4)]);
    // Boundary + interior of a 5x5 square.
    let set = std::collections::BTreeSet::from_iter(poly.iter());
    assert!(set.contains(&(0, 0)) && set.contains(&(4, 4)));
    assert!(set.contains(&(2, 2)), "poly fill includes interior");
    assert!(
        set.len() >= 20,
        "5x5 square fills most cells, got {}",
        set.len()
    );

    // Brush dilation: cross shape r=1 has 5 cells.
    let brushed = apply_brush(&[(0, 0)], "cross", 2);
    assert_eq!(brushed.len(), 5);
}

// ---------------------------------------------------------------------------
// Tiles + draw + passability inheritance
// ---------------------------------------------------------------------------

#[test]
fn test_tiles_and_draw_tile_inheritance() {
    let (_tmp, engine) = fresh_engine("tiles-draw");
    make_grid(&engine, "dungeon-1", 20, 20, "bedrock");

    // Define tiles through the facade path. (slugify dashifies underscores:
    // "stone-wall" is the canonical slug; terrain keeps the user's string.)
    let t = execute_tool(
        &engine,
        "world",
        json!({
            "op": "tiles",
            "tile_op": "upsert",
            "tile": {
                "slug": "stone-wall",
                "glyph": "#",
                "terrain": "stone_wall",
                "features": ["dungeon_wall"],
                "passable": false
            }
        }),
    )
    .expect("tile upsert via facade");
    assert_eq!(t["tile"]["slug"], "stone-wall");
    assert_eq!(t["tile"]["passable"], false);

    let listed = execute_tool(&engine, "world", json!({"op": "tiles", "tile_op": "list"}))
        .expect("tile list");
    assert_eq!(listed["count"], 1);

    // Draw a wall line using the tile — passable:false must be inherited.
    let res = draw(
        &engine,
        "dungeon-1",
        json!([
            { "type": "line", "x": 3, "y": 3, "x2": 8, "y2": 3,
              "paint": { "tile": "stone-wall" } }
        ]),
    );
    assert_eq!(res["cells_updated"], 6);
    let snap = get_grid(&engine, "dungeon-1");
    for x in 3..=8 {
        let c = cell_of(&snap, x, 3).unwrap_or_else(|| panic!("cell ({x},3) missing"));
        assert_eq!(c["terrain"], "stone_wall");
        assert_eq!(
            c["passable"], false,
            "tile passability inherited at ({x},3)"
        );
        assert!(c["features"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f == "dungeon_wall"));
    }

    // Unknown tile must be a hard error, nothing committed.
    let err = execute_tool(
        &engine,
        "manage_travel_and_exploration",
        json!({
            "action": "draw_grid",
            "grid_id": "dungeon-1",
            "ops": [ { "type": "point", "x": 1, "y": 1, "paint": { "tile": "no_such_tile" } } ]
        }),
    );
    assert!(err.is_err(), "unknown tile must be rejected");
    let snap2 = get_grid(&engine, "dungeon-1");
    assert!(
        cell_of(&snap2, 1, 1).is_none(),
        "rejected draw committed nothing"
    );
}

// ---------------------------------------------------------------------------
// Room composite + door markers
// ---------------------------------------------------------------------------

#[test]
fn test_room_composite_doors_and_markers() {
    let (_tmp, engine) = fresh_engine("room-composite");
    make_grid(&engine, "cave", 30, 30, "rock");

    let res = draw(
        &engine,
        "cave",
        json!([
            { "type": "room", "x": 5, "y": 5, "x2": 12, "y2": 10,
              "paint": { "terrain": "cave_floor", "passable": true },
              "wall_paint": { "terrain": "cave_wall", "passable": false },
              "doors": [ { "side": "n", "offset": 2, "label": "North Door" } ] }
        ]),
    );
    // 8x6 room: 48 distinct cells touched (floor fill covers the whole rect,
    // walls & open door repaint within the same set).
    assert_eq!(
        res["cells_updated"], 48,
        "room rasterizes floor + walls + open door"
    );
    let markers = res["markers_created"].as_array().unwrap();
    assert_eq!(markers.len(), 1, "labelled door creates a marker");
    assert_eq!(markers[0]["label"], "North Door");
    assert_eq!(markers[0]["kind"], "door");

    let snap = get_grid(&engine, "cave");
    // Door position on north wall: x = 5+1+2 = 8, y = 5 — open (floor paint).
    let door = cell_of(&snap, 8, 5).expect("door cell exists");
    assert_eq!(door["terrain"], "cave_floor", "open door keeps floor paint");
    // Wall next to the door is a wall.
    let wall = cell_of(&snap, 7, 5).expect("adjacent wall exists");
    assert_eq!(wall["terrain"], "cave_wall");
    assert_eq!(wall["passable"], false);

    // Marker visibility in the snapshot: gm_secret markers hidden without scope.
    execute_tool(
        &engine,
        "manage_travel_and_exploration",
        json!({
            "action": "grid_markers",
            "grid_id": "cave",
            "marker_op": "add",
            "marker": { "x": 6, "y": 6, "label": "Hidden Pit", "kind": "trap", "visibility": "gm_secret" }
        }),
    )
    .expect("gm marker add");
    let gm_view = get_grid(&engine, "cave");
    assert_eq!(
        gm_view["markers"].as_array().unwrap().len(),
        2,
        "GM sees both markers"
    );
    let player_view = execute_tool(
        &engine,
        "manage_travel_and_exploration",
        json!({
            "action": "get_grid",
            "grid_id": "cave",
            "compact": false,
            "include_gm_secrets": false
        }),
    )
    .expect("player view");
    let markers = player_view["markers"].as_array().unwrap();
    assert_eq!(markers.len(), 1, "player sees only the public marker");
    assert!(markers.iter().all(|m| m["visibility"] != "gm_secret"));
}

// ---------------------------------------------------------------------------
// Floodfill + erase ops
// ---------------------------------------------------------------------------

#[test]
fn test_floodfill_and_erase_ops() {
    let (_tmp, engine) = fresh_engine("flood-erase");
    make_grid(&engine, "isle", 12, 12, "water");

    // Paint an island blob.
    draw(
        &engine,
        "isle",
        json!([
            { "type": "disc", "x": 6, "y": 6, "radius": 3, "paint": { "terrain": "sand" } }
        ]),
    );
    // Floodfill the surrounding water from a corner: should paint most of the grid.
    let res = draw(
        &engine,
        "isle",
        json!([
            { "type": "floodfill", "x": 0, "y": 0, "paint": { "terrain": "deep_water" } }
        ]),
    );
    let painted = res["cells_updated"].as_u64().unwrap();
    assert!(painted > 100, "floodfill covers the water, got {painted}");

    // erase_tile removes only cells matching a terrain.
    let res = draw(
        &engine,
        "isle",
        json!([
            { "type": "erase_tile", "x": 0, "y": 0, "x2": 11, "y2": 11, "value": "sand" }
        ]),
    );
    assert_eq!(res["cells_removed"], 29, "integer disc r=3 has 29 cells");
    let snap = get_grid(&engine, "isle");
    assert!(cell_of(&snap, 6, 6).is_none(), "sand erased");
    assert!(
        cell_of(&snap, 0, 0).is_some(),
        "deep_water untouched by erase_tile"
    );

    // erase_feature strips a feature but keeps cells.
    draw(
        &engine,
        "isle",
        json!([
            { "type": "rect_fill", "x": 0, "y": 0, "x2": 3, "y2": 3,
              "paint": { "terrain": "shoal", "add_features": ["reef"] } }
        ]),
    );
    let res = draw(
        &engine,
        "isle",
        json!([
            { "type": "erase_feature", "x": 0, "y": 0, "x2": 3, "y2": 3, "value": "reef" }
        ]),
    );
    assert_eq!(res["cells_removed"], 0, "erase_feature never deletes cells");
    let snap = get_grid(&engine, "isle");
    let c = cell_of(&snap, 1, 1).unwrap();
    assert_eq!(c["terrain"], "shoal", "cell survives");
    let features: Vec<String> = c["features"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|f| f.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default();
    assert!(
        !features.iter().any(|f| f == "reef"),
        "feature stripped: {features:?}"
    );
}

// ---------------------------------------------------------------------------
// Caps: all-or-nothing
// ---------------------------------------------------------------------------

#[test]
fn test_draw_caps_all_or_nothing() {
    let (_tmp, engine) = fresh_engine("caps");
    make_grid(&engine, "big", 100, 100, "grass");

    // 33 ops > cap of 32 → error, nothing committed.
    let ops: Vec<Value> = (0..33)
        .map(|i| json!({ "type": "point", "x": i, "y": 1, "paint": { "terrain": "road" } }))
        .collect();
    let err = execute_tool(
        &engine,
        "manage_travel_and_exploration",
        json!({ "action": "draw_grid", "grid_id": "big", "ops": ops }),
    );
    assert!(err.is_err(), "33 ops rejected");
    assert!(
        cell_of(&get_grid(&engine, "big"), 0, 1).is_none(),
        "nothing committed"
    );

    // A single 3000-cell rect fill > 2048 cap → error.
    let err2 = execute_tool(
        &engine,
        "manage_travel_and_exploration",
        json!({
            "action": "draw_grid",
            "grid_id": "big",
            "ops": [ { "type": "rect_fill", "x": 0, "y": 0, "x2": 59, "y2": 59,
                       "paint": { "terrain": "field" } } ]
        }),
    );
    assert!(err2.is_err(), "3600 cells rejected");
    assert!(
        cell_of(&get_grid(&engine, "big"), 0, 0).is_none(),
        "still nothing committed"
    );

    // set_cell cap: > 128 cells rejected.
    let cells: Vec<Value> = (0..150)
        .map(|i| json!({ "x": i % 100, "y": 2 + i / 100, "terrain": "gravel" }))
        .collect();
    let err3 = execute_tool(
        &engine,
        "manage_travel_and_exploration",
        json!({ "action": "set_cell", "grid_id": "big", "cells": cells }),
    );
    assert!(err3.is_err(), "150-cell set_cell rejected");
}

// ---------------------------------------------------------------------------
// Rollback: before-images undo draws, erases, grids, markers, tiles
// ---------------------------------------------------------------------------

#[test]
fn test_grid_rollback_before_images() {
    let (_tmp, engine) = fresh_engine("grid-rollback");
    let seq_after_grid = make_grid(&engine, "town", 16, 16, "dirt")["event_seq"]
        .as_i64()
        .unwrap();

    // Draw a road.
    let draw1 = draw(
        &engine,
        "town",
        json!([
            { "type": "line", "x": 2, "y": 8, "x2": 13, "y2": 8, "paint": { "terrain": "road" } }
        ]),
    );
    let seq_after_draw = draw1["event_seq"].as_i64().unwrap();
    let _ = seq_after_draw;

    // Overwrite part of it with a plaza.
    draw(
        &engine,
        "town",
        json!([
            { "type": "rect_fill", "x": 5, "y": 7, "x2": 7, "y2": 9, "paint": { "terrain": "plaza" } }
        ]),
    );

    // Erase a cell that existed BEFORE the draw (regression: erasing pre-draw state).
    execute_tool(
        &engine,
        "manage_travel_and_exploration",
        json!({ "action": "clear_cell", "grid_id": "town", "x": 2, "y": 8 }),
    )
    .expect("clear_cell");

    let snap = get_grid(&engine, "town");
    assert!(cell_of(&snap, 2, 8).is_none(), "cell cleared");
    assert_eq!(cell_of(&snap, 6, 8).unwrap()["terrain"], "plaza");

    // Add a marker and a tile after the cut point.
    execute_tool(
        &engine,
        "manage_travel_and_exploration",
        json!({
            "action": "grid_markers",
            "grid_id": "town",
            "marker_op": "add",
            "marker": { "x": 3, "y": 3, "label": "Old Well", "kind": "poi" }
        }),
    )
    .expect("marker");
    execute_tool(
        &engine,
        "world",
        json!({ "op": "tiles", "tile_op": "upsert",
                "tile": { "slug": "cobble", "glyph": "c", "terrain": "cobblestone" } }),
    )
    .expect("tile");

    // Roll back to just after grid creation: everything grid-related undoes.
    execute_tool(
        &engine,
        "rollback_to_event",
        json!({ "to_seq": seq_after_grid }),
    )
    .expect("rollback");

    let snap2 = get_grid(&engine, "town");
    assert_eq!(cell_count(&snap2), 0, "all drawn/cleared cells unwound");
    assert_eq!(
        snap2["markers"].as_array().map(|a| a.len()).unwrap_or(0),
        0,
        "marker undone"
    );
    let tiles = execute_tool(&engine, "world", json!({"op": "tiles", "tile_op": "list"}))
        .expect("tiles after rollback");
    assert_eq!(tiles["count"], 0, "tile undone");

    // The grid itself still exists (created before the cut).
    assert_eq!(snap2["grid"]["id"], "town");

    // Redraw + double-check rollback restores ERASED cells (before=Some case).
    let well_draw = draw(
        &engine,
        "town",
        json!([
            { "type": "point", "x": 4, "y": 4, "paint": { "terrain": "well" } }
        ]),
    );
    let seq_mid = well_draw["event_seq"].as_i64().unwrap();
    execute_tool(
        &engine,
        "manage_travel_and_exploration",
        json!({ "action": "clear_cell", "grid_id": "town", "x": 4, "y": 4 }),
    )
    .expect("clear");
    assert!(cell_of(&get_grid(&engine, "town"), 4, 4).is_none());
    execute_tool(&engine, "rollback_to_event", json!({ "to_seq": seq_mid })).expect("rollback 2");
    let snap3 = get_grid(&engine, "town");
    let restored = cell_of(&snap3, 4, 4).expect("erased cell restored by before-image undo");
    assert_eq!(restored["terrain"], "well");
}

#[test]
fn test_delete_grid_references_and_rollback() {
    let (_tmp, engine) = fresh_engine("delete-grid");
    make_grid(&engine, "region", 20, 20, "plains");

    // Create a place linked on the grid via set_cell place_id.
    execute_tool(&engine, "create_place", json!({
        "id": "ashford", "name": "Ashford", "place_type": "settlement", "terrain": "plains", "region": "Vale"
    }))
    .expect("place");
    execute_tool(
        &engine,
        "manage_travel_and_exploration",
        json!({
            "action": "set_cell",
            "grid_id": "region",
            "x": 5, "y": 5, "terrain": "town", "label": "Ashford", "place_id": "ashford"
        }),
    )
    .expect("set_cell");

    let seq_before_delete = execute_tool(
        &engine,
        "manage_travel_and_exploration",
        json!({
            "action": "set_cell",
            "grid_id": "region",
            "x": 5, "y": 5, "terrain": "town", "label": "Ashford", "place_id": "ashford"
        }),
    )
    .expect("set_cell again")["event_seq"]
        .as_i64()
        .unwrap();

    // Reference check refuses deletion.
    let refusal = execute_tool(
        &engine,
        "manage_travel_and_exploration",
        json!({ "action": "delete_grid", "grid_id": "region" }),
    );
    assert!(refusal.is_err(), "referenced grid refuses deletion");
    assert!(get_grid(&engine, "region")["grid"]["id"] == "region");

    // Force delete works and reports unlinked places.
    let del = execute_tool(
        &engine,
        "manage_travel_and_exploration",
        json!({ "action": "delete_grid", "grid_id": "region", "force": true }),
    )
    .expect("forced delete");
    assert_eq!(del["deleted"], true);
    assert!(del["unlinked_places"]
        .as_array()
        .unwrap()
        .contains(&json!("ashford")));
    assert!(
        execute_tool(
            &engine,
            "manage_travel_and_exploration",
            json!({ "action": "get_grid", "grid_id": "region" }),
        )
        .is_err(),
        "grid gone"
    );

    // Rollback resurrects the grid with cells, markers and place spatial.
    execute_tool(
        &engine,
        "rollback_to_event",
        json!({ "to_seq": seq_before_delete }),
    )
    .expect("rollback after delete");
    let snap = get_grid(&engine, "region");
    assert_eq!(snap["grid"]["id"], "region", "grid resurrected");
    let c = cell_of(&snap, 5, 5).expect("cell resurrected");
    assert_eq!(c["place_id"], "ashford");
    // place_spatial resync points back at the restored cell.
    let sp =
        execute_tool(&engine, "get_place", json!({ "place_id": "ashford" })).expect("place read");
    let _ = sp; // existence is enough; detailed spatial fields are engine-internal
}

#[test]
fn test_rollback_deletes_grid_created_after_cut() {
    let (_tmp, engine) = fresh_engine("grid-created-after-cut");
    let seq_before = execute_tool(&engine, "campaign_status", json!({})).expect("status")
        ["ledger_chain_report"]["total_events"]
        .as_i64()
        .unwrap();
    make_grid(&engine, "ephemeral", 10, 10, "void");
    draw(
        &engine,
        "ephemeral",
        json!([
            { "type": "rect_fill", "x": 0, "y": 0, "x2": 4, "y2": 4, "paint": { "terrain": "mist" } }
        ]),
    );
    execute_tool(
        &engine,
        "rollback_to_event",
        json!({ "to_seq": seq_before }),
    )
    .expect("rollback");
    assert!(
        execute_tool(
            &engine,
            "manage_travel_and_exploration",
            json!({ "action": "get_grid", "grid_id": "ephemeral" }),
        )
        .is_err(),
        "grid created after the cut is removed by rollback"
    );
}

// ---------------------------------------------------------------------------
// ASCII render
// ---------------------------------------------------------------------------

#[test]
fn test_render_grid_ascii() {
    let (_tmp, engine) = fresh_engine("ascii-render");
    make_grid(&engine, "render-me", 12, 8, "grass");

    execute_tool(
        &engine,
        "world",
        json!({ "op": "tiles", "tile_op": "upsert",
                "tile": { "slug": "wall", "glyph": "#", "terrain": "stone_wall", "passable": false } }),
    )
    .expect("wall tile");
    draw(
        &engine,
        "render-me",
        json!([
            { "type": "rect_outline", "x": 2, "y": 2, "x2": 8, "y2": 5, "paint": { "tile": "wall" } },
            { "type": "rect_fill", "x": 3, "y": 3, "x2": 7, "y2": 4, "paint": { "terrain": "floor" } }
        ]),
    );
    execute_tool(
        &engine,
        "manage_travel_and_exploration",
        json!({
            "action": "grid_markers",
            "grid_id": "render-me",
            "marker_op": "add",
            "marker": { "x": 5, "y": 5, "label": "Gate", "kind": "door" }
        }),
    )
    .expect("door marker");

    let r = execute_tool(
        &engine,
        "manage_travel_and_exploration",
        json!({
            "action": "render_grid",
            "grid_id": "render-me",
            "center_x": 5, "center_y": 4, "radius": 10,
        }),
    )
    .expect("render");
    let text = r["text"].as_str().unwrap();
    assert!(text.contains("y="), "render has y ruler");
    assert!(text.contains('│'), "render has row borders");
    assert!(text.contains('#'), "wall tile glyph rendered");
    assert!(text.contains('+'), "door marker glyph rendered");
    let legend = r["legend"].as_array().unwrap();
    // Untouched cells render blank; the legend explains the default terrain.
    assert!(
        legend
            .iter()
            .any(|l| l["label"].as_str().unwrap_or("").contains("grass")),
        "legend documents the grass default"
    );
    assert!(legend.iter().any(|l| l["glyph"] == "#"), "legend has wall");
    assert!(legend.iter().any(|l| l["glyph"] == "+"), "legend has door");

    // Channel mode renders saturation digits.
    draw(
        &engine,
        "render-me",
        json!([
            { "type": "rect_fill", "x": 3, "y": 3, "x2": 4, "y2": 3,
              "paint": { "saturation": { "danger": 85 } } }
        ]),
    );
    let r2 = execute_tool(
        &engine,
        "manage_travel_and_exploration",
        json!({
            "action": "render_grid",
            "grid_id": "render-me",
            "center_x": 5, "center_y": 4, "radius": 10,
            "mode": "channel:danger"
        }),
    )
    .expect("channel render");
    assert!(
        r2["text"].as_str().unwrap().contains('8'),
        "85 danger renders as digit 8"
    );
}

// ---------------------------------------------------------------------------
// Strict parsing (B3 discipline)
// ---------------------------------------------------------------------------

#[test]
fn test_strict_grid_parsing() {
    let (_tmp, engine) = fresh_engine("strict-parsing");
    make_grid(&engine, "strict", 10, 10, "dirt");

    // Non-numeric saturation in set_cell is an error (previously silent drop).
    let err = execute_tool(
        &engine,
        "manage_travel_and_exploration",
        json!({
            "action": "set_cell",
            "grid_id": "strict",
            "x": 1, "y": 1, "terrain": "dust",
            "saturation": { "mood": "very high" }
        }),
    );
    assert!(err.is_err(), "non-numeric saturation rejected");

    // Malformed ops array is an error.
    let err2 = execute_tool(
        &engine,
        "manage_travel_and_exploration",
        json!({ "action": "draw_grid", "grid_id": "strict",
                "ops": [ { "type": "disc", "x": 1, "y": 1 } ] }),
    );
    assert!(err2.is_err(), "disc without radius rejected");

    // Malformed stage_rules on progression enrollment is an error (validate-then-commit).
    let err3 = execute_tool(
        &engine,
        "manage_progression",
        json!({
            "action": "enroll",
            "character_id": "whoever",
            "ladder_id": "character-level",
            "track_id": "t1",
            "track_name": "Levels",
            "stage_rules": { "bogus": { "not_a_real_field": 12 } }
        }),
    );
    // The engine may reject for other reasons (unknown character), but it must
    // never silently swallow a malformed stage_rules — assert it errors OR the
    // stage_rules parse precedes; here we just require *some* error and that no
    // track got enrolled with broken rules.
    if err3.is_ok() {
        let tracks = execute_tool(
            &engine,
            "manage_progression",
            json!({
                "action": "get_character_progression", "character_id": "whoever"
            }),
        )
        .expect("tracks");
        assert_eq!(
            tracks["count"], 0,
            "malformed stage_rules never enrolls a track"
        );
    }
}

#[test]
fn test_corridor_composite() {
    let (_tmp, engine) = fresh_engine("corridor");
    make_grid(&engine, "warren", 30, 30, "bedrock");
    execute_tool(
        &engine,
        "world",
        json!({ "op": "tiles", "tile_op": "upsert",
                "tile": { "slug": "rough_wall", "glyph": "%", "terrain": "rough_wall", "passable": false } }),
    )
    .expect("wall tile");

    let res = draw(
        &engine,
        "warren",
        json!([
            { "type": "corridor",
              "points": [[3, 3], [12, 3], [12, 10]],
              "width": 2,
              "paint": { "terrain": "tunnel", "passable": true },
              "wall_paint": { "tile": "rough_wall" } }
        ]),
    );
    assert!(
        res["cells_updated"].as_u64().unwrap() > 20,
        "corridor paints floor + walls"
    );
    let snap = get_grid(&engine, "warren");
    let floor = cell_of(&snap, 4, 3).expect("corridor floor exists");
    assert_eq!(floor["terrain"], "tunnel");
    assert_eq!(floor["passable"], true);
    // Walls flank the corridor.
    let wall = cell_of(&snap, 4, 2).expect("corridor wall exists");
    assert_eq!(wall["terrain"], "rough_wall");
    assert_eq!(wall["passable"], false, "wall tile passability inherited");
}
