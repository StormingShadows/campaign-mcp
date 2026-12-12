//! Unified domain facades (`scene`, `query`, `character`, ...) and the
//! signal/routine multiplexers.
use super::*;

pub(crate) fn execute_manage_signals(engine: &CampaignEngine, args: Value) -> Result<Value> {
    let op = extract_op(&args, "list");
    match op.as_str() {
        "list" | "list_signals" | "get" => {
            let perspective = opt_str(&args, "perspective");
            let place_id = opt_str(&args, "place_id");
            let character_ids = opt_str_vec(&args, "character_ids");
            let include_secrets = args
                .get("include_gm_secrets")
                .and_then(|v| v.as_bool())
                .unwrap_or(true);
            let signals = engine.list_active_signals(
                perspective.as_deref(),
                place_id.as_deref(),
                &character_ids,
                include_secrets,
            )?;
            Ok(json!({ "count": signals.len(), "signals": signals }))
        }
        "ack" | "acknowledge" | "ack_signal" | "acknowledge_signal" => {
            let sid = opt_str(&args, "signal_id")
                .or_else(|| opt_str(&args, "id"))
                .or_else(|| opt_str(&args, "dedup_key"))
                .ok_or_else(|| anyhow!("Missing 'signal_id' (or 'id' / 'dedup_key')"))?;
            let updated = engine.update_signal(&sid, "acknowledged")?;
            Ok(json!({ "acknowledged": updated.is_some(), "signal": updated }))
        }
        "resolve" | "dismiss" | "resolve_signal" | "dismiss_signal" => {
            let sid = opt_str(&args, "signal_id")
                .or_else(|| opt_str(&args, "id"))
                .or_else(|| opt_str(&args, "dedup_key"))
                .ok_or_else(|| anyhow!("Missing 'signal_id' (or 'id' / 'dedup_key')"))?;
            let updated = engine.update_signal(&sid, "resolved")?;
            Ok(json!({ "resolved": updated.is_some(), "signal": updated }))
        }
        "delete" | "clear" => {
            let sid = opt_str(&args, "signal_id")
                .or_else(|| opt_str(&args, "id"))
                .ok_or_else(|| anyhow!("Missing 'signal_id'"))?;
            let _ = engine.update_signal(&sid, "delete")?;
            Ok(json!({ "deleted": true, "signal_id": sid }))
        }
        "emit" | "emit_signal" | "create" => {
            let sig: crate::signals::EngineSignal = serde_json::from_value(args)?;
            let saved = engine.emit_signal(sig)?;
            Ok(json!({ "signal": saved }))
        }
        "direct" | "set_directive" | "add_directive" | "upsert_directive" | "director" => {
            let title = opt_str(&args, "title")
                .ok_or_else(|| anyhow!("Missing 'title' for Director's Channel directive"))?;
            let summary = opt_str(&args, "directive")
                .or_else(|| opt_str(&args, "instructions"))
                .or_else(|| opt_str(&args, "summary"))
                .unwrap_or_default();
            if summary.trim().is_empty() {
                return Err(anyhow!(
                    "Missing 'directive' (or 'instructions'/'summary') text for Director's Channel directive"
                ));
            }
            let raw_id = opt_str(&args, "signal_id")
                .or_else(|| opt_str(&args, "id"))
                .unwrap_or_else(|| format!("dir-{}", slugify(&title)));
            let id = slugify(&raw_id);
            let raw_priority = opt_str(&args, "priority")
                .or_else(|| opt_str(&args, "severity"))
                .unwrap_or_else(|| "critical".to_string())
                .to_ascii_lowercase();
            let severity = match raw_priority.as_str() {
                "critical" | "urgent" | "mandatory" => "critical",
                "warning" | "high" | "important" => "warning",
                _ => "info",
            }
            .to_string();
            let status = match opt_str(&args, "status")
                .unwrap_or_else(|| "active".to_string())
                .to_ascii_lowercase()
                .as_str()
            {
                "paused" | "pause" => "paused",
                "resolved" | "resolve" => "resolved",
                "acknowledged" | "ack" => "acknowledged",
                _ => "active",
            }
            .to_string();
            let mut suggested_actions = opt_str_vec(&args, "suggested_actions");
            if suggested_actions.is_empty() {
                suggested_actions = opt_str_vec(&args, "checklist");
            }
            let entity_ids: Vec<String> = opt_str_vec(&args, "entity_ids")
                .into_iter()
                .map(|e| slugify(&e))
                .collect();
            let location_id = opt_str(&args, "location_id")
                .or_else(|| opt_str(&args, "place_id"))
                .map(|p| slugify(&p));
            let sig = crate::signals::EngineSignal {
                id: id.clone(),
                dedup_key: format!("director:{id}"),
                code: "DIRECTOR_DIRECTIVE".to_string(),
                severity,
                category: "director".to_string(),
                title,
                summary,
                entity_ids,
                location_id,
                suggested_actions,
                visibility: "gm_secret".to_string(),
                status,
                source_event_seq: None,
                created_at_world_time: String::new(),
                updated_at_world_time: String::new(),
            };
            let saved = engine.emit_signal(sig)?;
            Ok(json!({ "directive": saved, "signal": saved }))
        }
        "list_directives" | "directives" => {
            let status_filter = opt_str(&args, "status").map(|s| s.to_ascii_lowercase());
            let mut directives = engine.list_director_directives()?;
            if let Some(ref sf) = status_filter {
                if sf != "all" && !sf.is_empty() {
                    directives.retain(|d| d.status.eq_ignore_ascii_case(sf));
                }
            }
            Ok(json!({ "count": directives.len(), "directives": directives }))
        }
        "pause" | "pause_directive" => {
            let sid = opt_str(&args, "signal_id")
                .or_else(|| opt_str(&args, "id"))
                .or_else(|| opt_str(&args, "dedup_key"))
                .ok_or_else(|| anyhow!("Missing 'signal_id' (or 'id' / 'dedup_key')"))?;
            let updated = engine.update_signal(&sid, "paused")?;
            Ok(json!({ "paused": updated.is_some(), "signal": updated }))
        }
        "resume" | "reactivate" | "reopen" | "resume_directive" => {
            let sid = opt_str(&args, "signal_id")
                .or_else(|| opt_str(&args, "id"))
                .or_else(|| opt_str(&args, "dedup_key"))
                .ok_or_else(|| anyhow!("Missing 'signal_id' (or 'id' / 'dedup_key')"))?;
            let updated = engine.update_signal(&sid, "active")?;
            Ok(json!({ "resumed": updated.is_some(), "signal": updated }))
        }
        other => Err(anyhow!(
            "Unknown signal action '{other}'. Expected list, direct, list_directives, pause, resume, acknowledge, resolve, emit, or delete."
        )),
    }
}

pub(crate) fn execute_manage_routines(engine: &CampaignEngine, args: Value) -> Result<Value> {
    let op = extract_op(&args, "list");
    match op.as_str() {
        "list" | "list_routines" | "get" => {
            let cid = opt_str(&args, "character_id");
            let routines = engine.list_routines(cid.as_deref())?;
            Ok(json!({ "count": routines.len(), "routines": routines }))
        }
        "upsert" | "upsert_routine" | "save" | "create" => {
            let mut routine_val = args
                .get("routine")
                .filter(|v| v.is_object())
                .cloned()
                .unwrap_or_else(|| args.clone());
            if let Some(obj) = routine_val.as_object_mut() {
                if !obj.contains_key("character_id") {
                    if let Some(cid) = opt_str(&args, "character_id") {
                        obj.insert("character_id".to_string(), Value::String(cid));
                    }
                }
                if !obj.contains_key("enabled") && !obj.contains_key("active") {
                    if let Some(st) = obj.get("status").and_then(|v| v.as_str()) {
                        let sl = st.trim().to_ascii_lowercase();
                        if matches!(sl.as_str(), "paused" | "disabled" | "halted" | "inactive") {
                            obj.insert("enabled".to_string(), Value::Bool(false));
                        } else if matches!(sl.as_str(), "active" | "enabled") {
                            obj.insert("enabled".to_string(), Value::Bool(true));
                        }
                    }
                }
            }
            let routine: crate::routines::CharacterRoutine = serde_json::from_value(routine_val)?;
            let (saved, ev) = engine.upsert_routine(routine)?;
            Ok(json!({ "event_seq": ev.seq, "summary": ev.summary, "routine": saved }))
        }
        "delete" | "remove" | "delete_routine" => {
            let rid = opt_str(&args, "routine_id")
                .or_else(|| opt_str(&args, "id"))
                .ok_or_else(|| anyhow!("Missing 'routine_id' (or 'id')"))?;
            let deleted = engine.delete_routine(&rid)?;
            Ok(json!({ "deleted": deleted, "routine_id": rid }))
        }
        other => Err(anyhow!(
            "Unknown routine action '{other}'. Expected list, upsert, or delete."
        )),
    }
}

pub(crate) fn execute_character_sync_state(
    engine: &CampaignEngine,
    args: Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    const ALLOWED_KEYS: &[&str] = &[
        "op",
        "sub_action",
        "mode",
        "character_id",
        "location_id",
        "to_place_id",
        "travel_notes",
        "alive_status",
        "stats",
        "resources",
        "add_conditions",
        "remove_conditions",
        "avatar",
        "profile",
        "reason",
    ];
    if let Some(obj) = args.as_object() {
        let mut unknown: Vec<String> = obj
            .keys()
            .filter(|k| !ALLOWED_KEYS.contains(&k.as_str()))
            .cloned()
            .collect();
        if !unknown.is_empty() {
            unknown.sort();
            return Err(anyhow!(
                "Rejected unknown parameter(s) [{}] for 'character(op=sync_state)'. Accepted parameters: [character_id, location_id, travel_notes, alive_status, stats, resources, add_conditions, remove_conditions, avatar, profile, reason].",
                unknown.join(", ")
            ));
        }
    }
    let cid = req_str(&args, "character_id")?;
    let reason = opt_str(&args, "reason").unwrap_or_default();

    engine.with_deferred_compile(|engine| {
        let mut applied: Vec<String> = Vec::new();
        let mut all_cascades: Vec<String> = Vec::new();
        let mut event_seqs: Vec<i64> = Vec::new();

        let collect = |res: &Value, seqs: &mut Vec<i64>, cascades: &mut Vec<String>| {
            if let Some(s) = res.get("event_seq").and_then(|v| v.as_i64()) {
                seqs.push(s);
            }
            if let Some(arr) = res.get("_cascades").and_then(|v| v.as_array()) {
                for item in arr {
                    if let Some(st) = item.as_str() {
                        cascades.push(st.to_string());
                    }
                }
            }
        };

        if let Some(to_place) = opt_str(&args, "location_id").or_else(|| opt_str(&args, "to_place_id")) {
            let res = execute_tool_dispatch(
                engine,
                "move_character",
                json!({
                    "character_id": cid,
                    "to_place_id": to_place,
                    "travel_notes": opt_str(&args, "travel_notes").unwrap_or_else(|| reason.clone())
                }),
                allow_local_file_import,
            )?;
            collect(&res, &mut event_seqs, &mut all_cascades);
            applied.push(format!("moved -> {to_place}"));
        }

        if let Some(st) = opt_str(&args, "alive_status") {
            let res = execute_tool_dispatch(
                engine,
                "set_character_status",
                json!({
                    "character_id": cid,
                    "alive_status": st,
                    "reason": reason
                }),
                allow_local_file_import,
            )?;
            collect(&res, &mut event_seqs, &mut all_cascades);
            applied.push(format!("status -> {st}"));
        }

        if let Some(stats_obj) = args.get("stats").and_then(|v| v.as_object()) {
            for (stat_name, spec) in stats_obj {
                let mut a = json!({ "character_id": cid, "stat": stat_name, "reason": reason });
                if let Some(n) = spec.as_i64() {
                    a["set_value"] = json!(n);
                } else if let Some(o) = spec.as_object() {
                    for (k, v) in o {
                        a[k] = v.clone();
                    }
                }
                let res = execute_tool_dispatch(
                    engine,
                    "modify_character_stat",
                    a,
                    allow_local_file_import,
                )?;
                collect(&res, &mut event_seqs, &mut all_cascades);
                applied.push(format!("stat:{stat_name}"));
            }
        }

        if let Some(res_obj) = args.get("resources").and_then(|v| v.as_object()) {
            for (res_name, spec) in res_obj {
                let mut a = json!({ "character_id": cid, "resource": res_name, "reason": reason });
                if let Some(n) = spec.as_i64() {
                    a["delta"] = json!(n);
                } else if let Some(o) = spec.as_object() {
                    for (k, v) in o {
                        a[k] = v.clone();
                    }
                }
                let res = execute_tool_dispatch(
                    engine,
                    "modify_character_resource",
                    a,
                    allow_local_file_import,
                )?;
                collect(&res, &mut event_seqs, &mut all_cascades);
                applied.push(format!("resource:{res_name}"));
            }
        }

        if let Some(add_arr) = args.get("add_conditions").and_then(|v| v.as_array()) {
            for cond in add_arr {
                let mut a = if let Some(s) = cond.as_str() {
                    json!({ "name": s })
                } else {
                    cond.clone()
                };
                if let Some(o) = a.as_object_mut() {
                    o.insert("action".to_string(), json!("add"));
                    o.insert("character_id".to_string(), json!(cid));
                }
                let cname = a.get("name").and_then(|v| v.as_str()).unwrap_or("condition").to_string();
                let res = execute_tool_dispatch(
                    engine,
                    "update_character_condition",
                    a,
                    allow_local_file_import,
                )?;
                collect(&res, &mut event_seqs, &mut all_cascades);
                applied.push(format!("+condition:{cname}"));
            }
        }

        if let Some(rem_arr) = args.get("remove_conditions").and_then(|v| v.as_array()) {
            for cond in rem_arr {
                let cname = cond
                    .as_str()
                    .or_else(|| cond.get("name").and_then(|v| v.as_str()))
                    .ok_or_else(|| anyhow!("Each entry in 'remove_conditions' must be a string or {{name}}"))?;
                let res = execute_tool_dispatch(
                    engine,
                    "update_character_condition",
                    json!({
                        "action": "remove",
                        "character_id": cid,
                        "name": cname,
                        "reason": reason
                    }),
                    allow_local_file_import,
                )?;
                collect(&res, &mut event_seqs, &mut all_cascades);
                applied.push(format!("-condition:{cname}"));
            }
        }

        if let Some(av_obj) = args.get("avatar").and_then(|v| v.as_object()) {
            let mut a = Value::Object(av_obj.clone());
            if let Some(o) = a.as_object_mut() {
                o.insert("action".to_string(), json!("update_avatar"));
                o.insert("character_id".to_string(), json!(cid));
                if !reason.is_empty() && !o.contains_key("reason") {
                    o.insert("reason".to_string(), json!(reason));
                }
            }
            let res = execute_tool_dispatch(
                engine,
                "manage_player_character",
                a,
                allow_local_file_import,
            )?;
            collect(&res, &mut event_seqs, &mut all_cascades);
            applied.push("avatar".to_string());
        }

        if let Some(prof_obj) = args.get("profile").and_then(|v| v.as_object()) {
            let mut a = Value::Object(prof_obj.clone());
            if let Some(o) = a.as_object_mut() {
                o.insert("character_id".to_string(), json!(cid));
                if !reason.is_empty() && !o.contains_key("reason") {
                    o.insert("reason".to_string(), json!(reason));
                }
            }
            let res = execute_tool_dispatch(
                engine,
                "update_character_profile",
                a,
                allow_local_file_import,
            )?;
            collect(&res, &mut event_seqs, &mut all_cascades);
            applied.push("profile".to_string());
        }

        if applied.is_empty() {
            return Err(anyhow!(
                "character(op='sync_state') requires at least one change field: location_id, alive_status, stats, resources, add_conditions, remove_conditions, avatar, or profile."
            ));
        }

        let mut out = json!({
            "character_id": cid,
            "applied": applied,
            "event_seqs": event_seqs,
            "summary": format!("Synced character '{}' ({})", cid, applied.join(", "))
        });
        if !all_cascades.is_empty() {
            out["_cascades"] = json!(all_cascades);
        }
        Ok(out)
    })
}

pub(crate) fn execute_domain_scene(
    engine: &CampaignEngine,
    mut args: Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    let op = extract_op(&args, "context");
    if matches!(op.as_str(), "help" | "describe_op" | "schema") {
        return Ok(crate::mcp_schema::describe_domain_help(
            "scene",
            opt_str(&args, "target_op")
                .or_else(|| opt_str(&args, "tool"))
                .as_deref(),
            opt_str(&args, "sub_action").as_deref(),
        ));
    }
    match op.as_str() {
        "status" | "campaign_status" => {
            execute_tool_dispatch(engine, "campaign_status", args, allow_local_file_import)
        }
        "context" | "get_scene_context" => {
            if let Some(obj) = args.as_object_mut() {
                if !obj.contains_key("format") {
                    obj.insert("format".to_string(), Value::String("markdown".to_string()));
                }
            }
            execute_tool_dispatch(engine, "get_scene_context", args, allow_local_file_import)
        }
        "signals" | "list_signals" => execute_manage_signals(engine, json!({
            "op": "list",
            "perspective": args.get("perspective").cloned().unwrap_or(Value::Null),
            "place_id": args.get("place_id").cloned().unwrap_or(Value::Null),
            "character_ids": args.get("character_ids").cloned().unwrap_or_else(|| json!([])),
            "include_gm_secrets": args.get("include_gm_secrets").cloned().unwrap_or(json!(true))
        })),
        "ack_signal" | "acknowledge_signal" => {
            let mut a = args;
            if let Some(o) = a.as_object_mut() {
                o.insert("op".to_string(), json!("acknowledge"));
            }
            execute_manage_signals(engine, a)
        }
        "resolve_signal" | "dismiss_signal" => {
            let mut a = args;
            if let Some(o) = a.as_object_mut() {
                o.insert("op".to_string(), json!("resolve"));
            }
            execute_manage_signals(engine, a)
        }
        "emit_signal" => {
            let mut a = args;
            if let Some(o) = a.as_object_mut() {
                o.insert("op".to_string(), json!("emit"));
            }
            execute_manage_signals(engine, a)
        }
        "direct" | "set_directive" | "add_directive" | "upsert_directive" => {
            let mut a = args;
            if let Some(o) = a.as_object_mut() {
                o.insert("op".to_string(), json!("direct"));
            }
            execute_manage_signals(engine, a)
        }
        "list_directives" | "directives" => {
            let mut a = args;
            if let Some(o) = a.as_object_mut() {
                o.insert("op".to_string(), json!("list_directives"));
            }
            execute_manage_signals(engine, a)
        }
        "pause_directive" => {
            let mut a = args;
            if let Some(o) = a.as_object_mut() {
                o.insert("op".to_string(), json!("pause"));
            }
            execute_manage_signals(engine, a)
        }
        "resume_directive" => {
            let mut a = args;
            if let Some(o) = a.as_object_mut() {
                o.insert("op".to_string(), json!("resume"));
            }
            execute_manage_signals(engine, a)
        }
        "delete_signal" | "delete_directive" => {
            let mut a = args;
            if let Some(o) = a.as_object_mut() {
                o.insert("op".to_string(), json!("delete"));
            }
            execute_manage_signals(engine, a)
        }
        "start_session" | "start_new_session" => {
            execute_tool_dispatch(engine, "start_new_session", args, allow_local_file_import)
        }
        "gm_start_session" | "resume" | "bootstrap" => {
            execute_tool_dispatch(engine, "gm_start_session", args, allow_local_file_import)
        }
        other => Err(anyhow!(
            "Unknown scene action '{other}'. Expected context, status, signals, direct, list_directives, pause_directive, resume_directive, ack_signal, resolve_signal, emit_signal, or start_session."
        )),
    }
}

pub(crate) fn execute_domain_query(
    engine: &CampaignEngine,
    args: Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    let op = extract_op(&args, "search_all");
    if matches!(
        op.as_str(),
        "help" | "describe_op" | "describe_tool" | "schema"
    ) {
        let domain = opt_str(&args, "domain")
            .or_else(|| opt_str(&args, "tool"))
            .unwrap_or_else(|| "query".to_string());
        let target = opt_str(&args, "target_op").or_else(|| opt_str(&args, "tool"));
        let sub = opt_str(&args, "sub_action");
        return Ok(crate::mcp_schema::describe_domain_help(
            &domain,
            target.as_deref(),
            sub.as_deref(),
        ));
    }
    let target_tool = match op.as_str() {
        "character" | "get_character" => "get_character",
        "place" | "get_place" => "get_place",
        "text" | "get_text" => "get_text",
        "item" | "get_item" => "get_item",
        "lore" | "get_lore" => "get_lore",
        "attachment" | "get_attachment" => "get_attachment",
        "read_file" | "read_campaign_file" | "file" => "read_campaign_file",
        "all" | "omni" | "search_all" => "search_all",
        "characters" | "search_characters" => "search_characters",
        "places" | "search_places" => "search_places",
        "lore_search" | "search_lore" => "search_lore",
        "texts" | "search_texts" => "search_texts",
        "items" | "search_items" => "search_items",
        "inventory" | "search_inventory" => "search_inventory",
        "histories" | "search_histories" => "search_histories",
        "attachments" | "search_attachments" => "search_attachments",
        "events" | "history" | "search_history" | "search_events" => "search_history",
        "relations" | "search_relations" => "search_relations",
        "knowledge" | "search_knowledge" => "search_knowledge",
        other => {
            return Err(anyhow!(
                "Unknown query op '{other}'. Expected get_character, get_place, get_text, get_item, get_lore, get_attachment, read_file, search_all, search_characters, search_places, search_lore, search_texts, search_items, search_histories, search_attachments, search_events, search_relations, or search_knowledge."
            ));
        }
    };
    execute_tool_dispatch(engine, target_tool, args, allow_local_file_import)
}

pub(crate) fn execute_domain_resolve(
    engine: &CampaignEngine,
    args: Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    // Note: `CheckRequest` uses `action` for the check's narrative description, so `resolve` reads `op` (or `mode`),
    // only falling back to `action` if it matches a known sub-tool keyword!
    let explicit_op = opt_str(&args, "op").or_else(|| opt_str(&args, "mode"));
    let op = match explicit_op {
        Some(s) => s.trim().to_ascii_lowercase(),
        None => {
            let act = opt_str(&args, "action")
                .unwrap_or_default()
                .trim()
                .to_ascii_lowercase();
            if matches!(
                act.as_str(),
                "contest"
                    | "resolve_contest"
                    | "draw_table"
                    | "draw_random_table"
                    | "roll"
                    | "roll_dice"
                    | "ruleset"
                    | "upsert_ruleset_profile"
                    | "random_table"
                    | "upsert_random_table"
                    | "encounter"
                    | "manage_encounter"
            ) {
                act
            } else {
                "check".to_string()
            }
        }
    };

    if matches!(op.as_str(), "help" | "describe_op" | "schema") {
        return Ok(crate::mcp_schema::describe_domain_help(
            "resolve",
            opt_str(&args, "target_op")
                .or_else(|| opt_str(&args, "tool"))
                .as_deref(),
            opt_str(&args, "sub_action").as_deref(),
        ));
    }

    match op.as_str() {
        "check" | "resolve_check" => {
            execute_tool_dispatch(engine, "resolve_check", args, allow_local_file_import)
        }
        "contest" | "resolve_contest" => {
            execute_tool_dispatch(engine, "resolve_contest", args, allow_local_file_import)
        }
        "draw_table" | "table" | "draw_random_table" => {
            execute_tool_dispatch(engine, "draw_random_table", args, allow_local_file_import)
        }
        "roll" | "roll_dice" => {
            execute_tool_dispatch(engine, "roll_dice", args, allow_local_file_import)
        }
        "ruleset" | "upsert_ruleset" | "upsert_ruleset_profile" => {
            execute_tool_dispatch(engine, "upsert_ruleset_profile", args, allow_local_file_import)
        }
        "random_table" | "upsert_table" | "upsert_random_table" => {
            execute_tool_dispatch(engine, "upsert_random_table", args, allow_local_file_import)
        }
        "encounter" | "manage_encounter" => {
            let mapped = with_sub_action_as_action(args, None);
            execute_tool_dispatch(engine, "manage_encounter", mapped, allow_local_file_import)
        }
        other => Err(anyhow!(
            "Unknown resolve op '{other}'. Expected check, contest, draw_table, roll_dice, ruleset, random_table, or encounter."
        )),
    }
}

pub(crate) fn execute_domain_character(
    engine: &CampaignEngine,
    args: Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    let op = extract_op(&args, "get");
    if matches!(op.as_str(), "help" | "describe_op" | "schema") {
        return Ok(crate::mcp_schema::describe_domain_help(
            "character",
            opt_str(&args, "target_op")
                .or_else(|| opt_str(&args, "tool"))
                .as_deref(),
            opt_str(&args, "sub_action").as_deref(),
        ));
    }
    if matches!(op.as_str(), "sync_state" | "patch") {
        return execute_character_sync_state(engine, args, allow_local_file_import);
    }
    match op.as_str() {
        "create" | "create_character" => {
            execute_tool_dispatch(engine, "create_character", args, allow_local_file_import)
        }
        "get" | "get_character" => {
            execute_tool_dispatch(engine, "get_character", args, allow_local_file_import)
        }
        "move" | "move_character" => {
            execute_tool_dispatch(engine, "move_character", args, allow_local_file_import)
        }
        "resource" | "modify_resource" | "modify_character_resource" => execute_tool_dispatch(
            engine,
            "modify_character_resource",
            args,
            allow_local_file_import,
        ),
        "stat" | "modify_stat" | "modify_character_stat" => execute_tool_dispatch(
            engine,
            "modify_character_stat",
            args,
            allow_local_file_import,
        ),
        "status" | "set_status" | "set_character_status" => execute_tool_dispatch(
            engine,
            "set_character_status",
            args,
            allow_local_file_import,
        ),
        "emotion" | "adjust_emotion" | "adjust_character_emotion" => execute_tool_dispatch(
            engine,
            "adjust_character_emotion",
            args,
            allow_local_file_import,
        ),
        "condition" | "update_condition" | "update_character_condition" => {
            let mapped = with_sub_action_as_action(args, Some("add"));
            execute_tool_dispatch(
                engine,
                "update_character_condition",
                mapped,
                allow_local_file_import,
            )
        }
        "equipment" | "update_equipment" | "update_character_equipment" => {
            let mapped = with_sub_action_as_action(args, Some("acquire"));
            execute_tool_dispatch(
                engine,
                "update_character_equipment",
                mapped,
                allow_local_file_import,
            )
        }
        "transfer_item" => {
            execute_tool_dispatch(engine, "transfer_item", args, allow_local_file_import)
        }
        "skill" | "upsert_skill" | "upsert_character_skill" => execute_tool_dispatch(
            engine,
            "upsert_character_skill",
            args,
            allow_local_file_import,
        ),
        "technique" | "upsert_technique" | "upsert_character_technique" => {
            execute_tool_dispatch(
                engine,
                "upsert_character_technique",
                args,
                allow_local_file_import,
            )
        }
        "goal" | "update_goal" | "update_character_goal" => execute_tool_dispatch(
            engine,
            "update_character_goal",
            args,
            allow_local_file_import,
        ),
        "rest" | "rest_characters" => {
            execute_tool_dispatch(engine, "rest_characters", args, allow_local_file_import)
        }
        "profile" | "update_profile" | "update_character_profile" => execute_tool_dispatch(
            engine,
            "update_character_profile",
            args,
            allow_local_file_import,
        ),
        "pc_sheet" | "manage_player_character" => {
            let mapped = with_sub_action_as_action(args, Some("get_sheet"));
            execute_tool_dispatch(
                engine,
                "manage_player_character",
                mapped,
                allow_local_file_import,
            )
        }
        "persona" => {
            let mapped = with_sub_action_as_action(args, Some("list_personas"));
            execute_tool_dispatch(
                engine,
                "manage_player_character",
                mapped,
                allow_local_file_import,
            )
        }
        "get_sheet"
        | "update_avatar"
        | "upsert_marker"
        | "remove_marker"
        | "upsert_outfit"
        | "set_active_outfit"
        | "remove_outfit"
        | "upsert_title"
        | "toggle_title"
        | "remove_title"
        | "adjust_stat_xp"
        | "upsert_job"
        | "adjust_job_xp"
        | "remove_job"
        | "upsert_proficiency"
        | "adjust_proficiency_xp"
        | "remove_proficiency"
        | "upsert_trait"
        | "remove_trait"
        | "upsert_persona"
        | "set_active_persona"
        | "reveal_persona"
        | "list_personas"
        | "remove_persona" => {
            let mapped = with_sub_action_as_action(args, Some(&op));
            execute_tool_dispatch(
                engine,
                "manage_player_character",
                mapped,
                allow_local_file_import,
            )
        }
        "health" | "manage_health_and_downtime" => {
            let mapped = with_sub_action_as_action(args, Some("list_injuries"));
            execute_tool_dispatch(
                engine,
                "manage_health_and_downtime",
                mapped,
                allow_local_file_import,
            )
        }
        "apply_injury"
        | "treat_injury"
        | "advance_recovery"
        | "list_injuries"
        | "resolve_downtime"
        | "begin_crafting"
        | "resolve_crafting" => {
            let mapped = with_sub_action_as_action(args, Some(&op));
            execute_tool_dispatch(
                engine,
                "manage_health_and_downtime",
                mapped,
                allow_local_file_import,
            )
        }
        "routine" | "routines" => {
            let mapped = with_sub_action_as_action(args, Some("list"));
            execute_manage_routines(engine, mapped)
        }
        "upsert_routine" | "list_routines" | "delete_routine" => {
            let mut mapped = args;
            if let Some(o) = mapped.as_object_mut() {
                o.insert("op".to_string(), Value::String(op));
            }
            execute_manage_routines(engine, mapped)
        }
        other => Err(anyhow!(
            "Unknown character op '{other}'. Expected create, get, move, resource, stat, status, condition, equipment, transfer_item, skill, technique, goal, rest, profile, pc_sheet, health, or routine."
        )),
    }
}

pub(crate) fn execute_domain_progression(
    engine: &CampaignEngine,
    mut args: Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    let op = extract_op(&args, "get_character_progression");
    if matches!(op.as_str(), "help" | "describe_op" | "schema") {
        return Ok(crate::mcp_schema::describe_domain_help(
            "progression",
            opt_str(&args, "target_op")
                .or_else(|| opt_str(&args, "tool"))
                .as_deref(),
            opt_str(&args, "sub_action").as_deref(),
        ));
    }
    if op == "apply_stage_rule" {
        let cid = req_str(&args, "character_id")?;
        let tid = slugify(&req_str(&args, "track_id")?);
        let track = engine
            .db()
            .get_character_progression(&cid, &tid)?
            .ok_or_else(|| anyhow!("Track '{tid}' not enrolled on '{cid}'"))?;
        let ladder = match track.ladder_id.as_deref() {
            Some(lid) => engine.db().get_progression_ladder(lid)?,
            None => None,
        };
        let m_idx = args
            .get("major_stage_index")
            .and_then(|v| v.as_u64())
            .map(|n| n as u32)
            .unwrap_or(track.major_stage_index);
        let s_stg = args
            .get("sub_stage")
            .and_then(|v| v.as_u64())
            .map(|n| n as u32)
            .unwrap_or(track.sub_stage);
        let rule: crate::routines::StageTransitionRule = if let Some(inline) = args.get("rule") {
            serde_json::from_value(inline.clone())?
        } else {
            CampaignEngine::lookup_stage_rule(&track, ladder.as_ref(), m_idx, s_stg)
                .ok_or_else(|| anyhow!("No StageTransitionRule configured for stage {m_idx}:{s_stg} on track '{tid}'"))?
        };
        return engine.apply_stage_transition_rule(
            &cid,
            &track.name,
            &track.format_stage(),
            &rule,
            None,
        );
    }
    let normalized = match op.as_str() {
        "get_tracks" | "list_tracks" => "get_character_progression",
        other => other,
    };
    if let Some(o) = args.as_object_mut() {
        o.insert("action".to_string(), Value::String(normalized.to_string()));
    }
    execute_tool_dispatch(engine, "manage_progression", args, allow_local_file_import)
}

pub(crate) fn execute_domain_world(
    engine: &CampaignEngine,
    args: Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    let op = extract_op(&args, "advance_time");
    if matches!(op.as_str(), "help" | "describe_op" | "schema") {
        return Ok(crate::mcp_schema::describe_domain_help(
            "world",
            opt_str(&args, "target_op")
                .or_else(|| opt_str(&args, "tool"))
                .as_deref(),
            opt_str(&args, "sub_action").as_deref(),
        ));
    }
    match op.as_str() {
        "advance_time" | "time" => {
            execute_tool_dispatch(engine, "advance_time", args, allow_local_file_import)
        }
        "advance_world" | "tick_world" => {
            execute_tool_dispatch(engine, "advance_world", args, allow_local_file_import)
        }
        "create_place" => {
            execute_tool_dispatch(engine, "create_place", args, allow_local_file_import)
        }
        "get_place" => {
            execute_tool_dispatch(engine, "get_place", args, allow_local_file_import)
        }
        "update_place" => {
            let mapped = with_sub_action_as_action(args, None);
            execute_tool_dispatch(engine, "update_place", mapped, allow_local_file_import)
        }
        "weather" | "manage_weather" => {
            let mapped = with_sub_action_as_action(args, Some("get"));
            execute_tool_dispatch(engine, "manage_weather", mapped, allow_local_file_import)
        }
        "clock" | "manage_clock" => {
            let mapped = with_sub_action_as_action(args, Some("list"));
            execute_tool_dispatch(engine, "manage_clock", mapped, allow_local_file_import)
        }
        "travel" | "manage_travel_and_exploration" => {
            let mapped = with_sub_action_as_action(args, Some("calculate_route"));
            execute_tool_dispatch(
                engine,
                "manage_travel_and_exploration",
                mapped,
                allow_local_file_import,
            )
        }
        "upsert_route"
        | "calculate_route"
        | "advance_travel"
        | "explore_area"
        | "update_spatial"
        | "upsert_grid"
        | "list_grids"
        | "get_grid"
        | "set_cell"
        | "clear_cell"
        | "auto_layout_grid"
        | "draw_grid"
        | "erase_grid"
        | "render_grid"
        | "delete_grid"
        | "grid_markers"
        | "tiles" => {
            let mapped = with_sub_action_as_action(args, Some(&op));
            execute_tool_dispatch(
                engine,
                "manage_travel_and_exploration",
                mapped,
                allow_local_file_import,
            )
        }
        other => Err(anyhow!(
            "Unknown world op '{other}'. Expected advance_time, advance_world, create_place, get_place, update_place, weather, clock, travel, or the map-grid ops (upsert_grid, list_grids, get_grid, set_cell, clear_cell, auto_layout_grid, draw_grid, erase_grid, render_grid, delete_grid, grid_markers, tiles)."
        )),
    }
}

pub(crate) fn execute_domain_society(
    engine: &CampaignEngine,
    args: Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    let op = extract_op(&args, "relation");
    if matches!(op.as_str(), "help" | "describe_op" | "schema") {
        return Ok(crate::mcp_schema::describe_domain_help(
            "society",
            opt_str(&args, "target_op")
                .or_else(|| opt_str(&args, "tool"))
                .as_deref(),
            opt_str(&args, "sub_action").as_deref(),
        ));
    }
    match op.as_str() {
        "relation" | "upsert_relation" => {
            execute_tool_dispatch(engine, "upsert_relation", args, allow_local_file_import)
        }
        "remove_relation" => {
            execute_tool_dispatch(engine, "remove_relation", args, allow_local_file_import)
        }
        "adjust_bond" | "bond" => {
            execute_tool_dispatch(engine, "adjust_bond", args, allow_local_file_import)
        }
        "record_knowledge" => {
            execute_tool_dispatch(engine, "record_knowledge", args, allow_local_file_import)
        }
        "propagate_knowledge" => {
            execute_tool_dispatch(engine, "propagate_knowledge", args, allow_local_file_import)
        }
        "faction" | "manage_faction" => {
            let mapped = with_sub_action_as_action(args, Some("list"));
            execute_tool_dispatch(engine, "manage_faction", mapped, allow_local_file_import)
        }
        "law" | "manage_law_and_reputation" => {
            let mapped = with_sub_action_as_action(args, Some("get_reputation"));
            execute_tool_dispatch(
                engine,
                "manage_law_and_reputation",
                mapped,
                allow_local_file_import,
            )
        }
        "upsert_jurisdiction"
        | "check_jurisdiction"
        | "record_crime"
        | "update_warrant"
        | "modify_reputation"
        | "get_reputation" => {
            let mapped = with_sub_action_as_action(args, Some(&op));
            execute_tool_dispatch(
                engine,
                "manage_law_and_reputation",
                mapped,
                allow_local_file_import,
            )
        }
        "autonomy" | "simulate_autonomy" => {
            let mapped = with_sub_action_as_action(args, Some("list_movements"));
            execute_tool_dispatch(engine, "simulate_autonomy", mapped, allow_local_file_import)
        }
        "prepare"
        | "commit"
        | "auto_mechanical"
        | "configure_mobility"
        | "dispatch_trip"
        | "tick_movements"
        | "list_movements" => {
            let mapped = with_sub_action_as_action(args, Some(&op));
            execute_tool_dispatch(engine, "simulate_autonomy", mapped, allow_local_file_import)
        }
        other => Err(anyhow!(
            "Unknown society op '{other}'. Expected relation, remove_relation, record_knowledge, propagate_knowledge, faction, law, or autonomy."
        )),
    }
}

pub(crate) fn execute_domain_codex(
    engine: &CampaignEngine,
    args: Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    let op = extract_op(&args, "upsert_lore");
    if matches!(op.as_str(), "help" | "describe_op" | "schema") {
        return Ok(crate::mcp_schema::describe_domain_help(
            "codex",
            opt_str(&args, "target_op")
                .or_else(|| opt_str(&args, "tool"))
                .as_deref(),
            opt_str(&args, "sub_action").as_deref(),
        ));
    }
    match op.as_str() {
        "lore" | "upsert_lore" => {
            execute_tool_dispatch(engine, "upsert_lore", args, allow_local_file_import)
        }
        "text" | "upsert_text" => {
            execute_tool_dispatch(engine, "upsert_text", args, allow_local_file_import)
        }
        "record_reading" | "record_text_reading" => {
            execute_tool_dispatch(engine, "record_text_reading", args, allow_local_file_import)
        }
        "history" | "add_history" | "add_entity_history" => {
            execute_tool_dispatch(engine, "add_entity_history", args, allow_local_file_import)
        }
        "import_attachment" | "attach" => {
            execute_tool_dispatch(engine, "import_attachment", args, allow_local_file_import)
        }
        "create_reference_doc" | "reference_doc" => {
            execute_tool_dispatch(engine, "create_reference_doc", args, allow_local_file_import)
        }
        "log_event" | "log" => {
            execute_tool_dispatch(engine, "log_event", args, allow_local_file_import)
        }
        other => Err(anyhow!(
            "Unknown codex op '{other}'. Expected upsert_lore, upsert_text, record_text_reading, add_history, import_attachment, create_reference_doc, or log_event."
        )),
    }
}

pub(crate) fn execute_domain_economy(
    engine: &CampaignEngine,
    args: Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    let op = extract_op(&args, "get_balances");
    if matches!(op.as_str(), "help" | "describe_op" | "schema") {
        return Ok(crate::mcp_schema::describe_domain_help(
            "economy",
            opt_str(&args, "target_op")
                .or_else(|| opt_str(&args, "tool"))
                .as_deref(),
            opt_str(&args, "sub_action").as_deref(),
        ));
    }
    match op.as_str() {
        "upsert_item" | "catalog_item" => {
            execute_tool_dispatch(engine, "upsert_item", args, allow_local_file_import)
        }
        "tag_item" | "tag_catalog_item" => {
            execute_tool_dispatch(engine, "tag_catalog_item", args, allow_local_file_import)
        }
        "transfer_catalog_item" => {
            execute_tool_dispatch(engine, "transfer_catalog_item", args, allow_local_file_import)
        }
        "claim_discovery" | "claim" => {
            execute_tool_dispatch(engine, "claim_discovery", args, allow_local_file_import)
        }
        "encumbrance" | "check_encumbrance" => {
            let mapped = with_sub_action_as_action(args, Some("check_encumbrance"));
            execute_tool_dispatch(engine, "manage_economy", mapped, allow_local_file_import)
        }
        "transaction" | "execute_transaction" => {
            let mapped = with_sub_action_as_action(args, Some("execute_transaction"));
            execute_tool_dispatch(engine, "manage_economy", mapped, allow_local_file_import)
        }
        "set_item_weight" | "set_item_economics" => {
            let mapped = with_sub_action_as_action(args, Some("set_item_weight"));
            execute_tool_dispatch(engine, "manage_economy", mapped, allow_local_file_import)
        }
        "set_balance"
        | "get_balances"
        | "transfer_currency"
        | "upsert_market"
        | "get_market_prices"
        | "update_market_supply" => {
            let mapped = with_sub_action_as_action(args, Some(&op));
            execute_tool_dispatch(engine, "manage_economy", mapped, allow_local_file_import)
        }
        other => Err(anyhow!(
            "Unknown economy op '{other}'. Expected upsert_item, transfer_catalog_item, claim_discovery, check_encumbrance, set_balance, get_balances, transfer_currency, execute_transaction, upsert_market, get_market_prices, update_market_supply, or set_item_weight."
        )),
    }
}

pub(crate) fn execute_domain_admin(
    engine: &CampaignEngine,
    args: Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    let op = extract_op(&args, "diagnose");
    if matches!(op.as_str(), "help" | "describe_op" | "schema") {
        return Ok(crate::mcp_schema::describe_domain_help(
            "admin",
            opt_str(&args, "target_op")
                .or_else(|| opt_str(&args, "tool"))
                .as_deref(),
            opt_str(&args, "sub_action").as_deref(),
        ));
    }
    let target = match op.as_str() {
        "diagnose" | "diagnose_campaign" => "diagnose_campaign",
        "cleanup" | "cleanup_campaign" => "cleanup_campaign",
        "backup" | "backup_campaign" => "backup_campaign",
        "restore" | "restore_backup" => "restore_backup",
        "rollback" | "rollback_to_event" => "rollback_to_event",
        "compile" | "compile_docs" => "compile_docs",
        "update_meta" | "update_campaign_meta" => "update_campaign_meta",
        "reclassify" | "reclassify_entity" => "reclassify_entity",
        "rename_or_merge" | "rename_or_merge_entity" => "rename_or_merge_entity",
        "delete" | "delete_entity" => "delete_entity",
        "update_character_baseline" => "update_character_baseline",
        "update_place_baseline" => "update_place_baseline",
        "update_entity_history" => "update_entity_history",
        "update_attachment" => "update_attachment",
        other => {
            return Err(anyhow!(
                "Unknown admin op '{other}'. Expected diagnose, cleanup, backup, restore_backup, rollback, compile_docs, update_meta, reclassify, rename_or_merge, delete_entity, update_character_baseline, update_place_baseline, update_entity_history, or update_attachment."
            ));
        }
    };
    execute_tool_dispatch(engine, target, args, allow_local_file_import)
}
