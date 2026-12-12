//! Tool handlers moved verbatim from the former `mcp.rs` monolith.
use super::*;

/// Handler for the `create_character` tool (moved verbatim from the former
/// `mcp.rs` monolith dispatcher).
#[allow(unused_variables)]
pub(crate) fn tool_create_character(
    engine: &CampaignEngine,
    name: &str,
    args: &Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    {
        let baseline: CharacterBaseline = serde_json::from_value(args.clone())?;
        let proj = engine.create_character(baseline)?;
        Ok(json!({
            "doc_path": engine.docs_dir().join("characters").join(format!("{}.md", proj.baseline.id)).display().to_string(),
            "character": proj
        }))
    }
}

/// Handler for the `get_character` tool (moved verbatim from the former
/// `mcp.rs` monolith dispatcher).
#[allow(unused_variables)]
pub(crate) fn tool_get_character(
    engine: &CampaignEngine,
    name: &str,
    args: &Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    {
        let id = req_str(args, "character_id")?;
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
        let mut proj = engine.get_character(&id, as_of)?;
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
        let mut progressions = engine
            .db()
            .list_character_progressions(&proj.baseline.id)
            .unwrap_or_default();
        if !allow_secrets {
            for tr in &mut progressions {
                let cur_major = tr.major_stage_index;
                let cur_sub = tr.sub_stage;
                tr.stage_rules
                    .retain(|k, _| !stage_rule_key_is_future(k, cur_major, cur_sub));
            }
        }
        Ok(json!({
            "doc_path": engine.docs_dir().join("characters").join(format!("{}.md", proj.baseline.id)).display().to_string(),
            "total_event_count": total_event_count,
            "character": proj,
            "progression_tracks": progressions,
            "relations": rels
        }))
    }
}

/// Handler for the `move_character` tool (moved verbatim from the former
/// `mcp.rs` monolith dispatcher).
#[allow(unused_variables)]
pub(crate) fn tool_move_character(
    engine: &CampaignEngine,
    name: &str,
    args: &Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    {
        let cid = req_str(args, "character_id")?;
        let to_place = req_str(args, "to_place_id")?;
        let notes = opt_str(args, "travel_notes").unwrap_or_default();
        let (proj, ev) = engine.move_character(&cid, &to_place, &notes)?;
        let cascades = engine.cascade_after_move_character(&cid, &to_place);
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
}

/// Handler for the `modify_character_resource` tool (moved verbatim from the former
/// `mcp.rs` monolith dispatcher).
#[allow(unused_variables)]
pub(crate) fn tool_modify_character_resource(
    engine: &CampaignEngine,
    name: &str,
    args: &Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    {
        let cid = req_str(args, "character_id")?;
        let resource = req_str(args, "resource")?;
        let remove = args
            .get("remove")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let reason = opt_str(args, "reason").unwrap_or_default();
        let (proj, ev) = if remove {
            engine.remove_resource(&cid, &resource, &reason)?
        } else {
            let delta = opt_bounded_i64(
                args,
                "delta",
                -MAX_SAFE_NUMERIC_DELTA,
                MAX_SAFE_NUMERIC_DELTA,
            )?;
            let set_current = opt_bounded_i64(
                args,
                "set_current",
                -MAX_SAFE_NUMERIC_DELTA,
                MAX_SAFE_NUMERIC_DELTA,
            )?;
            let set_max = opt_bounded_i64(args, "set_max", 0, MAX_SAFE_NUMERIC_DELTA)?;
            let unit = opt_str(args, "unit");
            let recharge = opt_str(args, "recharge");
            engine.modify_resource_with_recharge(
                &cid,
                &resource,
                delta,
                set_current,
                set_max,
                unit,
                recharge,
                &reason,
            )?
        };
        Ok(json!({
            "event_seq": ev.seq,
            "summary": ev.summary,
            "resources": proj.current.resources
        }))
    }
}

/// Handler for the `modify_character_stat` tool (moved verbatim from the former
/// `mcp.rs` monolith dispatcher).
#[allow(unused_variables)]
pub(crate) fn tool_modify_character_stat(
    engine: &CampaignEngine,
    name: &str,
    args: &Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    {
        let cid = req_str(args, "character_id")?;
        let stat = req_str(args, "stat")?;
        let delta = opt_bounded_i64(
            args,
            "delta",
            -MAX_SAFE_NUMERIC_DELTA,
            MAX_SAFE_NUMERIC_DELTA,
        )?;
        let set_value = opt_bounded_i64(
            args,
            "set_value",
            -MAX_SAFE_NUMERIC_DELTA,
            MAX_SAFE_NUMERIC_DELTA,
        )?;
        let reason = opt_str(args, "reason").unwrap_or_default();
        let (proj, ev) = engine.modify_stat(&cid, &stat, delta, set_value, &reason)?;
        Ok(json!({
            "event_seq": ev.seq,
            "summary": ev.summary,
            "stats": proj.current.stats
        }))
    }
}

/// Handler for the `set_character_status` tool (moved verbatim from the former
/// `mcp.rs` monolith dispatcher).
#[allow(unused_variables)]
pub(crate) fn tool_set_character_status(
    engine: &CampaignEngine,
    name: &str,
    args: &Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    {
        let cid = req_str(args, "character_id")?;
        let alive_status = req_str(args, "alive_status")?;
        let reason = opt_str(args, "reason").unwrap_or_default();
        let (proj, ev) = engine.set_character_status(&cid, &alive_status, &reason)?;
        let cascades = engine.cascade_after_status_change(&cid, &alive_status);
        let mut out = json!({
            "event_seq": ev.seq,
            "summary": ev.summary,
            "alive_status": proj.current.alive_status
        });
        if !cascades.is_empty() {
            out["_cascades"] = json!(cascades);
        }
        Ok(out)
    }
}

/// Handler for the `update_character_condition` tool (moved verbatim from the former
/// `mcp.rs` monolith dispatcher).
#[allow(unused_variables)]
pub(crate) fn tool_update_character_condition(
    engine: &CampaignEngine,
    name: &str,
    args: &Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    {
        let cid = req_str(args, "character_id")?;
        let action = req_str(args, "action")?;
        match action.to_lowercase().as_str() {
            "add" | "upsert" => {
                let modifier = opt_bounded_i64(args, "modifier", -1000, 1000)?;
                let modifier_scopes = opt_str_vec(args, "modifier_scopes");
                let cond = StatusCondition {
                    name: req_str(args, "name")?,
                    kind: opt_str(args, "kind").unwrap_or_else(|| "condition".to_string()),
                    severity: opt_str(args, "severity").unwrap_or_default(),
                    duration: opt_str(args, "duration").unwrap_or_default(),
                    source: opt_str(args, "source").unwrap_or_default(),
                    notes: opt_str(args, "notes").unwrap_or_default(),
                    modifier,
                    modifier_scopes,
                };
                let (proj, ev) = engine.add_condition(&cid, cond)?;
                Ok(
                    json!({ "event_seq": ev.seq, "summary": ev.summary, "conditions": proj.current.conditions }),
                )
            }
            "remove" | "clear" => {
                let name = req_str(args, "name")?;
                let reason = opt_str(args, "reason").unwrap_or_default();
                let (proj, ev) = engine.remove_condition(&cid, &name, &reason)?;
                Ok(
                    json!({ "event_seq": ev.seq, "summary": ev.summary, "conditions": proj.current.conditions }),
                )
            }
            other => Err(anyhow!(
                "Unknown action '{other}'; expected 'add' or 'remove'"
            )),
        }
    }
}

/// Handler for the `update_character_equipment` tool (moved verbatim from the former
/// `mcp.rs` monolith dispatcher).
#[allow(unused_variables)]
pub(crate) fn tool_update_character_equipment(
    engine: &CampaignEngine,
    name: &str,
    args: &Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    {
        let cid = req_str(args, "character_id")?;
        let action = req_str(args, "action")?;
        let reason = opt_str(args, "reason").unwrap_or_default();
        let parse_garment_meas = || -> std::collections::BTreeMap<String, String> {
            let mut m = std::collections::BTreeMap::new();
            if let Some(obj) = args.get("garment_measurements").and_then(|v| v.as_object()) {
                for (k, v) in obj {
                    let s = v
                        .as_str()
                        .map(|x| x.trim().to_string())
                        .unwrap_or_else(|| v.to_string());
                    m.insert(k.trim().to_string(), s);
                }
            }
            m
        };
        let weight_kg = args.get("weight_kg").and_then(|v| v.as_f64());
        let base_value = args
            .get("base_value")
            .or_else(|| args.get("unit_value"))
            .and_then(|v| v.as_i64());
        let currency = opt_str(args, "currency");
        let volume_liters = args.get("volume_liters").and_then(|v| v.as_f64());
        match action.to_lowercase().as_str() {
                "acquire" | "add" => {
                    let item = Item {
                        name: req_str(args, "name").or_else(|_| req_str(args, "item_name"))?,
                        slot: opt_str(args, "slot"),
                        quantity: args.get("quantity").and_then(|v| v.as_i64()).unwrap_or(1),
                        equipped: args
                            .get("equipped")
                            .and_then(|v| v.as_bool())
                            .unwrap_or(false),
                        durability: opt_str(args, "durability"),
                        tags: opt_str_vec(args, "tags"),
                        description: opt_str(args, "description").unwrap_or_default(),
                        garment_measurements: parse_garment_meas(),
                        garment_cut: opt_str(args, "garment_cut").unwrap_or_default(),
                        garment_taper: opt_str(args, "garment_taper").unwrap_or_default(),
                    };
                    let iname = item.name.clone();
                    let (proj, ev) = engine.add_item(&cid, item, &reason)?;
                    let (cascades, enc_val) = engine.cascade_after_equipment_change(
                        &cid,
                        &iname,
                        "acquire",
                        weight_kg,
                        base_value,
                        currency.as_deref(),
                        volume_liters,
                    );
                    let fit_report = engine
                        .get_character_profile(&cid)
                        .ok()
                        .and_then(|prof| {
                            proj.current
                                .equipment
                                .iter()
                                .find(|i| i.name.eq_ignore_ascii_case(&iname))
                                .and_then(|it| crate::autonomy::evaluate_garment_fit(it, &prof.avatar))
                        });
                    let mut out = json!({
                        "event_seq": ev.seq,
                        "summary": ev.summary,
                        "fit_report": fit_report,
                        "encumbrance": enc_val,
                        "equipment": proj.current.equipment
                    });
                    if !cascades.is_empty() {
                        out["_cascades"] = json!(cascades);
                    }
                    Ok(out)
                }
                "tailor" | "resize" | "update" => {
                    let item = Item {
                        name: req_str(args, "name").or_else(|_| req_str(args, "item_name"))?,
                        slot: opt_str(args, "slot"),
                        quantity: 0,
                        equipped: args
                            .get("equipped")
                            .and_then(|v| v.as_bool())
                            .unwrap_or(false),
                        durability: opt_str(args, "durability"),
                        tags: opt_str_vec(args, "tags"),
                        description: opt_str(args, "description").unwrap_or_default(),
                        garment_measurements: parse_garment_meas(),
                        garment_cut: opt_str(args, "garment_cut").unwrap_or_default(),
                        garment_taper: opt_str(args, "garment_taper").unwrap_or_default(),
                    };
                    let iname = item.name.clone();
                    let (proj, ev) = engine.add_item(&cid, item, &reason)?;
                    let (cascades, enc_val) = engine.cascade_after_equipment_change(
                        &cid,
                        &iname,
                        "tailor",
                        weight_kg,
                        base_value,
                        currency.as_deref(),
                        volume_liters,
                    );
                    let fit_report = engine
                        .get_character_profile(&cid)
                        .ok()
                        .and_then(|prof| {
                            proj.current
                                .equipment
                                .iter()
                                .find(|i| i.name.eq_ignore_ascii_case(&iname))
                                .and_then(|it| crate::autonomy::evaluate_garment_fit(it, &prof.avatar))
                        });
                    let mut out = json!({
                        "event_seq": ev.seq,
                        "summary": ev.summary,
                        "fit_report": fit_report,
                        "encumbrance": enc_val,
                        "equipment": proj.current.equipment
                    });
                    if !cascades.is_empty() {
                        out["_cascades"] = json!(cascades);
                    }
                    Ok(out)
                }
                "remove" | "consume" => {
                    let name = req_str(args, "name").or_else(|_| req_str(args, "item_name"))?;
                    let qty = args.get("quantity").and_then(|v| v.as_i64()).unwrap_or(1);
                    let (proj, ev) = engine.remove_item(&cid, &name, qty, &reason)?;
                    let (cascades, enc_val) = engine.cascade_after_equipment_change(
                        &cid, &name, "remove", None, None, None, None,
                    );
                    let mut out = json!({
                        "event_seq": ev.seq,
                        "summary": ev.summary,
                        "encumbrance": enc_val,
                        "equipment": proj.current.equipment
                    });
                    if !cascades.is_empty() {
                        out["_cascades"] = json!(cascades);
                    }
                    Ok(out)
                }
                "equip" | "unequip" => {
                    let name = req_str(args, "name").or_else(|_| req_str(args, "item_name"))?;
                    let slot = opt_str(args, "slot");
                    let equipped = action.eq_ignore_ascii_case("equip");
                    let (proj, ev) = engine.equip_item(&cid, &name, slot, equipped)?;
                    let (cascades, enc_val) = engine.cascade_after_equipment_change(
                        &cid,
                        &name,
                        if equipped { "equip" } else { "unequip" },
                        None,
                        None,
                        None,
                        None,
                    );
                    let fit_report = if equipped {
                        engine.get_character_profile(&cid).ok().and_then(|prof| {
                            proj.current
                                .equipment
                                .iter()
                                .find(|i| i.name.eq_ignore_ascii_case(&name))
                                .and_then(|it| crate::autonomy::evaluate_garment_fit(it, &prof.avatar))
                        })
                    } else {
                        None
                    };
                    let mut out = json!({
                        "event_seq": ev.seq,
                        "summary": ev.summary,
                        "fit_report": fit_report,
                        "encumbrance": enc_val,
                        "equipment": proj.current.equipment
                    });
                    if !cascades.is_empty() {
                        out["_cascades"] = json!(cascades);
                    }
                    Ok(out)
                }
                "tag" | "set_tags" | "add_tags" | "remove_tags" => {
                    if let Some(batch) = args.get("items").and_then(|v| v.as_array()) {
                        let results = engine.with_deferred_compile(|eng| -> Result<Vec<Value>> {
                            let mut out = Vec::new();
                            for entry in batch {
                                let iname = req_str(entry, "name")
                                    .or_else(|_| req_str(entry, "item_name"))?;
                                let add_t = opt_str_vec(entry, "add_tags");
                                let rem_t = opt_str_vec(entry, "remove_tags");
                                let rep_t = entry
                                    .get("set_tags")
                                    .or_else(|| entry.get("replace_tags"))
                                    .or_else(|| entry.get("tags"))
                                    .and_then(|v| v.as_array())
                                    .map(|arr| {
                                        arr.iter()
                                            .filter_map(|x| x.as_str().map(|s| s.to_string()))
                                            .collect::<Vec<_>>()
                                    });
                                let item_reason = opt_str(entry, "reason").unwrap_or_else(|| reason.clone());
                                let (_, ev) = eng.update_item_tags(
                                    &cid,
                                    &iname,
                                    add_t,
                                    rem_t,
                                    rep_t,
                                    &item_reason,
                                )?;
                                out.push(json!({ "name": iname, "event_seq": ev.seq, "summary": ev.summary }));
                            }
                            Ok(out)
                        })?;
                        let inv = engine.search_inventory(&crate::search::InventorySearchFilter {
                            character_id: Some(cid.clone()),
                            ..Default::default()
                        })?;
                        return Ok(json!({
                            "updated_count": results.len(),
                            "results": results,
                            "tag_facets": inv.tag_facets
                        }));
                    }
                    let name = req_str(args, "name").or_else(|_| req_str(args, "item_name"))?;
                    let mut add_t = opt_str_vec(args, "add_tags");
                    let mut rem_t = opt_str_vec(args, "remove_tags");
                    let mut rep_t = args
                        .get("set_tags")
                        .or_else(|| args.get("replace_tags"))
                        .and_then(|v| v.as_array())
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|x| x.as_str().map(|s| s.to_string()))
                                .collect::<Vec<_>>()
                        });
                    if rep_t.is_none() && add_t.is_empty() && rem_t.is_empty() {
                        let plain_tags = opt_str_vec(args, "tags");
                        match action.to_lowercase().as_str() {
                            "add_tags" => add_t = plain_tags,
                            "remove_tags" => rem_t = plain_tags,
                            _ => rep_t = Some(plain_tags),
                        }
                    }
                    let (proj, ev) = engine.update_item_tags(&cid, &name, add_t, rem_t, rep_t, &reason)?;
                    let inv = engine.search_inventory(&crate::search::InventorySearchFilter {
                        character_id: Some(cid.clone()),
                        ..Default::default()
                    })?;
                    Ok(json!({
                        "event_seq": ev.seq,
                        "summary": ev.summary,
                        "tag_facets": inv.tag_facets,
                        "equipment": proj.current.equipment
                    }))
                }
                "auto_tag" => engine.auto_tag_character_inventory(&cid, &reason),
                "search" | "list" | "filter" => {
                    let mut filter: crate::search::InventorySearchFilter =
                        serde_json::from_value(args.clone()).unwrap_or_default();
                    filter.character_id = Some(cid);
                    let res = engine.search_inventory(&filter)?;
                    Ok(serde_json::to_value(res)?)
                }
                other => Err(anyhow!(
                    "Unknown equipment action '{other}'; expected 'acquire', 'tailor', 'update', 'remove', 'equip', 'unequip', 'tag', 'auto_tag', or 'search'"
                )),
            }
    }
}

/// Handler for the `upsert_character_skill` tool (moved verbatim from the former
/// `mcp.rs` monolith dispatcher).
#[allow(unused_variables)]
pub(crate) fn tool_upsert_character_skill(
    engine: &CampaignEngine,
    name: &str,
    args: &Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    {
        let cid = req_str(args, "character_id")?;
        let name = req_str(args, "name")?;
        let reason = opt_str(args, "reason").unwrap_or_default();
        let sub_act = opt_str(args, "sub_action")
            .or_else(|| opt_str(args, "action"))
            .unwrap_or_default()
            .to_ascii_lowercase();
        if args
            .get("remove")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
            || matches!(sub_act.as_str(), "remove" | "delete")
        {
            let (proj, ev) = engine.remove_skill(&cid, &name, &reason)?;
            return Ok(json!({
                "event_seq": ev.seq,
                "summary": ev.summary,
                "removed": name,
                "skills": proj.current.skills
            }));
        }
        let profile_opt = opt_str(args, "profile");
        let recalc_rank = args
            .get("recalc_rank")
            .and_then(|v| v.as_bool())
            .unwrap_or(true);

        if args
            .get("reset_xp")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
        {
            let (res, _) = engine.adjust_skill_xp(
                &cid,
                &name,
                None,
                Some(0),
                recalc_rank,
                profile_opt.as_deref(),
                if reason.is_empty() {
                    "Skill XP reset to 0"
                } else {
                    &reason
                },
            )?;
            return Ok(res);
        }
        if let Some(set_xp) = args.get("set_xp").and_then(|v| v.as_u64()) {
            let (res, _) = engine.adjust_skill_xp(
                &cid,
                &name,
                None,
                Some(set_xp),
                recalc_rank,
                profile_opt.as_deref(),
                &reason,
            )?;
            return Ok(res);
        }
        if let Some(delta_xp) = args
            .get("add_xp")
            .or_else(|| args.get("delta_xp"))
            .and_then(|v| v.as_i64())
        {
            if delta_xp > 0 {
                let (prog, ev) = engine.grant_skill_xp(
                    &cid,
                    &name,
                    delta_xp as u64,
                    profile_opt.as_deref(),
                    &reason,
                )?;
                let proj = engine.get_character(&cid, None)?;
                let mut cascades: Vec<String> = Vec::new();
                if prog.leveled_up {
                    if let Some(tech) = proj
                        .current
                        .techniques
                        .iter()
                        .find(|t| t.name.eq_ignore_ascii_case(&name))
                    {
                        if !tech
                            .mastery
                            .to_ascii_lowercase()
                            .contains(&prog.new_rank.to_ascii_lowercase())
                        {
                            cascades.push(format!(
                                "Technique drift: '{}' ranked up to '{}' ({} XP) — update matching technique mastery via character(op='technique', character_id='{}', name='{}')",
                                name, prog.new_rank, prog.total_xp, cid, tech.name
                            ));
                        }
                    }
                }
                let mut out = json!({
                    "event_seq": ev.seq,
                    "summary": ev.summary,
                    "progression": prog,
                    "skills": proj.current.skills
                });
                if !cascades.is_empty() {
                    out["_cascades"] = json!(cascades);
                }
                return Ok(out);
            } else if delta_xp < 0 {
                let (res, _) = engine.adjust_skill_xp(
                    &cid,
                    &name,
                    Some(delta_xp),
                    None,
                    recalc_rank,
                    profile_opt.as_deref(),
                    &reason,
                )?;
                return Ok(res);
            }
        }
        let existing_skill = engine.get_character(&cid, None).ok().and_then(|p| {
            p.current
                .skills
                .into_iter()
                .find(|s| s.name.eq_ignore_ascii_case(&name))
        });
        let skill = Skill {
            name,
            rank: opt_str(args, "rank")
                .or_else(|| existing_skill.as_ref().map(|s| s.rank.clone()))
                .unwrap_or_else(|| "Novice".to_string()),
            category: opt_str(args, "category")
                .or_else(|| existing_skill.as_ref().map(|s| s.category.clone()))
                .unwrap_or_default(),
            modifier: opt_str(args, "modifier")
                .or_else(|| existing_skill.as_ref().and_then(|s| s.modifier.clone())),
            description: opt_str(args, "description")
                .or_else(|| existing_skill.as_ref().map(|s| s.description.clone()))
                .unwrap_or_default(),
            governing_stat: opt_str(args, "governing_stat").or_else(|| {
                existing_skill
                    .as_ref()
                    .and_then(|s| s.governing_stat.clone())
            }),
            xp: args
                .get("xp")
                .and_then(|v| v.as_u64())
                .or_else(|| existing_skill.as_ref().map(|s| s.xp))
                .unwrap_or(0),
            proficiency_tier: opt_str(args, "proficiency_tier").or_else(|| {
                existing_skill
                    .as_ref()
                    .and_then(|s| s.proficiency_tier.clone())
            }),
        };
        let (proj, ev) = engine.upsert_skill(&cid, skill, &reason)?;
        Ok(json!({ "event_seq": ev.seq, "summary": ev.summary, "skills": proj.current.skills }))
    }
}

/// Handler for the `upsert_character_technique` tool (moved verbatim from the former
/// `mcp.rs` monolith dispatcher).
#[allow(unused_variables)]
pub(crate) fn tool_upsert_character_technique(
    engine: &CampaignEngine,
    name: &str,
    args: &Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    {
        let cid = req_str(args, "character_id")?;
        let name = req_str(args, "name")?;
        let reason = opt_str(args, "reason").unwrap_or_default();
        let sub_act = opt_str(args, "sub_action")
            .or_else(|| opt_str(args, "action"))
            .unwrap_or_default()
            .to_ascii_lowercase();
        if args
            .get("remove")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
            || matches!(sub_act.as_str(), "remove" | "delete")
        {
            let (proj, ev) = engine.remove_technique(&cid, &name, &reason)?;
            return Ok(json!({
                "event_seq": ev.seq,
                "summary": ev.summary,
                "removed": name,
                "techniques": proj.current.techniques
            }));
        }
        let existing_tech = engine.get_character(&cid, None).ok().and_then(|p| {
            p.current
                .techniques
                .into_iter()
                .find(|t| t.name.eq_ignore_ascii_case(&name))
        });
        let source_text_id = match args.get("source_text_id") {
            Some(v) if v.is_null() => None,
            Some(v) => v
                .as_str()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty()),
            None => existing_tech
                .as_ref()
                .and_then(|t| t.source_text_id.clone()),
        };
        let source_item_id = match args.get("source_item_id") {
            Some(v) if v.is_null() => None,
            Some(v) => v
                .as_str()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty()),
            None => existing_tech
                .as_ref()
                .and_then(|t| t.source_item_id.clone()),
        };
        let progression_track_id = match args.get("progression_track_id") {
            Some(v) if v.is_null() => None,
            Some(v) => v
                .as_str()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty()),
            None => existing_tech
                .as_ref()
                .and_then(|t| t.progression_track_id.clone()),
        };
        let manual_title = if args.get("manual_title").is_some() {
            opt_str(args, "manual_title").unwrap_or_default()
        } else if args.get("source_text_id").is_some() || args.get("source_item_id").is_some() {
            String::new()
        } else {
            existing_tech
                .as_ref()
                .map(|t| t.manual_title.clone())
                .unwrap_or_default()
        };
        let cost_resource = match args.get("cost_resource") {
            Some(v) if v.is_null() => None,
            Some(v) => v
                .as_str()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty()),
            None => existing_tech.as_ref().and_then(|t| t.cost_resource.clone()),
        };
        let cost_amount = match args.get("cost_amount") {
            Some(v) if v.is_null() => None,
            Some(_) => opt_bounded_i64(args, "cost_amount", 0, MAX_SAFE_NUMERIC_DELTA)?,
            None => existing_tech.as_ref().and_then(|t| t.cost_amount),
        };
        let cooldown_hours = match args.get("cooldown_hours") {
            Some(v) if v.is_null() => None,
            Some(v) => Some(
                v.as_u64()
                    .ok_or_else(|| anyhow!("Parameter 'cooldown_hours' must be a non-negative integer."))?,
            ),
            None => existing_tech.as_ref().and_then(|t| t.cooldown_hours),
        };
        let cooldown_rounds = match args.get("cooldown_rounds") {
            Some(v) if v.is_null() => None,
            Some(v) => {
                let n = v.as_u64().ok_or_else(|| {
                    anyhow!("Parameter 'cooldown_rounds' must be a non-negative integer.")
                })?;
                Some(n.min(u32::MAX as u64) as u32)
            }
            None => existing_tech.as_ref().and_then(|t| t.cooldown_rounds),
        };
        let tech = Technique {
            name,
            tier: opt_str(args, "tier")
                .or_else(|| existing_tech.as_ref().map(|t| t.tier.clone()))
                .unwrap_or_default(),
            cost: opt_str(args, "cost")
                .or_else(|| existing_tech.as_ref().map(|t| t.cost.clone()))
                .unwrap_or_default(),
            cooldown: opt_str(args, "cooldown")
                .or_else(|| existing_tech.as_ref().map(|t| t.cooldown.clone()))
                .unwrap_or_default(),
            mastery: opt_str(args, "mastery")
                .or_else(|| existing_tech.as_ref().map(|t| t.mastery.clone()))
                .unwrap_or_default(),
            effect: opt_str(args, "effect")
                .or_else(|| existing_tech.as_ref().map(|t| t.effect.clone()))
                .unwrap_or_default(),
            description: opt_str(args, "description")
                .or_else(|| existing_tech.as_ref().map(|t| t.description.clone()))
                .unwrap_or_default(),
            cost_resource,
            cost_amount,
            cooldown_hours,
            cooldown_rounds,
            last_used_world_hours: existing_tech
                .as_ref()
                .and_then(|t| t.last_used_world_hours),
            last_used_encounter_round: existing_tech
                .as_ref()
                .and_then(|t| t.last_used_encounter_round.clone()),
            source_text_id,
            source_item_id,
            progression_track_id,
            manual_title,
            manual_notes: opt_str(args, "manual_notes")
                .or_else(|| existing_tech.as_ref().map(|t| t.manual_notes.clone()))
                .unwrap_or_default(),
        };
        let (proj, ev) = engine.upsert_technique(&cid, tech, &reason)?;
        Ok(
            json!({ "event_seq": ev.seq, "summary": ev.summary, "techniques": proj.current.techniques }),
        )
    }
}

/// Handler for the `update_character_goal` tool (moved verbatim from the former
/// `mcp.rs` monolith dispatcher).
#[allow(unused_variables)]
pub(crate) fn tool_update_character_goal(
    engine: &CampaignEngine,
    name: &str,
    args: &Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    {
        let cid = req_str(args, "character_id")?;
        let goal = req_str(args, "goal")?;
        let completed = args
            .get("completed")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let (proj, ev) = engine.update_goal(&cid, &goal, completed)?;
        Ok(json!({
            "event_seq": ev.seq,
            "summary": ev.summary,
            "active_goals": proj.current.active_goals,
            "completed_goals": proj.current.completed_goals
        }))
    }
}

/// Handler for the `update_character_baseline` tool (moved verbatim from the former
/// `mcp.rs` monolith dispatcher).
#[allow(unused_variables)]
pub(crate) fn tool_update_character_baseline(
    engine: &CampaignEngine,
    name: &str,
    args: &Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    {
        let req: UpdateCharacterBaselineRequest = serde_json::from_value(args.clone())?;
        let (saved, ev) = update_character_baseline(engine, req)?;
        Ok(json!({
            "event_seq": ev.seq,
            "summary": ev.summary,
            "baseline": saved
        }))
    }
}

/// Handler for the `search_characters` tool (moved verbatim from the former
/// `mcp.rs` monolith dispatcher).
#[allow(unused_variables)]
pub(crate) fn tool_search_characters(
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
        let filter: CharacterSearchFilter = serde_json::from_value(args.clone())?;
        let matches = engine.search_characters_by(&filter)?;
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
                .map(|mut cp| {
                    if cp.event_log.len() > ev_cap {
                        let start = cp.event_log.len() - ev_cap;
                        cp.event_log.drain(0..start);
                    }
                    cp
                })
                .collect();
            Ok(json!({
                "count": slim.len(),
                "total_matches": total,
                "truncated": total > slim.len(),
                "recent_events_per_character": ev_cap,
                "characters": slim
            }))
        } else {
            let hits: Vec<_> = matches.into_iter().map(character_to_hit).collect();
            Ok(json!({ "count": hits.len(), "characters": hits }))
        }
    }
}

/// Handler for the `transfer_item` tool (moved verbatim from the former
/// `mcp.rs` monolith dispatcher).
#[allow(unused_variables)]
pub(crate) fn tool_transfer_item(
    engine: &CampaignEngine,
    name: &str,
    args: &Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    {
        let from_id = req_str(args, "from_character_id")?;
        let to_id = req_str(args, "to_character_id")?;
        let item_name = req_str(args, "item_name")?;
        let quantity = args.get("quantity").and_then(|v| v.as_i64()).unwrap_or(1);
        let reason = opt_str(args, "reason").unwrap_or_default();
        let (ev_rem, ev_add) =
            engine.transfer_item(&from_id, &to_id, &item_name, quantity, &reason)?;
        let cascades = engine.cascade_after_item_transfer(&from_id, &to_id, &item_name);
        let mut out = json!({
            "removed_event_seq": ev_rem.seq,
            "added_event_seq": ev_add.seq,
            "summary": format!("{} | {}", ev_rem.summary, ev_add.summary)
        });
        if !cascades.is_empty() {
            out["_cascades"] = json!(cascades);
        }
        Ok(out)
    }
}

/// Handler for the `rest_characters` tool (moved verbatim from the former
/// `mcp.rs` monolith dispatcher).
#[allow(unused_variables)]
pub(crate) fn tool_rest_characters(
    engine: &CampaignEngine,
    name: &str,
    args: &Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    {
        let char_ids = opt_str_vec(args, "character_ids");
        if char_ids.is_empty() {
            return Err(anyhow!(
                "'character_ids' must contain at least one character"
            ));
        }
        let rest_type = opt_str(args, "rest_type").unwrap_or_else(|| "long".to_string());
        let advance_minutes = args.get("advance_minutes").and_then(|v| v.as_u64());
        let restore_percent = args
            .get("restore_percent")
            .and_then(|v| v.as_u64())
            .unwrap_or_else(|| {
                if rest_type.eq_ignore_ascii_case("short") {
                    50
                } else {
                    100
                }
            }) as u8;
        let resources_filter = opt_str_vec(args, "resources");
        let clear_conditions = opt_str_vec(args, "clear_conditions");
        let notes = opt_str(args, "notes").unwrap_or_default();
        let summaries = engine.rest_characters(
            &char_ids,
            &rest_type,
            advance_minutes,
            restore_percent,
            &resources_filter,
            &clear_conditions,
            &notes,
        )?;
        Ok(json!({ "rest_type": rest_type, "applied_changes": summaries }))
    }
}

/// Handler for the `update_character_profile` tool (moved verbatim from the former
/// `mcp.rs` monolith dispatcher).
#[allow(unused_variables)]
pub(crate) fn tool_update_character_profile(
    engine: &CampaignEngine,
    name: &str,
    args: &Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    {
        let cid = req_str(args, "character_id")?;
        if args
            .get("get_only")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
        {
            let prof = engine.get_character_profile(&cid)?;
            return Ok(serde_json::to_value(prof)?);
        }
        let (prof, ev) = engine.update_character_profile(&cid, args.clone())?;
        Ok(json!({
            "event_seq": ev.seq,
            "summary": ev.summary,
            "profile": prof
        }))
    }
}

/// Handler for the `manage_player_character` tool (moved verbatim from the former
/// `mcp.rs` monolith dispatcher).
#[allow(unused_variables)]
pub(crate) fn tool_manage_player_character(
    engine: &CampaignEngine,
    name: &str,
    args: &Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    {
        let action = req_str(args, "action")?;
        let cid = opt_str(args, "character_id");
        let mut res = engine.manage_player_character_action(cid.as_deref(), &action, args)?;
        let act_l = action.trim().to_ascii_lowercase();
        let resolved_cid = res
            .get("character_id")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
            .or(cid);
        if let Some(ref target_cid) = resolved_cid {
            if act_l == "update_avatar" {
                let (cascades, fit_reports) = engine.cascade_after_avatar_update(target_cid);
                if let Some(obj) = res.as_object_mut() {
                    if !fit_reports.is_empty() {
                        obj.insert("garment_fit_reports".to_string(), json!(fit_reports));
                    }
                    if !cascades.is_empty() {
                        obj.insert("_cascades".to_string(), json!(cascades));
                    }
                }
            } else if act_l == "set_active_outfit" {
                let sync_eq = args
                    .get("sync_equipment")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(true);
                if let Some(oid) = res
                    .get("active_outfit")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string())
                {
                    let (cascades, fit_reports) =
                        engine.cascade_after_outfit_change(target_cid, &oid, sync_eq);
                    if let Some(obj) = res.as_object_mut() {
                        if !fit_reports.is_empty() {
                            obj.insert("garment_fit_reports".to_string(), json!(fit_reports));
                        }
                        if !cascades.is_empty() {
                            obj.insert("_cascades".to_string(), json!(cascades));
                        }
                    }
                }
            }
        }
        Ok(res)
    }
}
