//! M5: persistent materialized projections — equivalence coverage.
//!
//! After every mutation kind, the INCREMENTAL materialized read (checkpoint rows +
//! tail application) must produce byte-identical projections to a forced FULL
//! ledger replay. Also covers persistence across engine restarts, rollback
//! (watermark invalidation), single-place reads, and point-in-time (`as_of_seq`)
//! queries still using the replay path.

use chronicle::engine::CampaignEngine;
use chronicle::mcp::execute_tool;
use chronicle::models::WorldClock;
use chronicle::projection::{
    load_all_character_projections, load_all_place_projections, load_place_projection,
};
use serde_json::json;

fn init_engine(dir: &std::path::Path) -> CampaignEngine {
    let mut engine = CampaignEngine::open(dir).unwrap();
    engine.set_auto_compile(false);
    let _ = engine.init_campaign(
        "Materialization Equivalence",
        "M5 incremental vs full replay",
        "dnd5e",
        Some(WorldClock::default()),
    );
    engine
}

fn tool(engine: &CampaignEngine, name: &str, args: serde_json::Value) {
    execute_tool(engine, name, args).unwrap_or_else(|e| panic!("tool {name} failed: {e}"));
}

/// The materialized (incremental) read must equal a forced full replay, for both
/// characters and places, and single-place reads must agree with the map.
fn assert_equivalence(engine: &CampaignEngine) {
    let mat_chars = load_all_character_projections(engine.db(), None).unwrap();
    let mat_places = load_all_place_projections(engine.db(), None).unwrap();

    engine.db().wipe_projections().unwrap();
    let full_chars = load_all_character_projections(engine.db(), None).unwrap();
    let full_places = load_all_place_projections(engine.db(), None).unwrap();

    assert_eq!(
        serde_json::to_value(&mat_chars).unwrap(),
        serde_json::to_value(&full_chars).unwrap(),
        "character projections diverged from full replay"
    );
    assert_eq!(
        serde_json::to_value(&mat_places).unwrap(),
        serde_json::to_value(&full_places).unwrap(),
        "place projections diverged from full replay"
    );

    for (pid, pp) in &full_places {
        let single = load_place_projection(engine.db(), pid, None).unwrap();
        assert_eq!(
            serde_json::to_value(&single).unwrap(),
            serde_json::to_value(pp).unwrap(),
            "single-place read diverged for {pid}"
        );
    }
}

#[test]
fn materialized_matches_full_replay_across_mutation_kinds() {
    let tmp = tempfile::tempdir().unwrap();
    let engine = init_engine(tmp.path());

    for (id, name) in [
        ("tavern", "The Tavern"),
        ("forest", "Old Forest"),
        ("keep", "Stone Keep"),
    ] {
        tool(
            &engine,
            "create_place",
            json!({ "id": id, "name": name, "initial_weather": "Clear" }),
        );
    }
    tool(
        &engine,
        "create_character",
        json!({ "id": "kai", "name": "Kai", "kind": "pc", "initial_location": "tavern" }),
    );
    tool(
        &engine,
        "create_character",
        json!({ "id": "mori", "name": "Mori", "kind": "npc", "initial_location": "forest" }),
    );
    tool(
        &engine,
        "create_character",
        json!({ "id": "vex", "name": "Vex", "kind": "pc", "initial_location": "keep" }),
    );
    assert_equivalence(&engine);

    // Character mutations -------------------------------------------------
    tool(
        &engine,
        "move_character",
        json!({ "character_id": "kai", "to_place_id": "forest" }),
    );
    assert_equivalence(&engine);

    tool(
        &engine,
        "modify_character_resource",
        json!({ "character_id": "kai", "resource": "hp", "delta": -4 }),
    );
    tool(
        &engine,
        "modify_character_resource",
        json!({ "character_id": "kai", "resource": "hp", "set_max": 30 }),
    );
    assert_equivalence(&engine);

    tool(
        &engine,
        "modify_character_stat",
        json!({ "character_id": "kai", "stat": "Might", "delta": 1 }),
    );
    tool(
        &engine,
        "set_character_status",
        json!({ "character_id": "kai", "alive_status": "Injured", "reason": "wolf bite" }),
    );
    assert_equivalence(&engine);

    tool(
        &engine,
        "update_character_condition",
        json!({ "character_id": "kai", "action": "add", "name": "Poisoned" }),
    );
    tool(
        &engine,
        "update_character_condition",
        json!({ "character_id": "kai", "action": "add", "name": "Bleeding" }),
    );
    tool(
        &engine,
        "update_character_condition",
        json!({ "character_id": "kai", "action": "remove", "name": "Poisoned" }),
    );
    assert_equivalence(&engine);

    tool(
        &engine,
        "update_character_equipment",
        json!({ "character_id": "kai", "action": "acquire", "name": "lantern", "quantity": 2, "tags": ["tool", "light"] }),
    );
    tool(
        &engine,
        "update_character_equipment",
        json!({ "character_id": "kai", "action": "remove", "name": "lantern", "quantity": 1 }),
    );
    tool(
        &engine,
        "update_character_equipment",
        json!({ "character_id": "kai", "action": "equip", "name": "lantern" }),
    );
    assert_equivalence(&engine);

    tool(
        &engine,
        "upsert_character_skill",
        json!({ "character_id": "kai", "name": "Stealth", "add_xp": 30 }),
    );
    tool(
        &engine,
        "upsert_character_technique",
        json!({ "character_id": "kai", "name": "Shadow Step", "tier": "1", "cost": "1 focus" }),
    );
    tool(
        &engine,
        "update_character_goal",
        json!({ "character_id": "kai", "goal": "Find the lost map" }),
    );
    tool(
        &engine,
        "update_character_goal",
        json!({ "character_id": "kai", "goal": "Find the lost map", "completed": true }),
    );
    assert_equivalence(&engine);

    // Place mutations -----------------------------------------------------
    tool(
        &engine,
        "update_place",
        json!({ "place_id": "forest", "action": "weather", "weather": "Storm" }),
    );
    tool(
        &engine,
        "update_place",
        json!({ "place_id": "forest", "action": "add_condition", "condition": "Flooded" }),
    );
    tool(
        &engine,
        "update_place",
        json!({ "place_id": "forest", "action": "control", "faction": "bandits", "danger_level": "high" }),
    );
    tool(
        &engine,
        "update_place",
        json!({ "place_id": "forest", "action": "landmark", "landmark_name": "Old Well", "landmark_kind": "ruin", "description": "dried up" }),
    );
    tool(
        &engine,
        "update_place",
        json!({ "place_id": "forest", "action": "route", "destination_id": "keep", "travel_time": "2 days", "terrain_difficulty": "muddy" }),
    );
    assert_equivalence(&engine);

    // Clock change (season roll): every place's derived season/weather refolds.
    tool(
        &engine,
        "advance_time",
        json!({ "minutes": 60 * 24 * 200, "reason": "season passes" }),
    );
    assert_equivalence(&engine);

    // Ledger movement + actor-targeted dice + unrelated lore ----------------
    tool(
        &engine,
        "log_event",
        json!({ "title": "Ambush", "details": "wolves", "location_id": "forest", "affected_entities": ["kai", "forest"] }),
    );
    tool(
        &engine,
        "roll_dice",
        json!({ "expression": "1d20+3", "actor_id": "kai", "location_id": "forest", "log_to_ledger": true }),
    );
    tool(
        &engine,
        "upsert_lore",
        json!({ "id": "wolf-lore", "title": "Wolves", "category": "creature", "body": "They hunt at dusk.", "visibility": "public" }),
    );
    assert_equivalence(&engine);

    // New entities mid-stream ----------------------------------------------
    tool(
        &engine,
        "create_character",
        json!({ "id": "nix", "name": "Nix", "kind": "pc", "initial_location": "keep" }),
    );
    tool(
        &engine,
        "create_place",
        json!({ "id": "cave", "name": "Dark Cave" }),
    );
    assert_equivalence(&engine);

    // Renames: alias bucketing + row-key migration ---------------------------
    tool(
        &engine,
        "rename_or_merge_entity",
        json!({ "register": "character", "old_id": "kai", "new_id": "kai-stormbird", "reason": "title earned" }),
    );
    assert_equivalence(&engine);
    tool(
        &engine,
        "rename_or_merge_entity",
        json!({ "register": "place", "old_id": "forest", "new_id": "deep-forest", "reason": "renaming" }),
    );
    assert_equivalence(&engine);

    // Deletion ---------------------------------------------------------------
    tool(
        &engine,
        "delete_entity",
        json!({ "register": "character", "entity_id": "mori", "reason": "left the story" }),
    );
    assert_equivalence(&engine);

    // Post-rename mutations must land on the canonical ids.
    tool(
        &engine,
        "modify_character_resource",
        json!({ "character_id": "kai-stormbird", "resource": "hp", "delta": -2 }),
    );
    tool(
        &engine,
        "update_place",
        json!({ "place_id": "deep-forest", "action": "weather", "weather": "Fog" }),
    );
    assert_equivalence(&engine);

    // Point-in-time reads still work off the replay path.
    let as_of = load_all_character_projections(engine.db(), Some(3)).unwrap();
    assert!(!as_of.is_empty());
}

#[test]
fn materialized_state_survives_engine_restart_and_rollback() {
    let tmp = tempfile::tempdir().unwrap();
    let seq_mid;
    {
        let engine = init_engine(tmp.path());
        tool(
            &engine,
            "create_place",
            json!({ "id": "tavern", "name": "Tavern" }),
        );
        tool(
            &engine,
            "create_character",
            json!({
                "id": "kai", "name": "Kai", "kind": "pc", "initial_location": "tavern",
                "initial_resources": { "hp": { "current": 100, "max": 100, "unit": "hp" } }
            }),
        );
        tool(
            &engine,
            "modify_character_resource",
            json!({ "character_id": "kai", "resource": "hp", "delta": -3 }),
        );
        assert_equivalence(&engine);
        seq_mid = engine.db().max_event_seq().unwrap();

        // Post-checkpoint mutations.
        tool(
            &engine,
            "modify_character_resource",
            json!({ "character_id": "kai", "resource": "hp", "delta": -5 }),
        );
        tool(
            &engine,
            "move_character",
            json!({ "character_id": "kai", "to_place_id": "tavern" }),
        );
        assert_equivalence(&engine);
    } // engine dropped — materialized rows must persist in campaign.db

    // Reopen: the watermark and rows survive the restart, and the incremental
    // path (not a full rebuild) must serve identical results.
    {
        let engine = CampaignEngine::open(tmp.path()).unwrap();
        assert_equivalence(&engine);

        // Rollback across the checkpoint: the ledger rewrite must invalidate the
        // materialization (rows wiped), rebuild from surviving events, and stay
        // equivalent.
        let (_backup, _report) = engine.rollback_to_seq(seq_mid).unwrap();
        assert_equivalence(&engine);
        let hp = load_all_character_projections(engine.db(), None)
            .unwrap()
            .get("kai")
            .unwrap()
            .current
            .resources
            .get("hp")
            .cloned();
        let Some(hp) = hp else {
            panic!("kai must still have an hp pool after rollback");
        };
        assert_eq!(
            hp.current, 97,
            "rollback must restore the -5 hp event's state"
        );
    }
}

#[test]
fn materialization_rebuilds_after_watermark_corruption() {
    let tmp = tempfile::tempdir().unwrap();
    let engine = init_engine(tmp.path());
    tool(
        &engine,
        "create_place",
        json!({ "id": "tavern", "name": "Tavern" }),
    );
    tool(
        &engine,
        "create_character",
        json!({
            "id": "kai", "name": "Kai", "kind": "pc", "initial_location": "tavern",
            "initial_resources": { "hp": { "current": 100, "max": 100, "unit": "hp" } }
        }),
    );
    tool(
        &engine,
        "modify_character_resource",
        json!({ "character_id": "kai", "resource": "hp", "delta": -7 }),
    );
    assert_equivalence(&engine);

    // Simulate a corrupted cache: advance the watermark past the ledger (the
    // state rollback/restore leaves behind) and poison one row's state JSON.
    engine
        .db()
        .save_projection_state(
            "character",
            9999,
            1,
            "{}",
            &[(
                "kai".to_string(),
                "not-json".to_string(),
                "{corrupted".to_string(),
                "[1,2,3]".to_string(),
            )],
            &[],
        )
        .unwrap();
    // The poisoned rows force the full-replay fallback, which re-materializes.
    assert_equivalence(&engine);
    let hp = load_all_character_projections(engine.db(), None)
        .unwrap()
        .get("kai")
        .unwrap()
        .current
        .resources
        .get("hp")
        .cloned()
        .unwrap();
    assert_eq!(
        hp.current, 93,
        "re-materialization must restore the true state"
    );
}
