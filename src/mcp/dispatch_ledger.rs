//! Tool handlers moved verbatim from the former `mcp.rs` monolith.
use super::*;

/// Handler for the `update_entity_history` tool (moved verbatim from the former
/// `mcp.rs` monolith dispatcher).
#[allow(unused_variables)]
pub(crate) fn tool_update_entity_history(
    engine: &CampaignEngine,
    name: &str,
    args: &Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    {
        let req: UpdateEntityHistoryRequest = serde_json::from_value(args.clone())?;
        let (saved, ev) = update_entity_history(engine, req)?;
        Ok(json!({
            "event_seq": ev.seq,
            "summary": ev.summary,
            "history": saved
        }))
    }
}

/// Handler for the `reclassify_entity` tool (moved verbatim from the former
/// `mcp.rs` monolith dispatcher).
#[allow(unused_variables)]
pub(crate) fn tool_reclassify_entity(
    engine: &CampaignEngine,
    name: &str,
    args: &Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    {
        let req: ReclassifyRequest = serde_json::from_value(args.clone())?;
        let res = reclassify_entity(engine, req)?;
        Ok(serde_json::to_value(res)?)
    }
}

/// Handler for the `rename_or_merge_entity` tool (moved verbatim from the former
/// `mcp.rs` monolith dispatcher).
#[allow(unused_variables)]
pub(crate) fn tool_rename_or_merge_entity(
    engine: &CampaignEngine,
    name: &str,
    args: &Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    {
        let req: RenameOrMergeRequest = serde_json::from_value(args.clone())?;
        let res = rename_or_merge_entity(engine, req)?;
        Ok(serde_json::to_value(res)?)
    }
}

/// Handler for the `delete_entity` tool (moved verbatim from the former
/// `mcp.rs` monolith dispatcher).
#[allow(unused_variables)]
pub(crate) fn tool_delete_entity(
    engine: &CampaignEngine,
    name: &str,
    args: &Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    {
        let req: DeleteEntityRequest = serde_json::from_value(args.clone())?;
        let res = delete_entity(engine, req)?;
        Ok(serde_json::to_value(res)?)
    }
}

/// Handler for the `cleanup_campaign` tool (moved verbatim from the former
/// `mcp.rs` monolith dispatcher).
#[allow(unused_variables)]
pub(crate) fn tool_cleanup_campaign(
    engine: &CampaignEngine,
    name: &str,
    args: &Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    {
        let dry_run = args
            .get("dry_run")
            .and_then(|v| v.as_bool())
            .unwrap_or(true);
        let report = cleanup_campaign(engine, dry_run)?;
        Ok(serde_json::to_value(report)?)
    }
}

/// Handler for the `update_campaign_meta` tool (moved verbatim from the former
/// `mcp.rs` monolith dispatcher).
#[allow(unused_variables)]
pub(crate) fn tool_update_campaign_meta(
    engine: &CampaignEngine,
    name: &str,
    args: &Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    {
        let req: UpdateCampaignMetaRequest = serde_json::from_value(args.clone())?;
        let (meta, ev) = update_campaign_meta(engine, req)?;
        Ok(json!({
            "event_seq": ev.seq,
            "summary": ev.summary,
            "campaign": meta
        }))
    }
}

/// Handler for the `backup_campaign` tool (moved verbatim from the former
/// `mcp.rs` monolith dispatcher).
#[allow(unused_variables)]
pub(crate) fn tool_backup_campaign(
    engine: &CampaignEngine,
    name: &str,
    args: &Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    {
        let label = opt_str(args, "label").unwrap_or_else(|| "manual".to_string());
        let path = backup_campaign(engine, &label)?;
        let backups = list_backups(engine)?;
        Ok(json!({
            "backup_path": path.display().to_string(),
            "label": label,
            "available_backups": backups
        }))
    }
}

/// Handler for the `restore_backup` tool (moved verbatim from the former
/// `mcp.rs` monolith dispatcher).
#[allow(unused_variables)]
pub(crate) fn tool_restore_backup(
    engine: &CampaignEngine,
    name: &str,
    args: &Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    {
        if let Some(filename) = opt_str(args, "backup_filename") {
            restore_backup(engine, &filename)
        } else {
            let backups = list_backups(engine)?;
            Ok(json!({
                "count": backups.len(),
                "available_backups": backups,
                "hint": "Pass backup_filename (e.g. 'campaign.backup-....db') to restore a snapshot."
            }))
        }
    }
}

/// Handler for the `search_relations` tool (moved verbatim from the former
/// `mcp.rs` monolith dispatcher).
#[allow(unused_variables)]
pub(crate) fn tool_search_relations(
    engine: &CampaignEngine,
    name: &str,
    args: &Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    {
        let allow_secrets = allow_gm_secrets(args);
        let filter: RelationSearchFilter = serde_json::from_value(args.clone())?;
        let mut edges = engine.search_relations_by(&filter)?;
        if !allow_secrets {
            redact_relations_for_player(&mut edges);
        }
        Ok(json!({ "count": edges.len(), "relations": edges }))
    }
}

/// Handler for the `search_all` tool (moved verbatim from the former
/// `mcp.rs` monolith dispatcher).
#[allow(unused_variables)]
pub(crate) fn tool_search_all(
    engine: &CampaignEngine,
    name: &str,
    args: &Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    {
        let allow_secrets = allow_gm_secrets(args);
        let query = opt_str(args, "query").unwrap_or_default();
        let limit = args
            .get("limit_per_kind")
            .and_then(|v| v.as_u64())
            .unwrap_or(10) as usize;
        let mut res = engine.search_omni(&query, limit)?;
        let had_secrets = res
            .lore
            .iter()
            .any(|l| l.visibility.eq_ignore_ascii_case("gm_secret"))
            || res
                .histories
                .iter()
                .any(|h| h.visibility.eq_ignore_ascii_case("gm_secret"))
            || res
                .attachments
                .iter()
                .any(|a| a.visibility.eq_ignore_ascii_case("gm_secret"))
            || res.texts.iter().any(|t| !t.gm_notes.trim().is_empty())
            || res.items.iter().any(|i| !i.gm_notes.trim().is_empty());
        if !allow_secrets {
            res.lore
                .retain(|l| !l.visibility.eq_ignore_ascii_case("gm_secret"));
            res.histories
                .retain(|h| !h.visibility.eq_ignore_ascii_case("gm_secret"));
            res.attachments
                .retain(|a| !a.visibility.eq_ignore_ascii_case("gm_secret"));
            for t in &mut res.texts {
                redact_text_for_player(t);
            }
            for it in &mut res.items {
                it.gm_notes.clear();
            }
            res.events
                .retain(|e| !e.visibility.eq_ignore_ascii_case("gm_secret"));
            redact_relations_for_player(&mut res.relations);
        }
        let mut val = serde_json::to_value(res)?;
        if allow_secrets && had_secrets {
            if let Some(obj) = val.as_object_mut() {
                obj.insert(
                    "_gm_non_disclosure_seal".to_string(),
                    Value::String(GM_NON_DISCLOSURE_SEAL.to_string()),
                );
            }
        }
        Ok(val)
    }
}

/// Handler for the `search` tool (moved verbatim from the former
/// `mcp.rs` monolith dispatcher).
#[allow(unused_variables)]
pub(crate) fn tool_search(
    engine: &CampaignEngine,
    name: &str,
    args: &Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    execute_chatgpt_search(engine, args.clone(), None)
}

/// Handler for the `fetch` tool (moved verbatim from the former
/// `mcp.rs` monolith dispatcher).
#[allow(unused_variables)]
pub(crate) fn tool_fetch(
    engine: &CampaignEngine,
    name: &str,
    args: &Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    execute_chatgpt_fetch(engine, args.clone(), None)
}

/// Handler for the `commit_turn` tool (moved verbatim from the former
/// `mcp.rs` monolith dispatcher).
#[allow(unused_variables)]
pub(crate) fn tool_commit_turn(
    engine: &CampaignEngine,
    name: &str,
    args: &Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    {
        let mut planned: Vec<(String, Value)> = Vec::new();
        if let Some(mins) = args.get("advance_minutes").and_then(|v| v.as_u64()) {
            if mins > 0 {
                let mut ta = json!({ "minutes": mins });
                if let Some(r) = opt_str(args, "time_reason") {
                    ta["reason"] = Value::String(r);
                }
                planned.push(("advance_time".to_string(), ta));
            }
        }
        if let Some(actions) = args.get("actions").and_then(|v| v.as_array()) {
            for (idx, act) in actions.iter().enumerate() {
                let tool_name = act
                    .get("tool")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| anyhow!("Action #{idx} missing 'tool' string"))?;
                if tool_name == "commit_turn" {
                    return Err(anyhow!("Nested commit_turn is not allowed"));
                }
                let tool_args = act.get("arguments").cloned().unwrap_or_else(|| json!({}));
                planned.push((tool_name.to_string(), tool_args));
            }
        }
        let trailing_log: Option<Value> = if let Some(log_obj) =
            args.get("log").filter(|v| v.is_object())
        {
            Some(log_obj.clone())
        } else {
            opt_str(args, "narrative_title").map(|title| json!({
                    "title": title,
                    "details": opt_str(args, "narrative_details").unwrap_or_default(),
                    "location_id": opt_str(args, "location_id"),
                    "affected_entities": opt_str_vec(args, "affected_entities"),
                    "tags": opt_str_vec(args, "tags"),
                    "visibility": opt_str(args, "visibility").unwrap_or_else(|| "public".to_string())
                }))
        };
        if planned.is_empty() && trailing_log.is_none() {
            return Err(anyhow!(
                    "commit_turn requires at least one of: 'actions', 'advance_minutes', 'log', or 'narrative_title'"
                ));
        }
        let compact = args
            .get("compact")
            .and_then(|v| v.as_bool())
            .unwrap_or(true);
        engine.with_deferred_compile(|engine| {
            let mut results = Vec::new();
            let mut event_seqs: Vec<i64> = Vec::new();
            let mut receipt_parts: Vec<String> = Vec::new();
            for (idx, (tool_name, tool_args)) in planned.into_iter().enumerate() {
                let res =
                    execute_tool_dispatch(engine, &tool_name, tool_args, allow_local_file_import)
                        .map_err(|e| anyhow!("Action #{idx} ('{tool_name}') failed: {e}"))?;
                let seq_opt = res
                    .get("event_seq")
                    .or_else(|| res.get("event_id"))
                    .and_then(|v| v.as_i64());
                if let Some(s) = seq_opt {
                    event_seqs.push(s);
                }
                let step_summary = summarize_turn_action_result(&tool_name, &res, seq_opt);
                receipt_parts.push(step_summary.clone());
                if compact {
                    let mut slim = json!({
                        "index": idx,
                        "tool": tool_name,
                        "summary": step_summary
                    });
                    if let Some(s) = seq_opt {
                        slim["event_seq"] = json!(s);
                    }
                    // Preserve key mechanical results (rolls/checks/contests/draws/warnings/cascades/stage_rules) in compact mode
                    for k in [
                        "outcome",
                        "degree",
                        "roll",
                        "modifier",
                        "total",
                        "difficulty",
                        "margin",
                        "winner_id",
                        "warnings",
                        "world_time",
                        "rolls",
                        "kept",
                        "stage_rules_applied",
                        "stat_xp_gained",
                        "job_xp_gained",
                        "currency_conversion",
                        "_cascades",
                        "_schema_warnings",
                        "fit_report",
                        "encumbrance",
                    ] {
                        if let Some(v) = res.get(k) {
                            slim[k] = v.clone();
                        }
                    }
                    results.push(slim);
                } else {
                    results.push(json!({ "index": idx, "tool": tool_name, "result": res }));
                }
            }
            if let Some(mut log_args) = trailing_log {
                if log_args.get("causal_event_ids").is_none() && !event_seqs.is_empty() {
                    log_args["causal_event_ids"] = json!(event_seqs);
                }
                let idx = results.len();
                let res =
                    execute_tool_dispatch(engine, "log_event", log_args, allow_local_file_import)
                        .map_err(|e| anyhow!("Trailing 'log_event' failed: {e}"))?;
                let seq_opt = res.get("event_seq").and_then(|v| v.as_i64());
                if let Some(s) = seq_opt {
                    event_seqs.push(s);
                }
                let step_summary = summarize_turn_action_result("log_event", &res, seq_opt);
                receipt_parts.push(step_summary.clone());
                if compact {
                    let mut slim = json!({
                        "index": idx,
                        "tool": "log_event",
                        "summary": step_summary
                    });
                    if let Some(s) = seq_opt {
                        slim["event_seq"] = json!(s);
                    }
                    results.push(slim);
                } else {
                    results.push(json!({ "index": idx, "tool": "log_event", "result": res }));
                }
            }
            let world_time = engine
                .db()
                .get_campaign_meta()
                .map(|m| m.clock.format_short())
                .unwrap_or_default();
            let signals = engine
                .list_active_signals(Some("gm"), None, &[], true)
                .unwrap_or_default();
            Ok(json!({
                "committed_actions": results.len(),
                "world_time": world_time,
                "event_seqs": event_seqs,
                "receipt": receipt_parts.join(" | "),
                "results": results,
                "signals": signals
            }))
        })
    }
}

/// Handler for the `upsert_relation` tool (moved verbatim from the former
/// `mcp.rs` monolith dispatcher).
#[allow(unused_variables)]
pub(crate) fn tool_upsert_relation(
    engine: &CampaignEngine,
    name: &str,
    args: &Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    {
        let dimensions: RelationshipDimensions = args
            .get("dimensions")
            .or_else(|| args.get("relationship"))
            .and_then(|v| serde_json::from_value(v.clone()).ok())
            .unwrap_or_default();
        let default_vis = if dimensions.is_empty() {
            "public".to_string()
        } else {
            "gm_secret".to_string()
        };
        let rel = GraphRelation {
            source_id: req_str(args, "source_id")?,
            source_kind: opt_str(args, "source_kind").unwrap_or_else(|| "entity".to_string()),
            relation_type: req_str(args, "relation_type")?,
            target_id: req_str(args, "target_id")?,
            target_kind: opt_str(args, "target_kind").unwrap_or_else(|| "entity".to_string()),
            strength: args.get("strength").and_then(|v| v.as_i64()),
            notes: opt_str(args, "notes").unwrap_or_default(),
            updated_at_world_time: String::new(),
            dimensions,
            direction: opt_str(args, "direction").unwrap_or_else(|| "directed".to_string()),
            visibility: opt_str(args, "visibility").unwrap_or(default_vis),
            origin_event_id: args.get("origin_event_id").and_then(|v| v.as_i64()),
            obligations: opt_str_vec(args, "obligations"),
        };
        let ev = engine.upsert_relation(rel)?;
        Ok(json!({ "event_seq": ev.seq, "summary": ev.summary }))
    }
}

/// Handler for the `remove_relation` tool (moved verbatim from the former
/// `mcp.rs` monolith dispatcher).
#[allow(unused_variables)]
pub(crate) fn tool_remove_relation(
    engine: &CampaignEngine,
    name: &str,
    args: &Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    {
        let source_id = req_str(args, "source_id")?;
        let relation_type = req_str(args, "relation_type")?;
        let target_id = req_str(args, "target_id")?;
        let reason = opt_str(args, "reason").unwrap_or_default();
        let ev = engine.remove_relation(&source_id, &relation_type, &target_id, &reason)?;
        Ok(json!({ "event_seq": ev.seq, "summary": ev.summary }))
    }
}

/// Handler for the `adjust_bond` tool (moved verbatim from the former
/// `mcp.rs` monolith dispatcher).
#[allow(unused_variables)]
pub(crate) fn tool_adjust_bond(
    engine: &CampaignEngine,
    name: &str,
    args: &Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    engine.adjust_bond(args)
}

/// Handler for the `adjust_character_emotion` tool (moved verbatim from the former
/// `mcp.rs` monolith dispatcher).
#[allow(unused_variables)]
pub(crate) fn tool_adjust_character_emotion(
    engine: &CampaignEngine,
    name: &str,
    args: &Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    engine.adjust_character_emotion(args)
}

/// Handler for the `manage_clock` tool (moved verbatim from the former
/// `mcp.rs` monolith dispatcher).
#[allow(unused_variables)]
pub(crate) fn tool_manage_clock(
    engine: &CampaignEngine,
    name: &str,
    args: &Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    {
        let action = req_str(args, "action")?;
        match action.to_lowercase().as_str() {
                "create" => {
                    let clock = ProgressClock {
                        id: opt_str(args, "clock_id").unwrap_or_default(),
                        name: req_str(args, "name")?,
                        kind: opt_str(args, "kind").unwrap_or_else(|| "quest".to_string()),
                        filled: opt_bounded_i64(args, "filled", -1_000_000, 1_000_000)?
                            .unwrap_or(0),
                        segments: opt_bounded_i64(args, "segments", 1, 1_000_000)?.unwrap_or(6),
                        status: opt_str(args, "status").unwrap_or_else(|| "active".to_string()),
                        description: opt_str(args, "description").unwrap_or_default(),
                        related_ids: opt_str_vec(args, "related_ids"),
                        cadence_hours: args
                            .get("cadence_hours")
                            .and_then(|v| v.as_u64())
                            .filter(|&h| h > 0),
                        last_tick_total_hours: args
                            .get("last_tick_total_hours")
                            .and_then(|v| v.as_i64()),
                        consequence_on_fill: opt_str(args, "consequence_on_fill")
                            .unwrap_or_default(),
                        auto_reset: args
                            .get("auto_reset")
                            .and_then(|v| v.as_bool())
                            .unwrap_or(false),
                    };
                    let (c, ev) = engine.create_clock(clock)?;
                    Ok(json!({ "event_seq": ev.seq, "summary": ev.summary, "clock": c }))
                }
                "tick" => {
                    let cid = req_str(args, "clock_id")?;
                    let delta = opt_bounded_i64(args, "delta", -1_000_000, 1_000_000)?
                        .unwrap_or(1);
                    let set_status = opt_str(args, "status");
                    let reason = opt_str(args, "reason").unwrap_or_default();
                    let (c, ev) = engine.tick_clock(&cid, delta, set_status, &reason)?;
                    Ok(json!({ "event_seq": ev.seq, "summary": ev.summary, "clock": c }))
                }
                "list" => {
                    let clocks = engine.db().list_clocks()?;
                    Ok(json!({ "clocks": clocks }))
                }
                "update" => {
                    let req: UpdateClockRequest = serde_json::from_value(args.clone())?;
                    let (c, ev) = update_clock_fields(engine, req)?;
                    Ok(json!({ "event_seq": ev.seq, "summary": ev.summary, "clock": c }))
                }
                "delete" | "remove" => {
                    let cid = opt_str(args, "clock_id")
                        .or_else(|| opt_str(args, "id"))
                        .ok_or_else(|| anyhow!("Missing 'clock_id' (or 'id') for clock deletion"))?;
                    let reason = opt_str(args, "reason")
                        .unwrap_or_else(|| "Clock deleted via manage_clock".to_string());
                    let res = delete_entity(
                        engine,
                        DeleteEntityRequest {
                            register: "clock".to_string(),
                            entity_id: cid,
                            remove_backing_file: false,
                            cleanup_relations: true,
                            reason,
                        },
                    )?;
                    Ok(serde_json::to_value(res)?)
                }
                other => Err(anyhow!(
                    "Unknown clock action '{other}'; expected 'create', 'tick', 'update', 'delete', or 'list'"
                )),
            }
    }
}

/// Handler for the `log_event` tool (moved verbatim from the former
/// `mcp.rs` monolith dispatcher).
#[allow(unused_variables)]
pub(crate) fn tool_log_event(
    engine: &CampaignEngine,
    name: &str,
    args: &Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    {
        let title = req_str(args, "title")?;
        let details = opt_str(args, "details").unwrap_or_default();
        let location_id = opt_str(args, "location_id");
        let affected = opt_str_vec(args, "affected_entities");
        let tags = opt_str_vec(args, "tags");
        let actor_id = opt_str(args, "actor_id").map(|s| slugify(&s));
        let causal_event_ids = opt_i64_vec(args, "causal_event_ids");
        let visibility = opt_str(args, "visibility").unwrap_or_else(|| "public".to_string());
        let ev = engine.log_narrative_event_causal(
            &title,
            &details,
            location_id,
            affected,
            tags,
            EventCausalMeta {
                actor_id,
                causal_event_ids,
                visibility,
            },
        )?;
        Ok(json!({
            "event_seq": ev.seq,
            "world_time": ev.world_time,
            "causal_event_ids": ev.causal_event_ids,
            "visibility": ev.visibility,
            "summary": ev.summary
        }))
    }

    // ---------------------------------------------------------------------
    // Phase 1: Ruleset Profiles, Checks, Contests, Random Tables & Encounters
    // ---------------------------------------------------------------------
}

/// Handler for the `search_history` tool (moved verbatim from the former
/// `mcp.rs` monolith dispatcher).
#[allow(unused_variables)]
pub(crate) fn tool_search_history(
    engine: &CampaignEngine,
    name: &str,
    args: &Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    {
        let allow_secrets = allow_gm_secrets(args);
        let mut filter: EventSearchFilter = serde_json::from_value(args.clone())?;
        if !allow_secrets {
            filter.include_gm_secrets = false;
        }
        let events = engine.search_events_by(&filter)?;
        Ok(json!({ "count": events.len(), "events": events }))
    }
}

/// Handler for the `rollback_to_event` tool (moved verbatim from the former
/// `mcp.rs` monolith dispatcher).
#[allow(unused_variables)]
pub(crate) fn tool_rollback_to_event(
    engine: &CampaignEngine,
    name: &str,
    args: &Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    {
        let to_seq = args
            .get("to_seq")
            .and_then(|v| v.as_i64())
            .ok_or_else(|| anyhow!("Missing 'to_seq' (integer event sequence)"))?;
        let (backup, report) = engine.rollback_to_seq(to_seq)?;
        Ok(json!({
            "rolled_back_to_seq": to_seq,
            "backup_db_path": backup.display().to_string(),
            "recompiled_docs": {
                "characters": report.character_files,
                "places": report.place_files,
                "lore": report.lore_files,
                "events": report.total_events
            }
        }))
    }
}

/// Handler for the `compile_docs` tool (moved verbatim from the former
/// `mcp.rs` monolith dispatcher).
#[allow(unused_variables)]
pub(crate) fn tool_compile_docs(
    engine: &CampaignEngine,
    name: &str,
    args: &Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    {
        let report = engine.compile_docs()?;
        Ok(json!({
            "docs_dir": report.docs_dir.display().to_string(),
            "character_files": report.character_files,
            "place_files": report.place_files,
            "lore_files": report.lore_files,
            "text_files": report.text_files,
            "item_files": report.item_files,
            "attachment_files": report.attachment_files,
            "total_events": report.total_events
        }))
    }

    // =====================================================================
    // Signal Bus, Standing Routines & Sanitized Unified Domain Facades
    // =====================================================================
}

/// Compact one-call session startup / resume bootstrap (`<= 32 KB` hard cap).
#[allow(unused_variables)]
pub(crate) fn tool_gm_start_session(
    engine: &CampaignEngine,
    name: &str,
    args: &Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    let title_opt = opt_str(args, "title");
    let want_new = args
        .get("start_new_session")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
        || title_opt.is_some();

    let mut session_started_event: Option<i64> = None;
    if want_new {
        let meta_now = engine.db().get_campaign_meta()?;
        let next_num = meta_now.current_session + 1;
        let title = title_opt.unwrap_or_else(|| format!("Session {next_num}"));
        let summary = opt_str(args, "summary").unwrap_or_default();
        let (_, ev) = engine.start_new_session(&title, &summary)?;
        session_started_event = Some(ev.seq);
    }

    let meta = engine.db().get_campaign_meta()?;
    let primary_pc_id = engine.resolve_primary_pc_id(None).ok();
    let (pc_location, active_persona) = if let Some(ref pc_id) = primary_pc_id {
        let loc = engine
            .get_character(pc_id, None)
            .ok()
            .and_then(|p| p.current.current_location);
        let ap = engine.db().get_active_persona(pc_id).ok().flatten();
        (loc, ap)
    } else {
        (None, None)
    };

    let place_id = opt_str(args, "place_id").or(pc_location);
    let perspective = opt_str(args, "perspective").unwrap_or_else(|| "gm".to_string());
    let include_gm = perspective.eq_ignore_ascii_case("gm");
    let recent_limit = args
        .get("recent_events_limit")
        .and_then(|v| v.as_u64())
        .map(|n| (n as usize).clamp(1, 40))
        .unwrap_or(15);
    let max_chars = args
        .get("max_chars")
        .and_then(|v| v.as_u64())
        .map(|n| (n as usize).clamp(2000, 24000))
        .unwrap_or(18000);

    let active_clocks: Vec<Value> = engine
        .db()
        .list_clocks()?
        .into_iter()
        .filter(|c| c.status.eq_ignore_ascii_case("active"))
        .map(|c| {
            json!({
                "id": c.id,
                "name": c.name,
                "kind": c.kind,
                "progress": format!("{}/{}", c.filled, c.segments)
            })
        })
        .collect();

    let signals = engine
        .list_active_signals(Some(&perspective), place_id.as_deref(), &[], include_gm)
        .unwrap_or_default();
    let directives_count = signals
        .iter()
        .filter(|s| s.code == "DIRECTOR_DIRECTIVE")
        .count();

    let recent_events: Vec<Value> = engine
        .search_events_by(&EventSearchFilter {
            limit: Some(recent_limit),
            include_gm_secrets: include_gm,
            ..Default::default()
        })?
        .into_iter()
        .map(|ev| {
            let mut summ = ev.summary;
            if summ.len() > 180 {
                let mut end = 180;
                while end > 0 && !summ.is_char_boundary(end) {
                    end -= 1;
                }
                summ.truncate(end);
                summ.push('…');
            }
            json!({
                "seq": ev.seq,
                "world_time": ev.world_time,
                "location_id": ev.location_id,
                "summary": summ
            })
        })
        .collect();

    let ctx_req = SceneContextRequest {
        place_id: place_id.clone(),
        character_ids: primary_pc_id.clone().into_iter().collect(),
        scene_text: opt_str(args, "scene_text").unwrap_or_default(),
        recent_events_limit: 8,
        include_gm_secrets: include_gm,
        perspective: Some(perspective.clone()),
    };
    let packet = engine.get_scene_context(&ctx_req)?;
    let scene_markdown = render_scene_context_markdown(&packet, Some(max_chars));

    Ok(json!({
        "campaign": meta.name,
        "session_number": meta.current_session,
        "session_started_event_seq": session_started_event,
        "world_time": meta.clock.format_short(),
        "season": meta.clock.season,
        "global_weather": meta.clock.global_weather,
        "primary_pc_id": primary_pc_id,
        "active_persona": active_persona.map(|p| json!({
            "id": p.id,
            "display_name": p.display_name,
            "cover_role": p.cover_role,
            "known_linked_by": p.known_linked_by
        })),
        "location_id": place_id,
        "active_clocks": active_clocks,
        "active_signals_count": signals.len(),
        "active_directives_count": directives_count,
        "recent_events": recent_events,
        "scene_markdown": scene_markdown
    }))
}
