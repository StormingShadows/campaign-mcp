//! Unified tool dispatcher: profile enforcement, schema validation and the
//! per-tool SQLite transaction wrapper, plus the one-line-per-tool router.
use super::*;

pub fn execute_tool(engine: &CampaignEngine, name: &str, args: Value) -> Result<Value> {
    execute_tool_dispatch(engine, name, args, true)
}

const TX_EXEMPT_TOOLS: &[&str] = &["backup_campaign", "restore_backup", "rollback_to_event"];

fn is_tx_exempt_tool(name: &str, args: &Value) -> bool {
    if TX_EXEMPT_TOOLS.contains(&name) {
        return true;
    }
    if name == "admin" {
        let op = extract_op(args, "diagnose");
        return matches!(
            op.as_str(),
            "backup"
                | "backup_campaign"
                | "restore"
                | "restore_backup"
                | "rollback"
                | "rollback_to_event"
        );
    }
    false
}

/// Unified tool dispatcher with explicit HTTP security policy (`allow_local_file_import`).
/// Enforces the active tool profile, strict unknown-key rejection, self-correcting schema
/// errors, structured-field lints, and per-tool SQLite transaction atomicity: a tool that
/// fails midway rolls back every event and projection write it already performed instead
/// of leaving a partial commit behind.
pub fn execute_tool_with_policy(
    engine: &CampaignEngine,
    name: &str,
    args: Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    // Profile enforcement: a sanitized profile (Play / CompactFull) only accepts the tools
    // it actually advertises. `commit_turn`, `search` and `fetch` are always available.
    // Set CHRONICLE_ALLOW_ALL_TOOLS=1 to bypass (power users / debugging).
    let profile = active_tool_profile();
    if profile != ToolProfile::Legacy
        && !matches!(
            name,
            "commit_turn" | "gm_start_session" | "search" | "fetch"
        )
        && std::env::var_os("CHRONICLE_ALLOW_ALL_TOOLS").is_none()
        && !profile_advertises_tool(profile, name)
    {
        return Err(anyhow!(
            "Tool '{name}' is not part of the '{profile}' tool profile. Call the unified domain \
             facades instead, or start with --tool-profile legacy (or CHRONICLE_TOOL_PROFILE=legacy) \
             for the full catalog, or set CHRONICLE_ALLOW_ALL_TOOLS=1 to bypass."
        ));
    }
    execute_tool_dispatch(engine, name, args, allow_local_file_import)
}

fn cached_profile_tool_names(profile: ToolProfile) -> &'static std::collections::HashSet<String> {
    static PLAY_TOOLS: std::sync::OnceLock<std::collections::HashSet<String>> =
        std::sync::OnceLock::new();
    static COMPACT_FULL_TOOLS: std::sync::OnceLock<std::collections::HashSet<String>> =
        std::sync::OnceLock::new();
    static LEGACY_TOOLS: std::sync::OnceLock<std::collections::HashSet<String>> =
        std::sync::OnceLock::new();

    let slot = match profile {
        ToolProfile::Play => &PLAY_TOOLS,
        ToolProfile::CompactFull => &COMPACT_FULL_TOOLS,
        ToolProfile::Legacy => &LEGACY_TOOLS,
    };
    slot.get_or_init(|| {
        let mut names = std::collections::HashSet::new();
        if let Value::Array(defs) = tool_definitions_for_profile(profile) {
            for d in defs {
                if let Some(n) = d.get("name").and_then(|v| v.as_str()) {
                    names.insert(n.to_string());
                }
            }
        }
        names
    })
}

fn profile_advertises_tool(profile: ToolProfile, name: &str) -> bool {
    cached_profile_tool_names(profile).contains(name)
}

pub(crate) fn execute_tool_dispatch(
    engine: &CampaignEngine,
    name: &str,
    args: Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    crate::mcp_schema::validate_tool_args(name, &args)?;
    let lint_warnings = crate::mcp_schema::detect_unstructured_in_structured(name, &args);
    // H2: every tool runs inside one BEGIN IMMEDIATE transaction (nested calls stack
    // savepoints), so a mid-tool failure can never leave half-written events/tables.
    // Panic containment ensures an unexpected panic returns an RPC error rather than
    // terminating the stdio/HTTP server process.
    let run_inner = || {
        if is_tx_exempt_tool(name, &args) {
            execute_tool_with_policy_inner(engine, name, args, allow_local_file_import)
        } else {
            engine
                .db()
                .transaction(|| {
                    execute_tool_with_policy_inner(engine, name, args, allow_local_file_import)
                })
                .map_err(|e| crate::mcp_schema::enrich_tool_error(name, e))
        }
    };
    let result = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(run_inner)) {
        Ok(res) => res,
        Err(payload) => {
            let msg = if let Some(s) = payload.downcast_ref::<&str>() {
                (*s).to_string()
            } else if let Some(s) = payload.downcast_ref::<String>() {
                s.clone()
            } else {
                "unknown panic payload".to_string()
            };
            Err(anyhow!(
                "Internal engine error (panic caught in tool '{name}'): {msg}"
            ))
        }
    };
    match result {
        Ok(mut val) => {
            if !lint_warnings.is_empty() {
                if let Some(obj) = val.as_object_mut() {
                    obj.insert("_schema_warnings".to_string(), json!(lint_warnings));
                }
            }
            Ok(val)
        }
        Err(err) => Err(crate::mcp_schema::enrich_tool_error(name, err)),
    }
}

pub(crate) fn execute_tool_with_policy_inner(
    engine: &CampaignEngine,
    name: &str,
    args: Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    // One line per tool; the bodies live in the `dispatch_*` domain modules.
    match name {
        "campaign_status" => {
            dispatch_status::tool_campaign_status(engine, name, &args, allow_local_file_import)
        }
        "get_scene_context" => {
            dispatch_status::tool_get_scene_context(engine, name, &args, allow_local_file_import)
        }
        "advance_time" => {
            dispatch_time::tool_advance_time(engine, name, &args, allow_local_file_import)
        }
        "start_new_session" => {
            dispatch_time::tool_start_new_session(engine, name, &args, allow_local_file_import)
        }
        "create_character" => {
            dispatch_characters::tool_create_character(engine, name, &args, allow_local_file_import)
        }
        "get_character" => {
            dispatch_characters::tool_get_character(engine, name, &args, allow_local_file_import)
        }
        "move_character" => {
            dispatch_characters::tool_move_character(engine, name, &args, allow_local_file_import)
        }
        "modify_character_resource" => dispatch_characters::tool_modify_character_resource(
            engine,
            name,
            &args,
            allow_local_file_import,
        ),
        "modify_character_stat" => dispatch_characters::tool_modify_character_stat(
            engine,
            name,
            &args,
            allow_local_file_import,
        ),
        "set_character_status" => dispatch_characters::tool_set_character_status(
            engine,
            name,
            &args,
            allow_local_file_import,
        ),
        "update_character_condition" => dispatch_characters::tool_update_character_condition(
            engine,
            name,
            &args,
            allow_local_file_import,
        ),
        "update_character_equipment" => dispatch_characters::tool_update_character_equipment(
            engine,
            name,
            &args,
            allow_local_file_import,
        ),
        "upsert_character_skill" => dispatch_characters::tool_upsert_character_skill(
            engine,
            name,
            &args,
            allow_local_file_import,
        ),
        "upsert_character_technique" => dispatch_characters::tool_upsert_character_technique(
            engine,
            name,
            &args,
            allow_local_file_import,
        ),
        "update_character_goal" => dispatch_characters::tool_update_character_goal(
            engine,
            name,
            &args,
            allow_local_file_import,
        ),
        "create_place" => {
            dispatch_places::tool_create_place(engine, name, &args, allow_local_file_import)
        }
        "get_place" => {
            dispatch_places::tool_get_place(engine, name, &args, allow_local_file_import)
        }
        "update_place" => {
            dispatch_places::tool_update_place(engine, name, &args, allow_local_file_import)
        }
        "upsert_lore" => {
            dispatch_codex::tool_upsert_lore(engine, name, &args, allow_local_file_import)
        }
        "search_lore" => {
            dispatch_codex::tool_search_lore(engine, name, &args, allow_local_file_import)
        }
        "upsert_text" => {
            dispatch_codex::tool_upsert_text(engine, name, &args, allow_local_file_import)
        }
        "get_text" => dispatch_codex::tool_get_text(engine, name, &args, allow_local_file_import),
        "record_text_reading" => {
            dispatch_codex::tool_record_text_reading(engine, name, &args, allow_local_file_import)
        }
        "search_texts" => {
            dispatch_codex::tool_search_texts(engine, name, &args, allow_local_file_import)
        }
        "import_attachment" => {
            dispatch_codex::tool_import_attachment(engine, name, &args, allow_local_file_import)
        }
        "get_attachment" => {
            dispatch_codex::tool_get_attachment(engine, name, &args, allow_local_file_import)
        }
        "read_campaign_file" => {
            dispatch_codex::tool_read_campaign_file(engine, name, &args, allow_local_file_import)
        }
        "search_attachments" => {
            dispatch_codex::tool_search_attachments(engine, name, &args, allow_local_file_import)
        }
        "create_reference_doc" => {
            dispatch_codex::tool_create_reference_doc(engine, name, &args, allow_local_file_import)
        }
        "upsert_item" => {
            dispatch_codex::tool_upsert_item(engine, name, &args, allow_local_file_import)
        }
        "get_item" => dispatch_codex::tool_get_item(engine, name, &args, allow_local_file_import),
        "transfer_catalog_item" => {
            dispatch_codex::tool_transfer_catalog_item(engine, name, &args, allow_local_file_import)
        }
        "search_items" => {
            dispatch_codex::tool_search_items(engine, name, &args, allow_local_file_import)
        }
        "search_inventory" => {
            dispatch_codex::tool_search_inventory(engine, name, &args, allow_local_file_import)
        }
        "tag_catalog_item" => {
            dispatch_codex::tool_tag_catalog_item(engine, name, &args, allow_local_file_import)
        }
        "add_entity_history" => {
            dispatch_codex::tool_add_entity_history(engine, name, &args, allow_local_file_import)
        }
        "search_histories" => {
            dispatch_codex::tool_search_histories(engine, name, &args, allow_local_file_import)
        }
        "diagnose_campaign" => {
            dispatch_status::tool_diagnose_campaign(engine, name, &args, allow_local_file_import)
        }
        "update_character_baseline" => dispatch_characters::tool_update_character_baseline(
            engine,
            name,
            &args,
            allow_local_file_import,
        ),
        "update_place_baseline" => dispatch_places::tool_update_place_baseline(
            engine,
            name,
            &args,
            allow_local_file_import,
        ),
        "update_entity_history" => dispatch_ledger::tool_update_entity_history(
            engine,
            name,
            &args,
            allow_local_file_import,
        ),
        "reclassify_entity" => {
            dispatch_ledger::tool_reclassify_entity(engine, name, &args, allow_local_file_import)
        }
        "rename_or_merge_entity" => dispatch_ledger::tool_rename_or_merge_entity(
            engine,
            name,
            &args,
            allow_local_file_import,
        ),
        "delete_entity" => {
            dispatch_ledger::tool_delete_entity(engine, name, &args, allow_local_file_import)
        }
        "cleanup_campaign" => {
            dispatch_ledger::tool_cleanup_campaign(engine, name, &args, allow_local_file_import)
        }
        "update_campaign_meta" => {
            dispatch_ledger::tool_update_campaign_meta(engine, name, &args, allow_local_file_import)
        }
        "get_lore" => dispatch_codex::tool_get_lore(engine, name, &args, allow_local_file_import),
        "update_attachment" => {
            dispatch_codex::tool_update_attachment(engine, name, &args, allow_local_file_import)
        }
        "backup_campaign" => {
            dispatch_ledger::tool_backup_campaign(engine, name, &args, allow_local_file_import)
        }
        "restore_backup" => {
            dispatch_ledger::tool_restore_backup(engine, name, &args, allow_local_file_import)
        }
        "search_characters" => dispatch_characters::tool_search_characters(
            engine,
            name,
            &args,
            allow_local_file_import,
        ),
        "search_places" => {
            dispatch_places::tool_search_places(engine, name, &args, allow_local_file_import)
        }
        "search_relations" => {
            dispatch_ledger::tool_search_relations(engine, name, &args, allow_local_file_import)
        }
        "search_all" => {
            dispatch_ledger::tool_search_all(engine, name, &args, allow_local_file_import)
        }
        "search" => dispatch_ledger::tool_search(engine, name, &args, allow_local_file_import),
        "fetch" => dispatch_ledger::tool_fetch(engine, name, &args, allow_local_file_import),
        "transfer_item" => {
            dispatch_characters::tool_transfer_item(engine, name, &args, allow_local_file_import)
        }
        "rest_characters" => {
            dispatch_characters::tool_rest_characters(engine, name, &args, allow_local_file_import)
        }
        "commit_turn" => {
            dispatch_ledger::tool_commit_turn(engine, name, &args, allow_local_file_import)
        }
        "gm_start_session" => {
            dispatch_ledger::tool_gm_start_session(engine, name, &args, allow_local_file_import)
        }
        "upsert_relation" => {
            dispatch_ledger::tool_upsert_relation(engine, name, &args, allow_local_file_import)
        }
        "remove_relation" => {
            dispatch_ledger::tool_remove_relation(engine, name, &args, allow_local_file_import)
        }
        "adjust_bond" => {
            dispatch_ledger::tool_adjust_bond(engine, name, &args, allow_local_file_import)
        }
        "adjust_character_emotion" => dispatch_ledger::tool_adjust_character_emotion(
            engine,
            name,
            &args,
            allow_local_file_import,
        ),
        "manage_clock" => {
            dispatch_ledger::tool_manage_clock(engine, name, &args, allow_local_file_import)
        }
        "log_event" => {
            dispatch_ledger::tool_log_event(engine, name, &args, allow_local_file_import)
        }
        "upsert_ruleset_profile" => dispatch_rules::tool_upsert_ruleset_profile(
            engine,
            name,
            &args,
            allow_local_file_import,
        ),
        "resolve_check" => {
            dispatch_rules::tool_resolve_check(engine, name, &args, allow_local_file_import)
        }
        "resolve_contest" => {
            dispatch_rules::tool_resolve_contest(engine, name, &args, allow_local_file_import)
        }
        "upsert_random_table" => {
            dispatch_rules::tool_upsert_random_table(engine, name, &args, allow_local_file_import)
        }
        "draw_random_table" => {
            dispatch_rules::tool_draw_random_table(engine, name, &args, allow_local_file_import)
        }
        "claim_discovery" => {
            dispatch_rules::tool_claim_discovery(engine, name, &args, allow_local_file_import)
        }
        "manage_encounter" => {
            dispatch_rules::tool_manage_encounter(engine, name, &args, allow_local_file_import)
        }
        "update_character_profile" => dispatch_characters::tool_update_character_profile(
            engine,
            name,
            &args,
            allow_local_file_import,
        ),
        "record_knowledge" => {
            dispatch_knowledge::tool_record_knowledge(engine, name, &args, allow_local_file_import)
        }
        "propagate_knowledge" => dispatch_knowledge::tool_propagate_knowledge(
            engine,
            name,
            &args,
            allow_local_file_import,
        ),
        "search_knowledge" => {
            dispatch_knowledge::tool_search_knowledge(engine, name, &args, allow_local_file_import)
        }
        "manage_faction" => {
            dispatch_knowledge::tool_manage_faction(engine, name, &args, allow_local_file_import)
        }
        "simulate_autonomy" => {
            dispatch_world::tool_simulate_autonomy(engine, name, &args, allow_local_file_import)
        }
        "manage_travel_and_exploration" => dispatch_world::tool_manage_travel_and_exploration(
            engine,
            name,
            &args,
            allow_local_file_import,
        ),
        "manage_economy" => {
            dispatch_world::tool_manage_economy(engine, name, &args, allow_local_file_import)
        }
        "manage_law_and_reputation" => dispatch_world::tool_manage_law_and_reputation(
            engine,
            name,
            &args,
            allow_local_file_import,
        ),
        "manage_health_and_downtime" => dispatch_world::tool_manage_health_and_downtime(
            engine,
            name,
            &args,
            allow_local_file_import,
        ),
        "manage_weather" => {
            dispatch_world::tool_manage_weather(engine, name, &args, allow_local_file_import)
        }
        "manage_progression" => {
            dispatch_world::tool_manage_progression(engine, name, &args, allow_local_file_import)
        }
        "manage_player_character" => dispatch_characters::tool_manage_player_character(
            engine,
            name,
            &args,
            allow_local_file_import,
        ),
        "advance_world" => {
            dispatch_world::tool_advance_world(engine, name, &args, allow_local_file_import)
        }
        "roll_dice" => dispatch_world::tool_roll_dice(engine, name, &args, allow_local_file_import),
        "search_history" | "search_events" => {
            dispatch_ledger::tool_search_history(engine, name, &args, allow_local_file_import)
        }
        "rollback_to_event" => {
            dispatch_ledger::tool_rollback_to_event(engine, name, &args, allow_local_file_import)
        }
        "compile_docs" => {
            dispatch_ledger::tool_compile_docs(engine, name, &args, allow_local_file_import)
        }
        "manage_signals" => {
            dispatch_signals::tool_manage_signals(engine, name, &args, allow_local_file_import)
        }
        "manage_routines" => {
            dispatch_signals::tool_manage_routines(engine, name, &args, allow_local_file_import)
        }
        "scene" => dispatch_signals::tool_scene(engine, name, &args, allow_local_file_import),
        "query" => dispatch_signals::tool_query(engine, name, &args, allow_local_file_import),
        "resolve" => dispatch_signals::tool_resolve(engine, name, &args, allow_local_file_import),
        "character" => {
            dispatch_signals::tool_character(engine, name, &args, allow_local_file_import)
        }
        "progression" => {
            dispatch_signals::tool_progression(engine, name, &args, allow_local_file_import)
        }
        "world" => dispatch_signals::tool_world(engine, name, &args, allow_local_file_import),
        "society" => dispatch_signals::tool_society(engine, name, &args, allow_local_file_import),
        "codex" => dispatch_signals::tool_codex(engine, name, &args, allow_local_file_import),
        "economy" => dispatch_signals::tool_economy(engine, name, &args, allow_local_file_import),
        "admin" => dispatch_signals::tool_admin(engine, name, &args, allow_local_file_import),
        _ => Err(anyhow!("Unknown tool: {name}")),
    }
}
