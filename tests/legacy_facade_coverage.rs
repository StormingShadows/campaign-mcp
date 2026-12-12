//! C4: Legacy-to-Facade coverage map guardrail.
//!
//! Before the legacy 99-tool surface is ever retired, this test guarantees that
//! EVERY legacy granular tool in `all_tool_definitions()` has:
//! 1. An explicit entry in `LEGACY_TO_FACADE_MAP` pointing to a facade tool
//!    advertised in `ToolProfile::CompactFull`,
//! 2. Valid `resolve_tool_name_for_help(facade, Some(op))` resolution back to the
//!    underlying legacy tool, AND
//! 3. Live runtime routing through `execute_tool(engine, facade, {"op": op})` that
//!    never fails with `"Unknown <facade> op"` or `"Unknown <facade> action"`.

use chronicle::engine::CampaignEngine;
use chronicle::mcp::{
    all_tool_definitions, execute_tool, tool_definitions_for_profile, ToolProfile,
};
use chronicle::mcp_schema::resolve_tool_name_for_help;
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
use tempfile::TempDir;

/// Exhaustive coverage map: `legacy_tool_name -> (compact_full_facade, facade_op)`.
const LEGACY_TO_FACADE_MAP: &[(&str, (&str, &str))] = &[
    // scene
    ("campaign_status", ("scene", "status")),
    ("get_scene_context", ("scene", "context")),
    ("manage_signals", ("scene", "signals")),
    ("start_new_session", ("scene", "start_session")),
    // query
    ("get_character", ("query", "get_character")),
    ("get_place", ("query", "get_place")),
    ("get_text", ("query", "get_text")),
    ("get_item", ("query", "get_item")),
    ("get_lore", ("query", "get_lore")),
    ("get_attachment", ("query", "get_attachment")),
    ("read_campaign_file", ("query", "read_file")),
    ("search_all", ("query", "search_all")),
    ("search_characters", ("query", "search_characters")),
    ("search_places", ("query", "search_places")),
    ("search_lore", ("query", "search_lore")),
    ("search_texts", ("query", "search_texts")),
    ("search_items", ("query", "search_items")),
    ("search_histories", ("query", "search_histories")),
    ("search_attachments", ("query", "search_attachments")),
    ("search_history", ("query", "search_events")),
    ("search_relations", ("query", "search_relations")),
    ("search_knowledge", ("query", "search_knowledge")),
    // resolve
    ("resolve_check", ("resolve", "check")),
    ("resolve_contest", ("resolve", "contest")),
    ("draw_random_table", ("resolve", "draw_table")),
    ("roll_dice", ("resolve", "roll_dice")),
    ("upsert_ruleset_profile", ("resolve", "ruleset")),
    ("upsert_random_table", ("resolve", "random_table")),
    ("manage_encounter", ("resolve", "encounter")),
    // character
    ("create_character", ("character", "create")),
    ("move_character", ("character", "move")),
    ("modify_character_resource", ("character", "resource")),
    ("modify_character_stat", ("character", "stat")),
    ("set_character_status", ("character", "status")),
    ("update_character_condition", ("character", "condition")),
    ("update_character_equipment", ("character", "equipment")),
    ("transfer_item", ("character", "transfer_item")),
    ("upsert_character_skill", ("character", "skill")),
    ("upsert_character_technique", ("character", "technique")),
    ("update_character_goal", ("character", "goal")),
    ("rest_characters", ("character", "rest")),
    ("update_character_profile", ("character", "profile")),
    ("manage_player_character", ("character", "pc_sheet")),
    ("manage_health_and_downtime", ("character", "health")),
    ("manage_routines", ("character", "routine")),
    // progression
    ("manage_progression", ("progression", "list_ladders")),
    // world
    ("advance_time", ("world", "advance_time")),
    ("advance_world", ("world", "advance_world")),
    ("create_place", ("world", "create_place")),
    ("update_place", ("world", "update_place")),
    ("manage_weather", ("world", "weather")),
    ("manage_clock", ("world", "clock")),
    ("manage_travel_and_exploration", ("world", "travel")),
    // society
    ("upsert_relation", ("society", "relation")),
    ("remove_relation", ("society", "remove_relation")),
    ("record_knowledge", ("society", "record_knowledge")),
    ("propagate_knowledge", ("society", "propagate_knowledge")),
    ("manage_faction", ("society", "faction")),
    ("manage_law_and_reputation", ("society", "law")),
    ("simulate_autonomy", ("society", "autonomy")),
    // codex
    ("upsert_lore", ("codex", "upsert_lore")),
    ("upsert_text", ("codex", "upsert_text")),
    ("record_text_reading", ("codex", "record_text_reading")),
    ("add_entity_history", ("codex", "add_history")),
    ("import_attachment", ("codex", "import_attachment")),
    ("create_reference_doc", ("codex", "create_reference_doc")),
    ("log_event", ("codex", "log_event")),
    // economy
    ("upsert_item", ("economy", "upsert_item")),
    (
        "transfer_catalog_item",
        ("economy", "transfer_catalog_item"),
    ),
    ("claim_discovery", ("economy", "claim_discovery")),
    ("manage_economy", ("economy", "get_balances")),
    // admin
    ("diagnose_campaign", ("admin", "diagnose")),
    ("cleanup_campaign", ("admin", "cleanup")),
    ("backup_campaign", ("admin", "backup")),
    ("restore_backup", ("admin", "restore_backup")),
    ("rollback_to_event", ("admin", "rollback")),
    ("compile_docs", ("admin", "compile_docs")),
    ("update_campaign_meta", ("admin", "update_meta")),
    ("reclassify_entity", ("admin", "reclassify")),
    ("rename_or_merge_entity", ("admin", "rename_or_merge")),
    ("delete_entity", ("admin", "delete_entity")),
    (
        "update_character_baseline",
        ("admin", "update_character_baseline"),
    ),
    ("update_place_baseline", ("admin", "update_place_baseline")),
    ("update_entity_history", ("admin", "update_entity_history")),
    ("update_attachment", ("admin", "update_attachment")),
];

fn tool_names(val: serde_json::Value) -> BTreeSet<String> {
    val.as_array()
        .expect("tool definitions must be a JSON array")
        .iter()
        .filter_map(|v| {
            v.get("name")
                .and_then(|n| n.as_str())
                .map(|s| s.to_string())
        })
        .collect()
}

#[test]
fn every_legacy_tool_is_covered_by_compact_full_facade() {
    let all_tools = tool_names(all_tool_definitions());
    let compact_full = tool_names(tool_definitions_for_profile(ToolProfile::CompactFull));
    let map: BTreeMap<&str, (&str, &str)> = LEGACY_TO_FACADE_MAP.iter().copied().collect();

    assert_eq!(
        map.len(),
        LEGACY_TO_FACADE_MAP.len(),
        "duplicate legacy tool entry in LEGACY_TO_FACADE_MAP"
    );

    // 1. Every tool in Legacy is either directly in CompactFull OR mapped in LEGACY_TO_FACADE_MAP
    let mut unmapped = Vec::new();
    for tool in &all_tools {
        if compact_full.contains(tool) {
            continue;
        }
        if !map.contains_key(tool.as_str()) {
            unmapped.push(tool.clone());
        }
    }
    assert!(
        unmapped.is_empty(),
        "Legacy tools missing from LEGACY_TO_FACADE_MAP (would be lost on legacy removal): {:?}",
        unmapped
    );

    // 2. Every mapped entry points to a real CompactFull facade AND resolves cleanly via help
    for (legacy, (facade, op)) in &map {
        assert!(
            all_tools.contains(*legacy),
            "stale entry in LEGACY_TO_FACADE_MAP: '{legacy}' is no longer in all_tool_definitions()"
        );
        assert!(
            compact_full.contains(*facade),
            "mapped facade '{facade}' for '{legacy}' is not in ToolProfile::CompactFull"
        );
        let resolved = resolve_tool_name_for_help(facade, Some(op));
        assert_eq!(
            resolved.as_deref(),
            Some(*legacy),
            "help resolution mismatch for ({facade}, {op}): expected Some({legacy}), got {resolved:?}"
        );
    }

    // 3. Runtime dispatch check: calling each (facade, op) must NEVER fail with an unknown-op error
    let tmp = TempDir::new().unwrap();
    let mut engine = CampaignEngine::open(tmp.path()).unwrap();
    engine.set_auto_compile(false);
    engine
        .init_campaign(
            "C4 Coverage Test",
            "legacy-to-facade guardrail",
            "dnd5e",
            None,
        )
        .unwrap();

    for (legacy, (facade, op)) in &map {
        if let Err(e) = execute_tool(&engine, facade, json!({ "op": op })) {
            let msg = e.to_string();
            assert!(
                !msg.starts_with(&format!("Unknown {facade} op"))
                    && !msg.starts_with(&format!("Unknown {facade} action")),
                "facade '{facade}' rejected mapped op '{op}' for legacy tool '{legacy}': {msg}"
            );
        }
    }
}
