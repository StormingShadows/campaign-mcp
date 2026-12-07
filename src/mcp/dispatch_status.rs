//! Tool handlers moved verbatim from the former `mcp.rs` monolith.
use super::*;

/// Handler for the `campaign_status` tool (moved verbatim from the former
/// `mcp.rs` monolith dispatcher).
#[allow(unused_variables)]
pub(crate) fn tool_campaign_status(
    engine: &CampaignEngine,
    name: &str,
    args: &Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    {
        let meta = engine.db().get_campaign_meta()?;
        let chars = engine.list_characters()?;
        let places = engine.list_places()?;
        let lore = engine.db().list_lore(None)?;
        let texts = engine.db().list_texts()?;
        let items = engine.db().list_catalog_items()?;
        let histories = engine.db().list_all_histories()?;
        let attachments = engine.db().list_attachments()?;
        let clocks = engine.db().list_clocks()?;
        let profiles = engine.db().list_ruleset_profiles()?;
        let tables = engine.db().list_random_tables()?;
        let active_encounters = engine.db().list_encounters(Some("active"))?;
        let pending_discoveries = engine.db().list_staged_discoveries(Some("pending"))?;
        let factions = engine.db().list_factions()?;
        let claims = engine.db().list_knowledge_claims()?;
        let routines = engine.db().list_routines(None).unwrap_or_default();
        let active_signals = engine
            .list_active_signals(Some("gm"), None, &[], true)
            .unwrap_or_default();
        let chain_report = engine.db().verify_event_chain_detailed_cached()?;
        let db_identity = engine.db().database_identity()?;
        Ok(json!({
            "campaign": meta,
            "database_identity": db_identity,
            "docs_dir": engine.docs_dir().display().to_string(),
            "counts": {
                "characters": chars.len(),
                "places": places.len(),
                "lore_entries": lore.len(),
                "story_texts": texts.len(),
                "catalog_items": items.len(),
                "entity_histories": histories.len(),
                "attachments": attachments.len(),
                "clocks": clocks.len(),
                "ruleset_profiles": profiles.len(),
                "random_tables": tables.len(),
                "active_encounters": active_encounters.len(),
                "pending_discoveries": pending_discoveries.len(),
                "factions": factions.len(),
                "knowledge_claims": claims.len(),
                "routines": routines.len(),
                "active_signals": active_signals.len(),
                "events": chain_report.total_events
            },
            "ledger_hash_chain_valid": chain_report.valid,
            "ledger_chain_report": chain_report,
            "active_signals": active_signals,
            "active_clocks": clocks,
            "active_encounters": active_encounters.iter().map(|e| json!({
                "id": e.id,
                "title": e.title,
                "encounter_type": e.encounter_type,
                "round": e.round,
                "active_actor": e.active_participant().map(|p| p.entity_id.clone())
            })).collect::<Vec<_>>(),
            "characters": chars.iter().map(|c| json!({
                "id": c.baseline.id,
                "name": c.baseline.name,
                "kind": c.baseline.kind,
                "status": c.current.alive_status,
                "location": c.current.current_location
            })).collect::<Vec<_>>(),
            "places": places.iter().map(|p| json!({
                "id": p.baseline.id,
                "name": p.baseline.name,
                "place_type": p.baseline.place_type,
                "terrain": p.baseline.terrain,
                "weather": p.current.current_weather,
                "present_characters": p.current.present_characters
            })).collect::<Vec<_>>()
        }))
    }
}

/// Handler for the `get_scene_context` tool (moved verbatim from the former
/// `mcp.rs` monolith dispatcher).
#[allow(unused_variables)]
pub(crate) fn tool_get_scene_context(
    engine: &CampaignEngine,
    name: &str,
    args: &Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    {
        let format = opt_str(args, "format").unwrap_or_else(|| "json".to_string());
        let max_chars = args
            .get("max_chars")
            .and_then(|v| v.as_u64())
            .map(|n| n as usize);
        let req: SceneContextRequest = serde_json::from_value(args.clone())?;
        let packet = engine.get_scene_context(&req)?;
        if format.eq_ignore_ascii_case("markdown") || format.eq_ignore_ascii_case("md") {
            Ok(Value::String(render_scene_context_markdown(
                &packet, max_chars,
            )))
        } else {
            Ok(serde_json::to_value(packet)?)
        }
    }
}

/// Handler for the `diagnose_campaign` tool (moved verbatim from the former
/// `mcp.rs` monolith dispatcher).
#[allow(unused_variables)]
pub(crate) fn tool_diagnose_campaign(
    engine: &CampaignEngine,
    name: &str,
    args: &Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    {
        let report = diagnose_campaign(engine)?;
        Ok(serde_json::to_value(report)?)
    }
}
