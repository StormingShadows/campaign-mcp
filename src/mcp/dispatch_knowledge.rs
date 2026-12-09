//! Tool handlers moved verbatim from the former `mcp.rs` monolith.
use super::*;

/// Handler for the `record_knowledge` tool (moved verbatim from the former
/// `mcp.rs` monolith dispatcher).
#[allow(unused_variables)]
pub(crate) fn tool_record_knowledge(
    engine: &CampaignEngine,
    name: &str,
    args: &Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    {
        let claim = KnowledgeClaim {
            id: opt_str(args, "claim_id")
                .or_else(|| opt_str(args, "id"))
                .unwrap_or_default(),
            subject: req_str(args, "subject")?,
            claim: req_str(args, "claim")?,
            truth_status: opt_str(args, "truth_status").unwrap_or_else(|| "true".to_string()),
            visibility: opt_str(args, "visibility").unwrap_or_else(|| "restricted".to_string()),
            origin_source: opt_str(args, "source")
                .or_else(|| opt_str(args, "origin_source"))
                .unwrap_or_default(),
            source_event_id: args.get("source_event_id").and_then(|v| v.as_i64()),
            superseded_by_id: None,
            tags: opt_str_vec(args, "tags"),
            related_ids: opt_str_vec(args, "related_ids"),
            created_at_world_time: String::new(),
            updated_at_world_time: String::new(),
        };

        let mut beliefs: Vec<ActorBelief> = args
            .get("beliefs")
            .and_then(|v| serde_json::from_value(v.clone()).ok())
            .unwrap_or_default();

        // Convenient shorthand: known_by + belief/stance + confidence + perceived_claim
        let default_stance = opt_str(args, "stance")
            .or_else(|| opt_str(args, "belief"))
            .unwrap_or_else(|| "observed".to_string());
        let default_conf = args
            .get("confidence")
            .and_then(|v| v.as_u64())
            .unwrap_or(80)
            .min(100) as u8;
        let default_perceived = opt_str(args, "perceived_claim").unwrap_or_default();
        let default_source = opt_str(args, "source").unwrap_or_default();
        let default_concealing = args
            .get("concealing")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        for actor in opt_str_vec(args, "known_by") {
            if !beliefs
                .iter()
                .any(|b| slugify(&b.actor_id) == slugify(&actor))
            {
                beliefs.push(ActorBelief {
                    claim_id: String::new(),
                    actor_id: actor,
                    stance: default_stance.clone(),
                    confidence: default_conf,
                    perceived_claim: default_perceived.clone(),
                    source: default_source.clone(),
                    source_trustworthy: args.get("source_trustworthy").and_then(|v| v.as_bool()),
                    concealing: default_concealing,
                    outdated: false,
                    learned_at_world_time: opt_str(args, "learned_at").unwrap_or_default(),
                    notes: opt_str(args, "notes").unwrap_or_default(),
                });
            }
        }
        for actor in opt_str_vec(args, "disbelieved_by") {
            beliefs.push(ActorBelief {
                claim_id: String::new(),
                actor_id: actor,
                stance: "disbelieved".to_string(),
                confidence: 10,
                perceived_claim: default_perceived.clone(),
                source: default_source.clone(),
                source_trustworthy: Some(false),
                concealing: false,
                outdated: false,
                learned_at_world_time: opt_str(args, "learned_at").unwrap_or_default(),
                notes: opt_str(args, "notes").unwrap_or_default(),
            });
        }

        let supersedes = opt_str(args, "supersedes_claim_id");
        let causal = opt_i64_vec(args, "causal_event_ids");
        let (view, ev) = engine.record_knowledge(claim, beliefs, supersedes, causal)?;
        Ok(json!({
            "event_seq": ev.seq,
            "summary": ev.summary,
            "knowledge": view
        }))
    }
}

/// Handler for the `propagate_knowledge` tool (moved verbatim from the former
/// `mcp.rs` monolith dispatcher).
#[allow(unused_variables)]
pub(crate) fn tool_propagate_knowledge(
    engine: &CampaignEngine,
    name: &str,
    args: &Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    {
        let claim_id = req_str(args, "claim_id")?;
        let from_actor = opt_str(args, "from_actor_id");
        let to_actors = opt_str_vec(args, "to_actor_ids");
        let stance = opt_str(args, "stance");
        let decay = args
            .get("confidence_decay")
            .and_then(|v| v.as_u64())
            .unwrap_or(15)
            .min(95) as u8;
        let distorted = opt_str(args, "distorted_claim");
        let deceptive = args
            .get("deceptive")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let notes = opt_str(args, "notes").unwrap_or_default();
        let (beliefs, ev) = engine.propagate_knowledge(
            &claim_id, from_actor, to_actors, stance, decay, distorted, deceptive, &notes,
        )?;
        Ok(json!({
            "event_seq": ev.seq,
            "summary": ev.summary,
            "propagated_beliefs": beliefs
        }))
    }
}

/// Handler for the `search_knowledge` tool (moved verbatim from the former
/// `mcp.rs` monolith dispatcher).
#[allow(unused_variables)]
pub(crate) fn tool_search_knowledge(
    engine: &CampaignEngine,
    name: &str,
    args: &Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    {
        let allow_secrets = allow_gm_secrets(args);
        let filter: KnowledgeSearchFilter = serde_json::from_value(args.clone())?;
        let mut records = engine.search_knowledge(&filter)?;
        if !allow_secrets {
            redact_knowledge_for_player(&mut records);
        }
        Ok(json!({ "count": records.len(), "records": records }))
    }
}

/// Handler for the `manage_faction` tool (moved verbatim from the former
/// `mcp.rs` monolith dispatcher).
#[allow(unused_variables)]
pub(crate) fn tool_manage_faction(
    engine: &CampaignEngine,
    name: &str,
    args: &Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    {
        let action = req_str(args, "action")?.to_lowercase();
        match action.as_str() {
                "create" | "update" | "upsert" => {
                    let notes = opt_str(args, "reason").unwrap_or_default();
                    let faction: FactionRecord = serde_json::from_value(args.clone())?;
                    let (saved, ev) = engine.upsert_faction(faction, &notes)?;
                    Ok(json!({
                        "event_seq": ev.seq,
                        "doc_path": engine.docs_dir().join("factions").join(format!("{}.md", saved.id)).display().to_string(),
                        "faction": saved
                    }))
                }
                "get" => {
                    let allow_secrets = allow_gm_secrets(args);
                    let fid = req_str(args, "faction_id")
                        .or_else(|_| req_str(args, "id"))?;
                    let mut fac = engine.get_faction(&fid)?;
                    let mut rels = engine.db().list_relations_for_entity(&fac.id)?;
                    let mut histories = engine.db().list_histories_for_entity(&fac.id)?;
                    let mut events = engine.db().list_events_for_entity(&fac.id)?;
                    if !allow_secrets {
                        fac.notes.clear();
                        fac.active_schemes.clear();
                        fac.internal_conflicts.clear();
                        redact_relations_for_player(&mut rels);
                        redact_histories_for_player(&mut histories);
                        redact_events_for_player(&mut events);
                    }
                    Ok(json!({
                        "doc_path": engine.docs_dir().join("factions").join(format!("{}.md", fac.id)).display().to_string(),
                        "faction": fac,
                        "relations": rels,
                        "histories": histories,
                        "event_log": events
                    }))
                }
                "list" => {
                    let allow_secrets = allow_gm_secrets(args);
                    let mut list = engine.list_factions()?;
                    if !allow_secrets {
                        for f in &mut list {
                            f.notes.clear();
                            f.active_schemes.clear();
                            f.internal_conflicts.clear();
                        }
                    }
                    Ok(json!({ "count": list.len(), "factions": list }))
                }
                "add_member" => {
                    let fid = req_str(args, "faction_id")?;
                    let member = FactionMember {
                        character_id: req_str(args, "character_id")?,
                        rank: opt_str(args, "rank").unwrap_or_else(|| "Member".to_string()),
                        role: opt_str(args, "role").unwrap_or_default(),
                        loyalty_note: opt_str(args, "loyalty_note").unwrap_or_default(),
                    };
                    let (fac, ev) = engine.add_faction_member(&fid, member)?;
                    Ok(json!({ "event_seq": ev.seq, "faction": fac }))
                }
                "remove_member" => {
                    let fid = req_str(args, "faction_id")?;
                    let cid = req_str(args, "character_id")?;
                    let reason = opt_str(args, "reason").unwrap_or_default();
                    let (fac, ev) = engine.remove_faction_member(&fid, &cid, &reason)?;
                    Ok(json!({ "event_seq": ev.seq, "faction": fac }))
                }
                "modify_resource" => {
                    let fid = req_str(args, "faction_id")?;
                    let res = req_str(args, "resource")?;
                    let delta = args
                        .get("delta")
                        .and_then(|v| v.as_i64())
                        .ok_or_else(|| anyhow!("Missing integer 'delta'"))?;
                    let allow_debt = args
                        .get("allow_debt")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false);
                    let reason = opt_str(args, "reason").unwrap_or_default();
                    let (fac, ev) =
                        engine.modify_faction_resource(&fid, &res, delta, allow_debt, &reason)?;
                    Ok(json!({ "event_seq": ev.seq, "faction": fac }))
                }
                "promote_from_lore" => {
                    let lore_id = req_str(args, "lore_id")?;
                    let ftype = opt_str(args, "faction_type");
                    let tier = opt_str(args, "capacity_tier");
                    let remove_old = args
                        .get("remove_old_lore")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false);
                    let (fac, ev) =
                        engine.promote_lore_to_faction(&lore_id, ftype, tier, remove_old)?;
                    Ok(json!({ "event_seq": ev.seq, "faction": fac }))
                }
                other => Err(anyhow!(
                    "Unknown manage_faction action '{other}'. Expected: create, update, get, list, add_member, remove_member, modify_resource, promote_from_lore."
                )),
            }
    }
}
