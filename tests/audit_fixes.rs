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
