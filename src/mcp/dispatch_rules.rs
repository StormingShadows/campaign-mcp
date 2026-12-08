//! Tool handlers moved verbatim from the former `mcp.rs` monolith.
use super::*;

/// Handler for the `upsert_ruleset_profile` tool (moved verbatim from the former
/// `mcp.rs` monolith dispatcher).
#[allow(unused_variables)]
pub(crate) fn tool_upsert_ruleset_profile(
    engine: &CampaignEngine,
    name: &str,
    args: &Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    {
        if args.get("list").and_then(|v| v.as_bool()).unwrap_or(false) {
            let profiles = engine.list_ruleset_profiles()?;
            return Ok(json!({
                "count": profiles.len(),
                "default_fallback": RulesetProfile::default(),
                "profiles": profiles
            }));
        }
        let mut profile: RulesetProfile = if let Some(preset) = opt_str(args, "preset") {
            let custom_id = opt_str(args, "id");
            let mut p = RulesetProfile::from_preset(&preset, custom_id.as_deref())?;
            if let Some(n) = opt_str(args, "name") {
                p.name = n;
            }
            if let Some(d) = opt_str(args, "description") {
                p.description = d;
            }
            if let Some(m) = opt_str(args, "stat_modifier_mode") {
                p.stat_modifier_mode = m;
            }
            if let Some(axp) = args.get("auto_skill_xp").and_then(|v| v.as_bool()) {
                p.auto_skill_xp = axp;
            }
            if let Some(ct) = opt_str(args, "critical_effect_table") {
                p.critical_effect_table = Some(ct);
            }
            if let Some(ft) = opt_str(args, "fumble_effect_table") {
                p.fumble_effect_table = Some(ft);
            }
            if let Some(ff) = opt_str(args, "fail_forward_table") {
                p.fail_forward_table = Some(ff);
            }
            if let Some(extra_skills) = args.get("skill_table").and_then(|v| {
                serde_json::from_value::<
                    std::collections::BTreeMap<String, crate::mechanics::SkillDefinition>,
                >(v.clone())
                .ok()
            }) {
                for (k, v) in extra_skills {
                    p.skill_table.insert(slugify(&k), v);
                }
            }
            if let Some(extra_dc) = args.get("dc_rubric").and_then(|v| {
                serde_json::from_value::<std::collections::BTreeMap<String, i64>>(v.clone()).ok()
            }) {
                for (k, v) in extra_dc {
                    p.dc_rubric.insert(k.to_lowercase(), v);
                }
            }
            if let Some(extra_ranks) = args.get("rank_bonuses").and_then(|v| {
                serde_json::from_value::<std::collections::BTreeMap<String, i64>>(v.clone()).ok()
            }) {
                for (k, v) in extra_ranks {
                    p.rank_bonuses.insert(k.to_lowercase(), v);
                }
            }
            p
        } else {
            serde_json::from_value(args.clone())?
        };
        if profile.id.trim().is_empty() {
            profile.id = slugify(&profile.name);
        }
        let (saved, ev) = engine.upsert_ruleset_profile(profile)?;
        Ok(json!({
            "event_seq": ev.seq,
            "summary": ev.summary,
            "profile": saved
        }))
    }
}

/// Handler for the `resolve_check` tool (moved verbatim from the former
/// `mcp.rs` monolith dispatcher).
#[allow(unused_variables)]
pub(crate) fn tool_resolve_check(
    engine: &CampaignEngine,
    name: &str,
    args: &Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    {
        let dc_tier = opt_str(args, "dc_tier");
        let explicit_dc = args.get("difficulty").and_then(|v| v.as_i64());
        if explicit_dc.is_none() && dc_tier.is_none() {
            return Err(anyhow!(
                    "Provide either integer 'difficulty' OR grounded 'dc_tier' (trivial, easy, moderate, hard, very_hard, nearly_impossible)."
                ));
        }
        let dc_factors: Vec<DcFactorInput> = args
            .get("dc_factors")
            .map(|v| serde_json::from_value(v.clone()))
            .transpose()
            .map_err(|e| anyhow!("Invalid 'dc_factors' array: {e}"))?
            .unwrap_or_default();
        let req = CheckRequest {
            actor_id: opt_str(args, "actor_id"),
            action: req_str(args, "action")?,
            profile: opt_str(args, "profile"),
            stat: opt_str(args, "stat"),
            skill: opt_str(args, "skill"),
            technique: opt_str(args, "technique"),
            progression_track: opt_str(args, "progression_track"),
            equipment: opt_str_vec(args, "equipment"),
            difficulty: explicit_dc.unwrap_or(0),
            dc_tier,
            dc_factors,
            modifier: args.get("modifier").and_then(|v| v.as_i64()).unwrap_or(0),
            situational_modifiers: parse_modifier_sources(args.get("situational_modifiers")),
            advantage: opt_str(args, "advantage").unwrap_or_else(|| "none".to_string()),
            dice_override: opt_str(args, "dice_override"),
            auto_hydrate: args.get("auto_hydrate").and_then(|v| v.as_bool()),
            award_skill_xp: args.get("award_skill_xp").and_then(|v| v.as_bool()),
            stakes: opt_str(args, "stakes").unwrap_or_default(),
            seed: args.get("seed").and_then(|v| v.as_u64()),
            dry_run: args
                .get("dry_run")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
            strict_validation: args
                .get("strict_validation")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
            log_to_ledger: args
                .get("log_to_ledger")
                .and_then(|v| v.as_bool())
                .unwrap_or(true),
            causal_event_ids: opt_i64_vec(args, "causal_event_ids"),
            visibility: opt_str(args, "visibility").unwrap_or_else(|| "public".to_string()),
        };
        let res = engine.resolve_check(req)?;
        Ok(serde_json::to_value(res)?)
    }
}

/// Handler for the `resolve_contest` tool (moved verbatim from the former
/// `mcp.rs` monolith dispatcher).
#[allow(unused_variables)]
pub(crate) fn tool_resolve_contest(
    engine: &CampaignEngine,
    name: &str,
    args: &Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    {
        let mut participants: Vec<ContestParticipantInput> = args
            .get("participants")
            .and_then(|v| serde_json::from_value(v.clone()).ok())
            .unwrap_or_default();
        // Also support convenient shorthand `initiator` + `defender` objects
        if participants.is_empty() {
            if let Some(init_v) = args.get("initiator") {
                let mut p: ContestParticipantInput = serde_json::from_value(init_v.clone())?;
                if p.role.is_empty() {
                    p.role = "initiator".to_string();
                }
                participants.push(p);
            }
            if let Some(def_v) = args.get("defender") {
                let mut p: ContestParticipantInput = serde_json::from_value(def_v.clone())?;
                if p.role.is_empty() {
                    p.role = "defender".to_string();
                }
                participants.push(p);
            }
        }
        let req = ContestRequest {
            action: req_str(args, "action")?,
            profile: opt_str(args, "profile"),
            participants,
            tie_breaker: opt_str(args, "tie_breaker")
                .unwrap_or_else(|| "higher_modifier".to_string()),
            stakes: opt_str(args, "stakes").unwrap_or_default(),
            seed: args.get("seed").and_then(|v| v.as_u64()),
            strict_validation: args
                .get("strict_validation")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
            log_to_ledger: args
                .get("log_to_ledger")
                .and_then(|v| v.as_bool())
                .unwrap_or(true),
            causal_event_ids: opt_i64_vec(args, "causal_event_ids"),
            visibility: opt_str(args, "visibility").unwrap_or_else(|| "public".to_string()),
        };
        let res = engine.resolve_contest(req)?;
        Ok(serde_json::to_value(res)?)
    }
}

/// Handler for the `upsert_random_table` tool (moved verbatim from the former
/// `mcp.rs` monolith dispatcher).
#[allow(unused_variables)]
pub(crate) fn tool_upsert_random_table(
    engine: &CampaignEngine,
    name: &str,
    args: &Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    {
        if args.get("list").and_then(|v| v.as_bool()).unwrap_or(false) {
            let tables = engine.list_random_tables()?;
            return Ok(json!({ "count": tables.len(), "tables": tables }));
        }
        if let Some(get_id) = opt_str(args, "get_table_id") {
            let tbl = engine.get_random_table(&get_id)?;
            return Ok(serde_json::to_value(tbl)?);
        }
        let table: RandomTable = serde_json::from_value(args.clone())?;
        let (saved, ev) = engine.upsert_random_table(table)?;
        Ok(json!({
            "event_seq": ev.seq,
            "doc_path": engine.docs_dir().join("tables").join(format!("{}.md", saved.id)).display().to_string(),
            "table": saved
        }))
    }
}

/// Handler for the `draw_random_table` tool (moved verbatim from the former
/// `mcp.rs` monolith dispatcher).
#[allow(unused_variables)]
pub(crate) fn tool_draw_random_table(
    engine: &CampaignEngine,
    name: &str,
    args: &Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    {
        let ctx: DrawContext = args
            .get("context")
            .and_then(|v| serde_json::from_value(v.clone()).ok())
            .unwrap_or_default();
        let req = DrawTableRequest {
            table_id: req_str(args, "table_id")?,
            context: ctx,
            count: args.get("count").and_then(|v| v.as_u64()).unwrap_or(1) as usize,
            replacement: args
                .get("replacement")
                .and_then(|v| v.as_bool())
                .unwrap_or(true),
            deck_scope: opt_str(args, "deck_scope"),
            reset_deck: args
                .get("reset_deck")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
            seed: args.get("seed").and_then(|v| v.as_u64()),
            stage_discovery: args.get("stage_discovery").and_then(|v| v.as_bool()),
            log_to_ledger: args
                .get("log_to_ledger")
                .and_then(|v| v.as_bool())
                .unwrap_or(true),
            causal_event_ids: opt_i64_vec(args, "causal_event_ids"),
        };
        let out = engine.draw_random_table(req)?;
        Ok(serde_json::to_value(out)?)
    }
}

/// Handler for the `claim_discovery` tool (moved verbatim from the former
/// `mcp.rs` monolith dispatcher).
#[allow(unused_variables)]
pub(crate) fn tool_claim_discovery(
    engine: &CampaignEngine,
    name: &str,
    args: &Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    {
        if args
            .get("list_pending")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
        {
            let list = engine.list_staged_discoveries(opt_str(args, "status").as_deref())?;
            return Ok(json!({ "count": list.len(), "discoveries": list }));
        }
        let discovery_id = req_str(args, "discovery_id")?;
        let claimant_id = req_str(args, "claimant_id")?;
        let item_indices = args
            .get("item_indices")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|x| x.as_u64().map(|n| n as usize))
                    .collect::<Vec<_>>()
            });
        let create_catalog_items = args
            .get("create_catalog_items")
            .and_then(|v| v.as_bool())
            .unwrap_or(true);
        let notes = opt_str(args, "notes").unwrap_or_default();
        let (disc, claimed, ev) = engine.claim_discovery(
            &discovery_id,
            &claimant_id,
            item_indices,
            create_catalog_items,
            &notes,
        )?;
        Ok(json!({
            "event_seq": ev.seq,
            "summary": ev.summary,
            "claimed_items": claimed,
            "discovery": disc
        }))
    }
}

/// Handler for the `manage_encounter` tool (moved verbatim from the former
/// `mcp.rs` monolith dispatcher).
#[allow(unused_variables)]
pub(crate) fn tool_manage_encounter(
    engine: &CampaignEngine,
    name: &str,
    args: &Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    {
        let action = req_str(args, "action")?.to_lowercase();
        match action.as_str() {
                "start" => {
                    let title = req_str(args, "title")?;
                    let encounter_type =
                        opt_str(args, "encounter_type").unwrap_or_else(|| "combat".to_string());
                    let location_id = opt_str(args, "location_id");
                    let participants: Vec<EncounterParticipant> = args
                        .get("participants")
                        .and_then(|v| serde_json::from_value(v.clone()).ok())
                        .ok_or_else(|| anyhow!("Missing valid 'participants' array"))?;
                    let init_dice = opt_str(args, "initiative_dice");
                    let zones = opt_str_vec(args, "zones");
                    let env_notes = opt_str(args, "environmental_notes").unwrap_or_default();
                    let seed = args.get("seed").and_then(|v| v.as_u64());
                    let (enc, ev) = engine.start_encounter(
                        opt_str(args, "encounter_id"),
                        &title,
                        &encounter_type,
                        location_id,
                        participants,
                        init_dice.as_deref(),
                        zones,
                        &env_notes,
                        seed,
                    )?;
                    Ok(json!({
                        "event_seq": ev.seq,
                        "doc_path": engine.docs_dir().join("encounters").join(format!("{}.md", enc.id)).display().to_string(),
                        "encounter": enc
                    }))
                }
                "act" => {
                    let enc_id = req_str(args, "encounter_id")?;
                    let actor_id = req_str(args, "actor_id")?;
                    let action_type =
                        opt_str(args, "action_type").unwrap_or_else(|| "action".to_string());
                    let description = req_str(args, "description")?;
                    let target_ids = opt_str_vec(args, "target_ids");
                    let new_pos = opt_str(args, "new_position");
                    let new_range = opt_str(args, "new_range_band");
                    let res_deltas: Vec<(String, String, i64)> = args
                        .get("resource_deltas")
                        .and_then(|v| v.as_array())
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|item| {
                                    Some((
                                        item.get("character_id")?.as_str()?.to_string(),
                                        item.get("resource")?.as_str()?.to_string(),
                                        item.get("delta")?.as_i64()?,
                                    ))
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    let add_conds: Vec<(String, StatusCondition)> = args
                        .get("add_conditions")
                        .and_then(|v| v.as_array())
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|item| {
                                    let cid = item.get("character_id")?.as_str()?.to_string();
                                    let cond: StatusCondition =
                                        serde_json::from_value(item.get("condition")?.clone()).ok()?;
                                    Some((cid, cond))
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    let rem_conds: Vec<(String, String)> = args
                        .get("remove_conditions")
                        .and_then(|v| v.as_array())
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|item| {
                                    Some((
                                        item.get("character_id")?.as_str()?.to_string(),
                                        item.get("condition_name")?.as_str()?.to_string(),
                                    ))
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    let advance_turn = args
                        .get("advance_turn")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false);
                    let causal_ids = opt_i64_vec(args, "causal_event_ids");
                    let (enc, ev) = engine.resolve_encounter_action(
                        &enc_id,
                        &actor_id,
                        &action_type,
                        &description,
                        target_ids,
                        new_pos,
                        new_range,
                        res_deltas,
                        add_conds,
                        rem_conds,
                        advance_turn,
                        causal_ids,
                    )?;
                    Ok(json!({
                        "event_seq": ev.seq,
                        "summary": ev.summary,
                        "encounter": enc
                    }))
                }
                "advance_turn" => {
                    let enc_id = req_str(args, "encounter_id")?;
                    let mins = args.get("advance_world_minutes").and_then(|v| v.as_u64());
                    let (enc, next) = engine.advance_encounter_turn(&enc_id, mins)?;
                    Ok(json!({
                        "next_actor_id": next,
                        "round": enc.round,
                        "encounter": enc
                    }))
                }
                "update_participant" => {
                    let enc_id = req_str(args, "encounter_id")?;
                    let part: EncounterParticipant = args
                        .get("participant")
                        .and_then(|v| serde_json::from_value(v.clone()).ok())
                        .ok_or_else(|| anyhow!("Missing valid 'participant' object"))?;
                    let enc = engine.update_encounter_participant(&enc_id, part)?;
                    Ok(json!({ "encounter": enc }))
                }
                "get" => {
                    let enc_id = req_str(args, "encounter_id")?;
                    let enc = engine.get_encounter(&enc_id)?;
                    Ok(serde_json::to_value(enc)?)
                }
                "list" => {
                    let list = engine.list_encounters(opt_str(args, "status").as_deref())?;
                    Ok(json!({ "count": list.len(), "encounters": list }))
                }
                "morale_check" => {
                    let enc_id = req_str(args, "encounter_id")?;
                    let side = opt_str(args, "side").unwrap_or_else(|| "hostile".to_string());
                    let threshold = args.get("threshold").and_then(|v| v.as_i64());
                    let faction_id = opt_str(args, "faction_id");
                    let reason = opt_str(args, "reason").unwrap_or_default();
                    let seed = args.get("seed").and_then(|v| v.as_u64());
                    let (enc, outcome, ev) = engine.encounter_morale_check(
                        &enc_id,
                        &side,
                        threshold,
                        faction_id.as_deref(),
                        &reason,
                        seed,
                    )?;
                    Ok(json!({
                        "event_seq": ev.seq,
                        "summary": ev.summary,
                        "morale": outcome,
                        "encounter": enc
                    }))
                }
                "end" => {
                    let enc_id = req_str(args, "encounter_id")?;
                    let outcome = opt_str(args, "outcome").unwrap_or_else(|| "Resolved".to_string());
                    let aftermath = opt_str(args, "aftermath").unwrap_or_default();
                    let (enc, ev) = engine.end_encounter(&enc_id, &outcome, &aftermath)?;
                    Ok(json!({
                        "event_seq": ev.seq,
                        "summary": ev.summary,
                        "encounter": enc
                    }))
                }
                other => Err(anyhow!(
                    "Unknown manage_encounter action '{other}'. Expected: start, act, advance_turn, update_participant, morale_check, get, list, end."
                )),
            }
    }

    // ---------------------------------------------------------------------
    // Phase 2: Character Profiles, Epistemic Knowledge, Factions & Autonomy Sandbox
    // ---------------------------------------------------------------------
}
