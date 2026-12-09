//! Tool handlers moved verbatim from the former `mcp.rs` monolith.
use super::*;

/// Handler for the `create_place` tool (moved verbatim from the former
/// `mcp.rs` monolith dispatcher).
#[allow(unused_variables)]
pub(crate) fn tool_create_place(
    engine: &CampaignEngine,
    name: &str,
    args: &Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    {
        let grid_id = opt_str(args, "grid_id");
        let grid_x = args.get("x").and_then(|v| v.as_i64()).map(|n| n as i32);
        let grid_y = args.get("y").and_then(|v| v.as_i64()).map(|n| n as i32);
        let fog_status = opt_str(args, "fog_status").unwrap_or_else(|| "charted".to_string());
        let baseline: PlaceBaseline = serde_json::from_value(args.clone())?;
        let proj = engine.create_place(baseline)?;
        let mut cascades = Vec::new();
        if let (Some(gid), Some(x), Some(y)) = (grid_id, grid_x, grid_y) {
            let cell = crate::world_sim::MapGridCell {
                grid_id: slugify(&gid),
                x,
                y,
                terrain: proj.baseline.terrain.to_ascii_lowercase(),
                elevation: 0,
                label: proj.baseline.name.clone(),
                place_id: Some(proj.baseline.id.clone()),
                landmark_name: String::new(),
                faction_control: proj.current.controlling_faction.clone(),
                fog_status,
                passable: true,
                hazards: Vec::new(),
                features: Vec::new(),
                district: String::new(),
                saturation: std::collections::BTreeMap::new(),
                notes: String::new(),
                gm_notes: String::new(),
                updated_at_world_time: String::new(),
            };
            if engine
                .upsert_map_cells(&gid, vec![cell], "Auto-placed during create_place")
                .is_ok()
            {
                cascades.push(format!(
                    "Placed '{}' on 2D map grid '{}' at ({},{})",
                    proj.baseline.id, gid, x, y
                ));
            }
        }
        let mut out = json!({
            "doc_path": engine.docs_dir().join("places").join(format!("{}.md", proj.baseline.id)).display().to_string(),
            "place": proj
        });
        if !cascades.is_empty() {
            out["_cascades"] = json!(cascades);
        }
        Ok(out)
    }
}

/// Handler for the `get_place` tool (moved verbatim from the former
/// `mcp.rs` monolith dispatcher).
#[allow(unused_variables)]
pub(crate) fn tool_get_place(
    engine: &CampaignEngine,
    name: &str,
    args: &Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    {
        let id = req_str(args, "place_id")?;
        let as_of = args.get("as_of_seq").and_then(|v| v.as_i64());
        let include_full = args
            .get("include_full_event_log")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let event_limit = args
            .get("event_log_limit")
            .and_then(|v| v.as_u64())
            .map(|n| n as usize)
            .unwrap_or(10);
        let allow_secrets = allow_gm_secrets(args);
        let mut proj = engine.get_place(&id, as_of)?;
        if !allow_secrets {
            proj.baseline.notes.clear();
            redact_events_for_player(&mut proj.event_log);
        }
        let total_event_count = proj.event_log.len();
        if !include_full && event_limit > 0 && proj.event_log.len() > event_limit {
            let start = proj.event_log.len() - event_limit;
            proj.event_log = proj.event_log.split_off(start);
        }
        let mut rels = engine.db().list_relations_for_entity(&proj.baseline.id)?;
        if !allow_secrets {
            redact_relations_for_player(&mut rels);
        }
        Ok(json!({
            "doc_path": engine.docs_dir().join("places").join(format!("{}.md", proj.baseline.id)).display().to_string(),
            "total_event_count": total_event_count,
            "place": proj,
            "relations": rels
        }))
    }
}

/// Handler for the `update_place` tool (moved verbatim from the former
/// `mcp.rs` monolith dispatcher).
#[allow(unused_variables)]
pub(crate) fn tool_update_place(
    engine: &CampaignEngine,
    name: &str,
    args: &Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    {
        let pid = req_str(args, "place_id")?;
        let action = req_str(args, "action")?;
        let notes = opt_str(args, "notes").unwrap_or_default();
        match action.to_lowercase().as_str() {
                "weather" => {
                    let weather = req_str(args, "weather")?;
                    let (proj, ev) = engine.set_place_weather(&pid, &weather, &notes)?;
                    Ok(json!({ "event_seq": ev.seq, "summary": ev.summary, "current_status": proj.current }))
                }
                "add_condition" | "remove_condition" => {
                    let condition = req_str(args, "condition")?;
                    let active = action.eq_ignore_ascii_case("add_condition");
                    let (proj, ev) = engine.set_place_condition(&pid, &condition, active, &notes)?;
                    Ok(json!({ "event_seq": ev.seq, "summary": ev.summary, "current_status": proj.current }))
                }
                "control" => {
                    let prev_faction = engine
                        .get_place(&pid, None)
                        .ok()
                        .and_then(|p| p.current.controlling_faction);
                    let faction = opt_str(args, "faction");
                    let danger = opt_str(args, "danger_level");
                    let (proj, ev) = engine.set_place_control(&pid, faction.clone(), danger, &notes)?;
                    let cascades = engine.cascade_after_place_control(
                        &pid,
                        faction.as_deref(),
                        prev_faction.as_deref(),
                    );
                    let mut out = json!({
                        "event_seq": ev.seq,
                        "summary": ev.summary,
                        "current_status": proj.current
                    });
                    if !cascades.is_empty() {
                        out["_cascades"] = json!(cascades);
                    }
                    Ok(out)
                }
                "landmark" => {
                    let lm = Landmark {
                        name: req_str(args, "landmark_name")?,
                        kind: opt_str(args, "landmark_kind").unwrap_or_default(),
                        status: opt_str(args, "landmark_status")
                            .unwrap_or_else(|| "Intact".to_string()),
                        description: opt_str(args, "description").unwrap_or_default(),
                        tags: opt_str_vec(args, "tags"),
                    };
                    let (proj, ev) = engine.upsert_landmark(&pid, lm, &notes)?;
                    Ok(json!({ "event_seq": ev.seq, "summary": ev.summary, "landmarks": proj.current.landmarks }))
                }
                "route" => {
                    let dest_id = req_str(args, "destination_id")?;
                    let route_status = opt_str(args, "route_status")
                        .unwrap_or_else(|| "Open".to_string());
                    let route = Route {
                        destination_id: dest_id.clone(),
                        travel_time: opt_str(args, "travel_time").unwrap_or_default(),
                        terrain_difficulty: opt_str(args, "terrain_difficulty").unwrap_or_default(),
                        status: route_status.clone(),
                        notes: notes.clone(),
                    };
                    let (proj, ev) = engine.upsert_route(&pid, route, &notes)?;
                    let cascades = engine.cascade_after_place_route_change(
                        &pid,
                        &dest_id,
                        &route_status,
                    );
                    let mut out = json!({
                        "event_seq": ev.seq,
                        "summary": ev.summary,
                        "routes": proj.current.routes
                    });
                    if !cascades.is_empty() {
                        out["_cascades"] = json!(cascades);
                    }
                    Ok(out)
                }
                other => Err(anyhow!(
                    "Unknown place action '{other}'; expected 'weather', 'add_condition', 'remove_condition', 'control', 'landmark', or 'route'"
                )),
            }
    }
}

/// Handler for the `update_place_baseline` tool (moved verbatim from the former
/// `mcp.rs` monolith dispatcher).
#[allow(unused_variables)]
pub(crate) fn tool_update_place_baseline(
    engine: &CampaignEngine,
    name: &str,
    args: &Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    {
        let req: UpdatePlaceBaselineRequest = serde_json::from_value(args.clone())?;
        let (saved, ev) = update_place_baseline(engine, req)?;
        Ok(json!({
            "event_seq": ev.seq,
            "summary": ev.summary,
            "baseline": saved
        }))
    }
}

/// Handler for the `search_places` tool (moved verbatim from the former
/// `mcp.rs` monolith dispatcher).
#[allow(unused_variables)]
pub(crate) fn tool_search_places(
    engine: &CampaignEngine,
    name: &str,
    args: &Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    {
        let include_full = args
            .get("include_full")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let filter: PlaceSearchFilter = serde_json::from_value(args.clone())?;
        let matches = engine.search_places_by(&filter)?;
        let total = matches.len();
        if include_full {
            let limit = args
                .get("limit")
                .and_then(|v| v.as_u64())
                .map(|n| (n as usize).clamp(1, 50))
                .unwrap_or(20);
            let ev_cap = args
                .get("recent_events_limit")
                .and_then(|v| v.as_u64())
                .map(|n| (n as usize).min(25))
                .unwrap_or(5);
            let slim: Vec<_> = matches
                .into_iter()
                .take(limit)
                .map(|mut pp| {
                    if pp.event_log.len() > ev_cap {
                        let start = pp.event_log.len() - ev_cap;
                        pp.event_log.drain(0..start);
                    }
                    pp
                })
                .collect();
            Ok(json!({
                "count": slim.len(),
                "total_matches": total,
                "truncated": total > slim.len(),
                "recent_events_per_place": ev_cap,
                "places": slim
            }))
        } else {
            let hits: Vec<_> = matches.into_iter().map(place_to_hit).collect();
            Ok(json!({ "count": hits.len(), "places": hits }))
        }
    }
}
