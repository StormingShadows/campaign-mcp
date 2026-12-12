use chronicle::engine::CampaignEngine;
use chronicle::maintenance::{
    delete_entity, diagnose_campaign, rename_or_merge_entity, DeleteEntityRequest,
    RenameOrMergeRequest,
};
use chronicle::mcp::{enforce_tool_scope, execute_tool, ToolScope};
use chronicle::models::slugify;
use chronicle::world_sim::parse_distance_or_hours_km;
use serde_json::{json, Value};
use tempfile::TempDir;

#[test]
fn test_travel_distance_word_boundaries() {
    // "30 minutes" must NOT match the "mi" substring as 30 miles (48.3 km).
    let (km, est) = parse_distance_or_hours_km("30 minutes", "").expect("30 minutes parses");
    assert!(est, "30 minutes should be an estimated duration distance");
    assert!(
        (km - 2.3).abs() < 0.2,
        "expected ~2.3 km for 30 min walk, got {km}"
    );

    // "militia" must NOT match "li"
    let (km2, est2) =
        parse_distance_or_hours_km("2 hours", "past the militia checkpoint").expect("2h parses");
    assert!(est2);
    assert!((km2 - 9.0).abs() < 0.2, "expected 9.0 km for 2h, got {km2}");

    // Real distance units still parse accurately as non-estimated
    assert_eq!(parse_distance_or_hours_km("30 mi", ""), Some((48.3, false)));
    assert_eq!(
        parse_distance_or_hours_km("10 miles", ""),
        Some((16.1, false))
    );
    assert_eq!(parse_distance_or_hours_km("10 li", ""), Some((5.0, false)));
    assert_eq!(parse_distance_or_hours_km("12 km", ""), Some((12.0, false)));
}

#[test]
fn test_unicode_hanzi_slugify_avoids_collisions() {
    // Existing ASCII and mixed Latin+Hanzi slugs remain 100% backward-compatible
    assert_eq!(slugify("Yan Shichuan (严石川)"), "yan-shichuan");
    assert_eq!(
        slugify("Hundred Blossoms Garden"),
        "hundred-blossoms-garden"
    );
    // Pure Hanzi / CJK names produce deterministic ASCII [a-z0-9-] slugs and never collide on "unnamed"
    let s1 = slugify("段明石");
    let s2 = slugify("苏明石");
    assert_ne!(s1, "unnamed");
    assert_ne!(s2, "unnamed");
    assert_ne!(s1, s2);
    assert_eq!(slugify(&s1), s1, "Unicode hash slug must be idempotent");
    assert!(s1
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'));
    // Punctuation-only still falls back to "unnamed"
    assert_eq!(slugify("!!!"), "unnamed");
    assert_eq!(slugify("   "), "unnamed");
}

#[test]
fn test_rollback_resurrects_deleted_and_renamed_characters_places_and_histories() {
    let tmp = TempDir::new().unwrap();
    let mut engine = CampaignEngine::open(tmp.path()).unwrap();
    engine.set_auto_compile(false);
    engine
        .init_campaign("Rollback Test", "resurrection", "dnd5e", None)
        .unwrap();

    execute_tool(
        &engine,
        "create_character",
        json!({ "id": "duan-mingshi", "name": "Duan Mingshi", "kind": "npc" }),
    )
    .unwrap();
    execute_tool(
        &engine,
        "create_place",
        json!({ "id": "stone-hall", "name": "Stone Hall", "place_type": "guildhall" }),
    )
    .unwrap();
    let hist_res = execute_tool(
        &engine,
        "add_entity_history",
        json!({
            "entity_id": "stone-hall",
            "entity_kind": "place",
            "era_or_date": "Year 1",
            "title": "Founding",
            "details": "Carved from river slate."
        }),
    )
    .unwrap();
    let hist_id = hist_res["history"]["id"].as_i64().unwrap();
    let checkpoint_seq = engine.db().max_event_seq().unwrap();

    // 1. Delete character & history, then rollback -> both must resurrect!
    delete_entity(
        &engine,
        DeleteEntityRequest {
            register: "character".to_string(),
            entity_id: "duan-mingshi".to_string(),
            remove_backing_file: false,
            cleanup_relations: true,
            reason: "accidental delete".to_string(),
        },
    )
    .unwrap();
    delete_entity(
        &engine,
        DeleteEntityRequest {
            register: "entity_history".to_string(),
            entity_id: hist_id.to_string(),
            remove_backing_file: false,
            cleanup_relations: false,
            reason: "accidental history delete".to_string(),
        },
    )
    .unwrap();
    assert!(engine
        .db()
        .get_character_baseline("duan-mingshi")
        .unwrap()
        .is_none());
    assert!(engine
        .db()
        .list_histories_for_entity("stone-hall")
        .unwrap()
        .is_empty());

    engine.rollback_to_seq(checkpoint_seq).unwrap();
    assert!(
        engine
            .db()
            .get_character_baseline("duan-mingshi")
            .unwrap()
            .is_some(),
        "deleted character must be resurrected on rollback"
    );
    assert_eq!(
        engine
            .db()
            .list_histories_for_entity("stone-hall")
            .unwrap()
            .len(),
        1,
        "deleted entity_history must be resurrected on rollback"
    );

    // 2. Rename character & place, then rollback -> original IDs must resurrect cleanly!
    rename_or_merge_entity(
        &engine,
        RenameOrMergeRequest {
            register: "character".to_string(),
            old_id: "duan-mingshi".to_string(),
            new_id: "suan-mingshi".to_string(),
            allow_merge: false,
            reason: "test rename".to_string(),
        },
    )
    .unwrap();
    rename_or_merge_entity(
        &engine,
        RenameOrMergeRequest {
            register: "place".to_string(),
            old_id: "stone-hall".to_string(),
            new_id: "slate-hall".to_string(),
            allow_merge: false,
            reason: "test rename".to_string(),
        },
    )
    .unwrap();
    assert!(engine
        .db()
        .get_character_baseline("duan-mingshi")
        .unwrap()
        .is_none());
    assert!(engine
        .db()
        .get_place_baseline("stone-hall")
        .unwrap()
        .is_none());

    engine.rollback_to_seq(checkpoint_seq).unwrap();
    assert!(
        engine
            .db()
            .get_character_baseline("duan-mingshi")
            .unwrap()
            .is_some(),
        "renamed character must resurrect under original ID on rollback"
    );
    assert!(
        engine
            .db()
            .get_place_baseline("stone-hall")
            .unwrap()
            .is_some(),
        "renamed place must resurrect under original ID on rollback"
    );
}

#[test]
fn test_rename_carryable_text_keeps_catalog_item_synced() {
    let tmp = TempDir::new().unwrap();
    let mut engine = CampaignEngine::open(tmp.path()).unwrap();
    engine.set_auto_compile(false);
    engine
        .init_campaign("Text Sync", "rename sync", "dnd5e", None)
        .unwrap();

    execute_tool(
        &engine,
        "upsert_text",
        json!({
            "id": "old-scroll",
            "title": "Old Scroll",
            "medium": "scroll",
            "subject": "history",
            "read_status": "read",
            "summary": "A worn scroll.",
            "content": "Body text."
        }),
    )
    .unwrap();
    assert!(engine
        .db()
        .get_catalog_item("old-scroll")
        .unwrap()
        .is_some());

    rename_or_merge_entity(
        &engine,
        RenameOrMergeRequest {
            register: "text".to_string(),
            old_id: "old-scroll".to_string(),
            new_id: "new-scroll".to_string(),
            allow_merge: false,
            reason: "normalize slug".to_string(),
        },
    )
    .unwrap();

    assert!(engine
        .db()
        .get_catalog_item("old-scroll")
        .unwrap()
        .is_none());
    let synced = engine
        .db()
        .get_catalog_item("new-scroll")
        .unwrap()
        .expect("paired CatalogItem must be renamed alongside StoryText");
    assert_eq!(synced.linked_text_id.as_deref(), Some("new-scroll"));

    let diag = diagnose_campaign(&engine).unwrap();
    assert!(
        !diag
            .findings
            .iter()
            .any(|f| f.code == "UNSYNCED_CARRYABLE_TEXT"),
        "no UNSYNCED_CARRYABLE_TEXT findings should remain: {:?}",
        diag.findings
    );
}

#[test]
fn test_read_public_gm_secret_wall_and_roll_dice_scope() {
    let tmp = TempDir::new().unwrap();
    let engine = CampaignEngine::open(tmp.path()).unwrap();
    engine
        .init_campaign("Epistemic Wall", "secret leak audit", "dnd5e", None)
        .unwrap();

    const CANARY_LORE: &str = "CANARY_SECRET_LORE_991";
    const CANARY_TEXT: &str = "CANARY_UNREAD_TEXT_992";
    const CANARY_MECH: &str = "CANARY_UNREAD_MECH_993";
    const CANARY_REL: &str = "CANARY_SECRET_REL_994";
    const CANARY_HIST: &str = "CANARY_SECRET_HIST_995";
    const CANARY_KNOW: &str = "CANARY_SECRET_KNOW_996";
    const CANARY_GRID: &str = "CANARY_SECRET_GRID_997";

    execute_tool(
        &engine,
        "create_character",
        json!({
            "id": "hero",
            "name": "Hero",
            "kind": "pc",
            "notes": "CANARY_CHAR_GM_NOTE"
        }),
    )
    .unwrap();
    execute_tool(
        &engine,
        "create_place",
        json!({
            "id": "citadel",
            "name": "Citadel",
            "place_type": "fortress",
            "notes": "CANARY_PLACE_GM_NOTE"
        }),
    )
    .unwrap();
    engine.move_character("hero", "citadel", "").unwrap();

    execute_tool(
        &engine,
        "upsert_lore",
        json!({
            "id": "secret-plot",
            "title": "Secret Plot",
            "category": "secrets",
            "visibility": "gm_secret",
            "always_include": true,
            "summary": "Secret",
            "body": CANARY_LORE
        }),
    )
    .unwrap();

    execute_tool(
        &engine,
        "upsert_text",
        json!({
            "id": "sealed-tome",
            "title": "Sealed Tome",
            "medium": "book",
            "subject": "ritual",
            "read_status": "undiscovered",
            "holder_or_location_id": "citadel",
            "summary": "A locked grimoire.",
            "content": CANARY_TEXT,
            "mechanics_or_unlocks": [CANARY_MECH],
            "gm_notes": "CANARY_TEXT_GM_NOTE"
        }),
    )
    .unwrap();

    execute_tool(
        &engine,
        "upsert_relation",
        json!({
            "source_id": "hero",
            "source_kind": "character",
            "relation_type": "SECRET_PAWN",
            "target_id": "citadel",
            "target_kind": "place",
            "visibility": "gm_secret",
            "notes": CANARY_REL
        }),
    )
    .unwrap();

    execute_tool(
        &engine,
        "add_entity_history",
        json!({
            "entity_id": "citadel",
            "entity_kind": "place",
            "era_or_date": "Age 0",
            "title": "Hidden Pact",
            "details": CANARY_HIST,
            "visibility": "gm_secret"
        }),
    )
    .unwrap();

    execute_tool(
        &engine,
        "record_knowledge",
        json!({
            "claim_id": "secret-claim",
            "subject": "citadel",
            "claim": CANARY_KNOW,
            "truth_status": "false",
            "visibility": "gm_secret",
            "known_by": []
        }),
    )
    .unwrap();

    execute_tool(
        &engine,
        "world",
        json!({
            "op": "upsert_grid",
            "grid_id": "citadel-map",
            "name": "Citadel Map",
            "scale_kind": "local"
        }),
    )
    .unwrap();
    execute_tool(
        &engine,
        "world",
        json!({
            "op": "set_cell",
            "grid_id": "citadel-map",
            "x": 0,
            "y": 0,
            "terrain": "stone",
            "label": "Vault",
            "gm_notes": CANARY_GRID
        }),
    )
    .unwrap();

    engine.compile_docs().unwrap();

    let call_public = |tool: &str, mut args: Value| -> anyhow::Result<Value> {
        enforce_tool_scope(ToolScope::ReadPublic, "player-1", tool, &mut args)?;
        execute_tool(&engine, tool, args)
    };

    // 1. doc:gm/... mirror bypass MUST be blocked for ReadPublic!
    assert!(
        call_public(
            "read_campaign_file",
            json!({ "target": "doc:gm/lore/secrets/secret-plot.md" })
        )
        .is_err(),
        "ReadPublic must not read docs/gm/ mirror"
    );
    let list_res = call_public("read_campaign_file", json!({ "target": "list" })).unwrap();
    let list_s = list_res.to_string();
    assert!(
        !list_s.contains("doc:gm/"),
        "list mode must not inventory docs/gm/: {list_s}"
    );

    // 2. ChatGPT fetch MUST NOT serve docs/gm/ or gm_secret lore
    assert!(call_public("fetch", json!({ "id": "lore:secret-plot" })).is_err());
    let fetch_char = call_public("fetch", json!({ "id": "character:hero" }))
        .unwrap()
        .to_string();
    assert!(!fetch_char.contains("CANARY_CHAR_GM_NOTE"));

    // 3. get_scene_context(player) MUST seal undiscovered texts & omit GM-secret lore
    let ctx = call_public(
        "get_scene_context",
        json!({ "place_id": "citadel", "format": "json" }),
    )
    .unwrap()
    .to_string();
    assert!(!ctx.contains(CANARY_LORE));
    assert!(!ctx.contains(CANARY_TEXT));
    assert!(!ctx.contains(CANARY_MECH));

    // 4. get_character, get_place, search_relations, search_all, search_knowledge, search_histories, get_grid
    let gc = call_public("get_character", json!({ "character_id": "hero" }))
        .unwrap()
        .to_string();
    assert!(!gc.contains("CANARY_CHAR_GM_NOTE"));
    assert!(!gc.contains(CANARY_REL));

    let gp = call_public(
        "get_place",
        json!({ "place_id": "citadel", "event_log_limit": 5 }),
    )
    .unwrap()
    .to_string();
    assert!(!gp.contains("CANARY_PLACE_GM_NOTE"));
    assert!(!gp.contains(CANARY_REL));

    let sr = call_public("search_relations", json!({}))
        .unwrap()
        .to_string();
    assert!(!sr.contains(CANARY_REL));

    let sa = call_public("search_all", json!({ "query": "CANARY" }))
        .unwrap()
        .to_string();
    assert!(!sa.contains(CANARY_LORE));
    assert!(!sa.contains(CANARY_REL));
    assert!(!sa.contains(CANARY_HIST));

    let sk = call_public("search_knowledge", json!({}))
        .unwrap()
        .to_string();
    assert!(!sk.contains(CANARY_KNOW));

    let sh = call_public("search_histories", json!({}))
        .unwrap()
        .to_string();
    assert!(!sh.contains(CANARY_HIST));

    let grid = call_public(
        "world",
        json!({ "op": "get_grid", "grid_id": "citadel-map" }),
    )
    .unwrap()
    .to_string();
    assert!(!grid.contains(CANARY_GRID));

    // 5. roll_dice at ReadPublic must refuse ledger writes but allow non-logged rolls
    assert!(
        call_public("roll_dice", json!({ "expression": "1d20" })).is_err(),
        "default roll_dice (log_to_ledger=true) must require Write scope"
    );
    assert!(
        call_public(
            "roll_dice",
            json!({ "expression": "1d20", "log_to_ledger": false })
        )
        .is_ok(),
        "read-only roll_dice (log_to_ledger=false) should succeed at ReadPublic"
    );

    // 6. Bounded i64 rejects absurd numeric deltas cleanly
    assert!(execute_tool(
        &engine,
        "modify_character_resource",
        json!({ "character_id": "hero", "resource": "HP", "delta": i64::MAX })
    )
    .is_err());
    assert!(execute_tool(
        &engine,
        "manage_clock",
        json!({ "action": "create", "name": "Test Clock", "cadence_hours": 24, "auto_reset": true })
    )
    .is_ok());
}

#[test]
fn test_rollback_never_resurrects_deleted_or_retired_clocks() {
    let tmp = TempDir::new().unwrap();
    let mut engine = CampaignEngine::open(tmp.path()).unwrap();
    engine.set_auto_compile(false);
    engine
        .init_campaign("Zombie Clock Test", "clock rollback", "dnd5e", None)
        .unwrap();

    // Create two auto-ticking clocks (like the Southern Market Inn rent clock)
    execute_tool(
        &engine,
        "manage_clock",
        json!({
            "action": "create",
            "clock_id": "zombie-rent",
            "name": "Inn Rent",
            "kind": "upkeep",
            "segments": 30,
            "cadence_hours": 24,
            "auto_reset": true
        }),
    )
    .unwrap();
    execute_tool(
        &engine,
        "manage_clock",
        json!({
            "action": "create",
            "clock_id": "retired-quest",
            "name": "Old Quest",
            "kind": "quest",
            "segments": 6,
            "cadence_hours": 24,
            "auto_reset": true
        }),
    )
    .unwrap();

    // Delete the first clock and retire/disable cadence on the second
    execute_tool(
        &engine,
        "manage_clock",
        json!({ "action": "delete", "clock_id": "zombie-rent", "reason": "Moved out" }),
    )
    .unwrap();
    execute_tool(
        &engine,
        "manage_clock",
        json!({
            "action": "update",
            "clock_id": "retired-quest",
            "status": "completed",
            "cadence_hours": 0,
            "auto_reset": false,
            "reason": "Finished"
        }),
    )
    .unwrap();

    let checkpoint_seq = engine.db().max_event_seq().unwrap();

    // Log a later event and roll back to checkpoint_seq
    execute_tool(
        &engine,
        "log_event",
        json!({ "title": "Later turn", "details": "Will be rolled back" }),
    )
    .unwrap();
    engine.rollback_to_seq(checkpoint_seq).unwrap();

    // Deleted clock must stay deleted (never resurrect!)
    assert!(
        engine.db().get_clock("zombie-rent").unwrap().is_none(),
        "deleted clock must NOT resurrect after a later rollback"
    );
    // Retired clock must stay completed with cadence_hours=None and auto_reset=false
    let retired = engine
        .db()
        .get_clock("retired-quest")
        .unwrap()
        .expect("retired clock must still exist");
    assert_eq!(retired.status, "completed");
    assert_eq!(retired.cadence_hours, None);
    assert!(!retired.auto_reset);

    // Advancing time by 5 days must not auto-tick either clock
    let adv = execute_tool(
        &engine,
        "advance_time",
        json!({ "minutes": 5 * 24 * 60, "reason": "5 days pass" }),
    )
    .unwrap();
    assert!(
        !adv.to_string().contains("zombie-rent") && !adv.to_string().contains("retired-quest"),
        "deleted/retired clocks must never auto-tick after rollback: {adv}"
    );
}

fn open_test_engine() -> (TempDir, CampaignEngine) {
    let tmp = TempDir::new().unwrap();
    let mut engine = CampaignEngine::open(tmp.path()).unwrap();
    engine.set_auto_compile(false);
    engine
        .init_campaign("Audit Batch Test", "batch 1+2 regression", "dnd5e", None)
        .unwrap();
    (tmp, engine)
}

#[test]
fn test_b1_dead_npc_mobility_cascade_uses_canonical_stationary_mode() {
    let (_tmp, engine) = open_test_engine();
    execute_tool(
        &engine,
        "create_place",
        json!({ "id": "market", "name": "Market", "place_type": "district", "region": "Capital" }),
    )
    .unwrap();
    execute_tool(
        &engine,
        "create_character",
        json!({
            "id": "envoy-lin",
            "name": "Envoy Lin",
            "kind": "npc",
            "initial_location": "market"
        }),
    )
    .unwrap();
    execute_tool(
        &engine,
        "simulate_autonomy",
        json!({
            "mode": "configure_mobility",
            "character_id": "envoy-lin",
            "mobility_mode": "business_circuit",
            "prominent": true
        }),
    )
    .unwrap();

    // Mark dead -> cascade must write canonical "stationary" (never "static")
    let res = execute_tool(
        &engine,
        "character",
        json!({
            "op": "status",
            "character_id": "envoy-lin",
            "alive_status": "dead",
            "reason": "Slain in ambush"
        }),
    )
    .unwrap();
    let prof = engine.get_character_profile("envoy-lin").unwrap();
    assert_eq!(
        prof.mobility.mobility_mode,
        chronicle::autonomy::MOBILITY_MODE_STATIONARY
    );
    assert!(
        chronicle::autonomy::VALID_MOBILITY_MODES.contains(&prof.mobility.mobility_mode.as_str()),
        "cascade produced invalid mobility_mode: {}",
        prof.mobility.mobility_mode
    );
    assert!(
        res["_cascades"].to_string().contains("Halted NPC mobility"),
        "expected mobility halt cascade on death: {res}"
    );

    // Repeating dead status must NOT re-fire the mobility halt cascade
    let res2 = execute_tool(
        &engine,
        "character",
        json!({
            "op": "status",
            "character_id": "envoy-lin",
            "alive_status": "dead",
            "reason": "Body confirmed"
        }),
    )
    .unwrap();
    assert!(
        !res2["_cascades"]
            .to_string()
            .contains("Halted NPC mobility"),
        "already-stationary dead NPC should not re-trigger mobility halt: {res2}"
    );
}

#[test]
fn test_b3_strict_rules_validation_and_seed_checks() {
    let (_tmp, engine) = open_test_engine();

    // 1. upsert_ruleset_profile with preset + malformed skill_table & dc_rubric must fail atomically
    let err = execute_tool(
        &engine,
        "upsert_ruleset_profile",
        json!({
            "id": "bad-profile",
            "preset": "dnd5e",
            "skill_table": "not-an-object",
            "dc_rubric": { "easy": "not-an-integer" }
        }),
    )
    .unwrap_err()
    .to_string();
    assert!(
        err.contains("skill_table"),
        "missing skill_table error: {err}"
    );
    assert!(err.contains("dc_rubric"), "missing dc_rubric error: {err}");
    assert!(
        engine
            .db()
            .get_ruleset_profile("bad-profile")
            .unwrap()
            .is_none(),
        "rejected ruleset profile must not be partially committed"
    );

    // 2. resolve_contest with malformed participants must error (not silently drop to [])
    let err_contest = execute_tool(
        &engine,
        "resolve_contest",
        json!({
            "action": "Arm wrestle",
            "participants": "invalid-not-array"
        }),
    )
    .unwrap_err()
    .to_string();
    assert!(
        err_contest.contains("participants"),
        "expected participants parse error: {err_contest}"
    );

    // 3. draw_random_table with malformed context must error (not silently default)
    execute_tool(
        &engine,
        "upsert_random_table",
        json!({
            "id": "loot-t",
            "name": "Loot",
            "category": "loot",
            "entries": [{ "weight": 10, "result": "1 copper" }]
        }),
    )
    .unwrap();
    let err_draw = execute_tool(
        &engine,
        "draw_random_table",
        json!({
            "table_id": "loot-t",
            "context": "not-an-object"
        }),
    )
    .unwrap_err()
    .to_string();
    assert!(
        err_draw.contains("context"),
        "expected context parse error: {err_draw}"
    );

    // 4. manage_encounter act with malformed resource_deltas & add_conditions must error
    execute_tool(
        &engine,
        "create_character",
        json!({ "id": "fighter", "name": "Fighter", "kind": "pc" }),
    )
    .unwrap();
    execute_tool(
        &engine,
        "manage_encounter",
        json!({
            "action": "start",
            "encounter_id": "enc-1",
            "title": "Skirmish",
            "participants": [{ "entity_id": "fighter", "name": "Fighter", "side": "pc", "initiative": 12 }]
        }),
    )
    .unwrap();
    let err_act = execute_tool(
        &engine,
        "manage_encounter",
        json!({
            "action": "act",
            "encounter_id": "enc-1",
            "actor_id": "fighter",
            "description": "Strikes",
            "resource_deltas": [{ "character_id": "fighter", "resource": "HP", "delta": "five" }],
            "add_conditions": [{ "character_id": "fighter", "condition": 42 }]
        }),
    )
    .unwrap_err()
    .to_string();
    assert!(
        err_act.contains("resource_deltas[0]"),
        "missing resource_deltas error: {err_act}"
    );
    assert!(
        err_act.contains("add_conditions[0]"),
        "missing add_conditions error: {err_act}"
    );

    // 5. Negative or float seed must error (never silently become random)
    assert!(
        execute_tool(
            &engine,
            "roll_dice",
            json!({ "expression": "1d20", "seed": -5, "log_to_ledger": false })
        )
        .is_err(),
        "negative seed must be rejected"
    );
    assert!(
        execute_tool(
            &engine,
            "roll_dice",
            json!({ "expression": "1d20", "seed": 0.5, "log_to_ledger": false })
        )
        .is_err(),
        "float seed must be rejected"
    );
}

#[test]
fn test_b5_events_fts_seals_gm_secret_with_gm_fallback() {
    let (_tmp, engine) = open_test_engine();

    const SECRET_ONLY: &str = "CANARY_B5_SECRET_EVENT_ONLY_991";
    const SHARED_TERM: &str = "SHARED_TOKEN_B5_CONVERGENCE";

    let sec_ev = execute_tool(
        &engine,
        "log_event",
        json!({
            "title": "Secret Cabal Plot",
            "details": format!("{SECRET_ONLY} involves {SHARED_TERM}"),
            "visibility": "gm_secret"
        }),
    )
    .unwrap();
    let sec_seq = sec_ev["event_seq"].as_i64().unwrap();

    execute_tool(
        &engine,
        "log_event",
        json!({
            "title": "Public Festival Notice",
            "details": format!("Lanterns lit during {SHARED_TERM}"),
            "visibility": "public"
        }),
    )
    .unwrap();

    // Direct FTS query must NEVER return the gm_secret event
    let direct_fts_secret = engine.db().search_events_fts(SECRET_ONLY, 20).unwrap();
    assert!(
        direct_fts_secret.is_empty(),
        "direct events_fts query must not return gm_secret event: {:?}",
        direct_fts_secret
    );
    let direct_fts_shared = engine.db().search_events_fts(SHARED_TERM, 20).unwrap();
    assert!(
        direct_fts_shared.iter().all(|e| e.seq != sec_seq),
        "direct events_fts shared query must exclude gm_secret seq {sec_seq}"
    );

    // Player-scope search_history must NEVER see the secret event
    let player_secret = execute_tool(
        &engine,
        "search_history",
        json!({ "query": SECRET_ONLY, "include_gm_secrets": false }),
    )
    .unwrap();
    assert_eq!(player_secret["count"].as_u64().unwrap(), 0);
    let player_shared = execute_tool(
        &engine,
        "search_history",
        json!({ "query": SHARED_TERM, "include_gm_secrets": false }),
    )
    .unwrap();
    assert_eq!(player_shared["count"].as_u64().unwrap(), 1);
    assert!(!player_shared.to_string().contains(SECRET_ONLY));

    // GM-scope search_history MUST find BOTH secret-only AND mixed shared-term secret events!
    let gm_secret = execute_tool(
        &engine,
        "search_history",
        json!({ "query": SECRET_ONLY, "include_gm_secrets": true }),
    )
    .unwrap();
    assert_eq!(
        gm_secret["count"].as_u64().unwrap(),
        1,
        "GM fallback must find secret-only event: {gm_secret}"
    );
    let gm_shared = execute_tool(
        &engine,
        "search_history",
        json!({ "query": SHARED_TERM, "include_gm_secrets": true }),
    )
    .unwrap();
    assert_eq!(
        gm_shared["count"].as_u64().unwrap(),
        2,
        "GM fallback must merge secret event alongside public FTS match: {gm_shared}"
    );
}

#[test]
fn test_b6_rollback_backup_is_valid_vacuum_snapshot() {
    let (_tmp, engine) = open_test_engine();

    let e1 = execute_tool(
        &engine,
        "log_event",
        json!({ "title": "Turn 1", "details": "Checkpoint" }),
    )
    .unwrap();
    let seq1 = e1["event_seq"].as_i64().unwrap();
    execute_tool(
        &engine,
        "log_event",
        json!({ "title": "Turn 2", "details": "Rolled back" }),
    )
    .unwrap();

    let (backup_path, _restored) = engine.rollback_to_seq(seq1).unwrap();
    assert!(backup_path.exists(), "rollback backup file must exist");

    // Verify backup is an intact SQLite database containing Turn 2 and a valid hash chain
    let bak_db = chronicle::db::CampaignDb::open(&backup_path).unwrap();
    let report = bak_db.verify_event_chain_detailed().unwrap();
    assert!(
        report.valid,
        "VACUUM INTO rollback backup must have a valid hash chain"
    );
    assert!(
        report.total_events > seq1 as usize,
        "backup must preserve the pre-rollback events"
    );
}

#[test]
fn test_b8_routine_validation_no_db_mutation_and_shortfall_signal() {
    let (_tmp, engine) = open_test_engine();

    execute_tool(
        &engine,
        "create_character",
        json!({ "id": "merchant", "name": "Merchant", "kind": "pc" }),
    )
    .unwrap();
    // Default RulesetProfile ships with silver_taels = 1000 copper_cash
    // Give Merchant exactly 1 silver_tael (1000 copper worth), 0 copper_cash
    execute_tool(
        &engine,
        "manage_economy",
        json!({
            "action": "set_balance",
            "owner_id": "merchant",
            "currency": "silver_taels",
            "amount": 1,
            "reason": "Starting coin"
        }),
    )
    .unwrap();

    // Create a routine requiring BOTH -1 silver_taels AND -500 copper_cash (1500 copper total -> unaffordable)
    execute_tool(
        &engine,
        "manage_routines",
        json!({
            "action": "upsert",
            "routine": {
                "id": "unaffordable-upkeep",
                "character_id": "merchant",
                "name": "Expensive Upkeep",
                "cadence_hours": 24,
                "currency_deltas": { "copper_cash": -500, "silver_taels": -1 }
            }
        }),
    )
    .unwrap();

    execute_tool(
        &engine,
        "advance_time",
        json!({ "minutes": 24 * 60, "reason": "1 day passes" }),
    )
    .unwrap();

    // Validation MUST fail without shattering the 1 silver_tael into copper_cash!
    let silver = engine
        .db()
        .get_currency_balance("merchant", "silver_taels")
        .unwrap();
    let copper = engine
        .db()
        .get_currency_balance("merchant", "copper_cash")
        .unwrap();
    assert_eq!(
        silver, 1,
        "validation failure must NOT mutate silver_taels balance"
    );
    assert_eq!(
        copper, 0,
        "validation failure must NOT shatter silver into copper_cash"
    );

    // Disable first routine; test partial affordability shortfall signal (200 copper vs 5x 100 copper)
    execute_tool(
        &engine,
        "manage_routines",
        json!({ "action": "delete", "id": "unaffordable-upkeep" }),
    )
    .unwrap();
    execute_tool(
        &engine,
        "manage_economy",
        json!({
            "action": "set_balance",
            "owner_id": "merchant",
            "currency": "silver_taels",
            "amount": 0,
            "reason": "Clear silver"
        }),
    )
    .unwrap();
    execute_tool(
        &engine,
        "manage_economy",
        json!({
            "action": "set_balance",
            "owner_id": "merchant",
            "currency": "copper_cash",
            "amount": 200,
            "reason": "Two days of rent"
        }),
    )
    .unwrap();
    execute_tool(
        &engine,
        "manage_routines",
        json!({
            "action": "upsert",
            "routine": {
                "id": "daily-room",
                "character_id": "merchant",
                "name": "Daily Room",
                "cadence_hours": 24,
                "currency_deltas": { "copper_cash": -100 }
            }
        }),
    )
    .unwrap();

    // Advance 5 days: only 2 of 5 cycles affordable -> pays 200, emits ROUTINE_SHORTFALL
    execute_tool(
        &engine,
        "advance_time",
        json!({ "minutes": 5 * 24 * 60, "reason": "5 days pass" }),
    )
    .unwrap();
    assert_eq!(
        engine
            .db()
            .get_currency_balance("merchant", "copper_cash")
            .unwrap(),
        0
    );
    let signals = engine
        .list_active_signals(Some("gm"), None, &["merchant".to_string()], true)
        .unwrap();
    assert!(
        signals.iter().any(|s| s.code == "ROUTINE_SHORTFALL"),
        "expected ROUTINE_SHORTFALL signal on partial-cycle affordability: {:?}",
        signals
    );
}

#[test]
fn test_c2_default_actor_id_attribution_and_chain_integrity() {
    let (_tmp, engine) = open_test_engine();
    engine
        .db()
        .set_default_actor_id(Some("director".to_string()));

    let res = execute_tool(
        &engine,
        "log_event",
        json!({ "title": "Director Hygiene Pass", "details": "Reconciled clocks" }),
    )
    .unwrap();
    let seq = res["event_seq"].as_i64().unwrap();
    let ev = engine
        .db()
        .get_event(seq)
        .unwrap()
        .expect("event must exist");
    assert_eq!(ev.actor_id.as_deref(), Some("director"));
    // Chain verification must remain green with default_actor_id hashed into v2 hash
    let rep = engine.db().verify_event_chain_detailed().unwrap();
    assert!(
        rep.valid,
        "hash chain must verify with default_actor_id: {:?}",
        rep
    );
}

#[test]
fn test_c3_diegetic_refusal_voice_for_world_blocks_only() {
    let (_tmp, engine) = open_test_engine();
    execute_tool(
        &engine,
        "create_character",
        json!({ "id": "wei-chen", "name": "Wei Chen", "kind": "npc" }),
    )
    .unwrap();
    execute_tool(
        &engine,
        "create_character",
        json!({ "id": "lin-mei", "name": "Lin Mei", "kind": "npc" }),
    )
    .unwrap();
    execute_tool(
        &engine,
        "record_knowledge",
        json!({
            "claim_id": "secret-vault",
            "subject": "vault",
            "claim": "The vault opens at midnight",
            "known_by": []
        }),
    )
    .unwrap();

    // 1. Epistemic refusal uses [The World refuses]
    let epi_err = execute_tool(
        &engine,
        "propagate_knowledge",
        json!({
            "claim_id": "secret-vault",
            "from_actor_id": "wei-chen",
            "to_actor_ids": ["lin-mei"]
        }),
    )
    .unwrap_err()
    .to_string();
    assert!(
        epi_err.starts_with(chronicle::diegetic::WORLD_REFUSAL_PREFIX),
        "epistemic refusal should use diegetic prefix, got: {epi_err}"
    );

    // 2. Scarcity refusal (currency transfer) uses [The World refuses]
    let fund_err = execute_tool(
        &engine,
        "manage_economy",
        json!({
            "action": "transfer_currency",
            "from_id": "wei-chen",
            "to_id": "lin-mei",
            "amount": 500,
            "currency": "copper_cash"
        }),
    )
    .unwrap_err()
    .to_string();
    assert!(
        fund_err.starts_with(chronicle::diegetic::WORLD_REFUSAL_PREFIX),
        "funds refusal should use diegetic prefix, got: {fund_err}"
    );

    // 3. Inventory ownership refusal uses [The World refuses]
    let inv_err = execute_tool(
        &engine,
        "transfer_item",
        json!({
            "from_character_id": "wei-chen",
            "to_character_id": "lin-mei",
            "item_name": "Jade Seal",
            "quantity": 1
        }),
    )
    .unwrap_err()
    .to_string();
    assert!(
        inv_err.starts_with(chronicle::diegetic::WORLD_REFUSAL_PREFIX),
        "inventory refusal should use diegetic prefix, got: {inv_err}"
    );

    // 4. Schema/parameter errors MUST remain structured (NOT wrapped in [The World refuses])
    let schema_err = execute_tool(
        &engine,
        "create_character",
        json!({ "id": "bad", "name": "Bad", "nonexistent_bogus_key": 123 }),
    )
    .unwrap_err()
    .to_string();
    assert!(
        !schema_err.starts_with(chronicle::diegetic::WORLD_REFUSAL_PREFIX),
        "schema errors must stay structured, got: {schema_err}"
    );
    assert!(schema_err.contains("Accepted parameters"));
}

#[test]
fn test_e3_typed_condition_modifiers_and_technique_cost_cooldown_enforcement() {
    let (_tmp, engine) = open_test_engine();
    execute_tool(
        &engine,
        "create_character",
        json!({
            "id": "yan",
            "name": "Yan",
            "kind": "pc",
            "initial_stats": { "Dexterity": 10 },
            "initial_resources": { "Qi": { "current": 20, "max": 20, "unit": "Qi" } }
        }),
    )
    .unwrap();

    // 1. Typed condition with structured modifier & modifier_scopes applies ONLY to matching scope
    execute_tool(
        &engine,
        "character",
        json!({
            "op": "condition",
            "sub_action": "add",
            "character_id": "yan",
            "name": "Twisted Ankle",
            "kind": "debuff",
            "severity": "moderate",
            "modifier": -3,
            "modifier_scopes": ["stealth", "sprint"],
            "notes": "Sprained right ankle."
        }),
    )
    .unwrap();

    // Condition with prose number word and NO structured modifier must emit a drift warning
    execute_tool(
        &engine,
        "character",
        json!({
            "op": "condition",
            "sub_action": "add",
            "character_id": "yan",
            "name": "Foggy Mind",
            "kind": "condition",
            "notes": "Focus weakened by two until morning"
        }),
    )
    .unwrap();

    let stealth_chk = execute_tool(
        &engine,
        "resolve_check",
        json!({
            "actor_id": "yan",
            "action": "Sneak past sentry",
            "skill": "Stealth",
            "difficulty": 12,
            "seed": 42,
            "dry_run": true
        }),
    )
    .unwrap();
    let stealth_mods = stealth_chk["modifiers"].as_array().unwrap();
    assert!(
        stealth_mods
            .iter()
            .any(|m| m["source"] == "condition:Twisted Ankle" && m["value"] == -3),
        "structured modifier -3 should apply to Stealth check: {stealth_chk}"
    );
    assert!(
        stealth_chk["warnings"].to_string().contains("Foggy Mind"),
        "expected prose-drift warning for Foggy Mind: {stealth_chk}"
    );

    let pers_chk = execute_tool(
        &engine,
        "resolve_check",
        json!({
            "actor_id": "yan",
            "action": "Negotiate timber price",
            "skill": "Persuasion",
            "difficulty": 12,
            "seed": 42,
            "dry_run": true
        }),
    )
    .unwrap();
    let pers_mods = pers_chk["modifiers"].as_array().unwrap();
    assert!(
        !pers_mods
            .iter()
            .any(|m| m["source"] == "condition:Twisted Ankle"),
        "Stealth/Sprint-scoped condition must NOT apply to Persuasion: {pers_chk}"
    );

    // 2. Technique cost & cooldown enforcement (Qi debit + hour cooldown + refusal on insufficient Qi)
    execute_tool(
        &engine,
        "character",
        json!({
            "op": "technique",
            "character_id": "yan",
            "name": "Azure Palm",
            "tier": "Tier I",
            "cost": "15 Qi",
            "cooldown": "6 hours",
            "cost_resource": "Qi",
            "cost_amount": 15,
            "cooldown_hours": 6,
            "effect": "+2 to palm strikes"
        }),
    )
    .unwrap();

    // Dry-run must NOT debit Qi or trigger cooldown
    let dry = execute_tool(
        &engine,
        "resolve_check",
        json!({
            "actor_id": "yan",
            "action": "Strike with Azure Palm",
            "technique": "Azure Palm",
            "difficulty": 12,
            "seed": 7,
            "dry_run": true
        }),
    )
    .unwrap();
    assert!(dry.get("technique_cost_paid").is_none());
    let yan_before = engine.get_character("yan", None).unwrap();
    assert_eq!(yan_before.current.resources["Qi"].current, 20);

    // Live check spends 15 Qi (20 -> 5) and starts 6h cooldown
    let live = execute_tool(
        &engine,
        "resolve_check",
        json!({
            "actor_id": "yan",
            "action": "Strike with Azure Palm",
            "technique": "Azure Palm",
            "difficulty": 12,
            "seed": 7
        }),
    )
    .unwrap();
    assert!(
        live["technique_cost_paid"]
            .as_str()
            .unwrap_or("")
            .contains("Spent 15 Qi"),
        "expected Qi spend report: {live}"
    );
    let yan_after = engine.get_character("yan", None).unwrap();
    assert_eq!(yan_after.current.resources["Qi"].current, 5);

    // Immediate second invocation must be refused by cooldown ([The World refuses])
    let cd_err = execute_tool(
        &engine,
        "resolve_check",
        json!({
            "actor_id": "yan",
            "action": "Second Azure Palm",
            "technique": "Azure Palm",
            "difficulty": 12,
            "seed": 8
        }),
    )
    .unwrap_err()
    .to_string();
    assert!(
        cd_err.starts_with(chronicle::diegetic::WORLD_REFUSAL_PREFIX)
            && cd_err.contains("still recovering"),
        "expected diegetic cooldown refusal, got: {cd_err}"
    );

    // Advance 6 hours -> cooldown expires, but Yan only has 5 Qi (< 15) -> refused by insufficient resource!
    execute_tool(
        &engine,
        "advance_time",
        json!({ "minutes": 6 * 60, "reason": "Cooldown elapses" }),
    )
    .unwrap();
    let res_err = execute_tool(
        &engine,
        "resolve_check",
        json!({
            "actor_id": "yan",
            "action": "Third Azure Palm",
            "technique": "Azure Palm",
            "difficulty": 12,
            "seed": 9
        }),
    )
    .unwrap_err()
    .to_string();
    assert!(
        res_err.starts_with(chronicle::diegetic::WORLD_REFUSAL_PREFIX)
            && res_err.contains("lacks the Qi"),
        "expected diegetic insufficient-Qi refusal, got: {res_err}"
    );
}
