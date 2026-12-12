//! `engine::worldsim_glue` — moved verbatim from the former `engine.rs` monolith.
use super::*;

impl CampaignEngine {
    /// Bounded-scope world advancement orchestrator: advances clock, regional weather, injury recovery,
    /// market production/consumption drift, routine faction upkeep, prominent NPC business/networking travel,
    /// and optional leak-proof autonomy dossiers!
    #[allow(clippy::too_many_arguments)]
    pub fn advance_world(
        &self,
        duration_hours: u64,
        place_ids: &[String],
        faction_ids: &[String],
        character_ids: &[String],
        tick_weather: bool,
        tick_recovery: bool,
        tick_markets: bool,
        tick_upkeep: bool,
        prepare_dossiers: bool,
        tick_npc_movements: bool,
        seed: Option<u64>,
    ) -> Result<serde_json::Value> {
        use rand::Rng;
        if duration_hours == 0 {
            bail!("advance_world requires duration_hours > 0");
        }
        self.with_deferred_compile(|_| {
            let base_seed = seed.unwrap_or_else(|| rand::thread_rng().gen::<u64>());
            // Whole-day billing semantics: partial-day spans round up via ceil(hours / 24)
            // (minimum 1 day) for injury recovery, market drift, and faction upkeep.
            let days = ((duration_hours as f64) / 24.0).ceil().max(1.0) as i64;
            let mut sub_events = Vec::new();
            let mut tick_errors: Vec<String> = Vec::new();

            // 1. Advance World Clock (without premature NPC tick; Step 6 orchestrates NPC movements once)
            let (new_clock, season_changed, clock_ev) = self.advance_time_no_npc_tick(
                duration_hours * 60,
                None,
                Some(format!("Bounded world tick ({duration_hours}h / ~{days}d)")),
            )?;
            sub_events.push(clock_ev.seq);

            // 2. Scoped Regional Weather
            let mut weather_updates = std::collections::BTreeMap::new();
            if tick_weather {
                for (idx, pid) in place_ids.iter().enumerate() {
                    match self.advance_place_weather(
                        pid,
                        Some(base_seed.wrapping_add((idx as u64).wrapping_mul(0x9E37))),
                    ) {
                        Ok((w, wev)) => {
                            weather_updates.insert(slugify(pid), w);
                            sub_events.push(wev.seq);
                        }
                        Err(e) => {
                            let msg = format!("weather({pid}): {e}");
                            eprintln!("[chronicle-tick] {msg}");
                            tick_errors.push(msg);
                        }
                    }
                }
            }

            // 3. Scoped Injury Recovery
            let mut recovery_updates = std::collections::BTreeMap::new();
            if tick_recovery {
                for cid in character_ids {
                    match self.advance_injury_recovery(cid, days) {
                        Ok(injs) => {
                            if !injs.is_empty() {
                                recovery_updates.insert(slugify(cid), injs);
                            }
                        }
                        Err(e) => {
                            let msg = format!("recovery({cid}): {e}");
                            eprintln!("[chronicle-tick] {msg}");
                            tick_errors.push(msg);
                        }
                    }
                }
            }

            // 4. Scoped Market Production/Consumption Drift
            let mut market_reports = Vec::new();
            if tick_markets {
                for pid in place_ids {
                    let rpid = resolve_place_id(&self.db, pid).unwrap_or_else(|_| slugify(pid));
                    if let Some(mut mkt) = self.db.get_market(&rpid)? {
                        for c in &mut mkt.commodities {
                            let net = (c.daily_production - c.daily_consumption) * days;
                            c.supply = (c.supply + net).max(0);
                        }
                        mkt.updated_at_world_time = new_clock.format_short();
                        self.db.upsert_market(&mkt)?;
                        match self.get_market_prices(&rpid) {
                            Ok(rep) => market_reports.push(rep),
                            Err(e) => {
                                let msg = format!("market_prices({rpid}): {e}");
                                eprintln!("[chronicle-tick] {msg}");
                                tick_errors.push(msg);
                            }
                        }
                    }
                }
            }

            // 5. Scoped Faction Upkeep & Optional Autonomy Dossiers
            let mut dossiers = Vec::new();
            let mut upkeep_applied = Vec::new();
            for fid in faction_ids {
                match self.get_faction(fid) {
                    Ok(fac) => {
                        if tick_upkeep && !fac.members.is_empty() {
                            let drain = (fac.members.len() as i64) * days;
                            for key in ["rations", "grain", "food", "supplies"] {
                                if fac.resources.contains_key(key) {
                                    let cur = fac.resources[key];
                                    let actual = drain.min(cur);
                                    if actual > 0 {
                                        if let Err(e) = self.modify_faction_resource(
                                            &fac.id,
                                            key,
                                            -actual,
                                            false,
                                            &format!("Routine upkeep ({days}d)"),
                                        ) {
                                            let msg = format!("faction_upkeep({}, {key}): {e}", fac.id);
                                            eprintln!("[chronicle-tick] {msg}");
                                            tick_errors.push(msg);
                                        } else {
                                            upkeep_applied.push(format!("{}: -{actual} {key}", fac.id));
                                        }
                                    }
                                    break;
                                }
                            }
                        }
                        if prepare_dossiers {
                            match self.prepare_autonomy_dossier(
                                "faction",
                                Some(&fac.id),
                                &[],
                                duration_hours,
                                fac.territory.first().map(|s| s.as_str()),
                            ) {
                                Ok(d) => dossiers.push(d),
                                Err(e) => {
                                    let msg = format!("dossier({}): {e}", fac.id);
                                    eprintln!("[chronicle-tick] {msg}");
                                    tick_errors.push(msg);
                                }
                            }
                        }
                    }
                    Err(e) => {
                        let msg = format!("faction({fid}): {e}");
                        eprintln!("[chronicle-tick] {msg}");
                        tick_errors.push(msg);
                    }
                }
            }

            // 6. Prominent Figure Business Travel, Circuits & Networking Simulation
            let npc_movements = if tick_npc_movements {
                self.tick_npc_movements(duration_hours, character_ids, true, base_seed)
                    .unwrap_or_else(|e| serde_json::json!({ "error": e.to_string() }))
            } else {
                serde_json::json!({ "skipped": true })
            };
            let moved_count = npc_movements
                .get("events_count")
                .and_then(|v| v.as_u64())
                .unwrap_or(0);

            // 7. Overdue Obligations / Favors & Organic Co-Located Rumor Ripple
            let now_total_hours = new_clock.total_hours();
            let mut overdue_obligations = Vec::new();
            if let Ok(open_obs) = self.db.list_obligations(None, None, None, Some("open"), true) {
                for ob in open_obs {
                    if let Some(due_h) = ob.due_world_hours {
                        if now_total_hours >= (due_h as i64) {
                            overdue_obligations.push(ob.id.clone());
                            let _ = self.emit_signal(EngineSignal {
                                id: format!("obligation-overdue-{}", ob.id),
                                dedup_key: format!("obligation_overdue:{}", ob.id),
                                category: "social".to_string(),
                                severity: if ob.weight >= 60 {
                                    "warning".to_string()
                                } else {
                                    "info".to_string()
                                },
                                code: "OBLIGATION_OVERDUE".to_string(),
                                title: format!(
                                    "Overdue {}: {} owes {}",
                                    ob.kind, ob.debtor_id, ob.creditor_id
                                ),
                                summary: format!(
                                    "{} (weight {}/100) — deadline passed at hour {due_h}.",
                                    ob.summary, ob.weight
                                ),
                                entity_ids: vec![ob.creditor_id.clone(), ob.debtor_id.clone()],
                                location_id: None,
                                source_event_seq: None,
                                created_at_world_time: new_clock.format_short(),
                                updated_at_world_time: new_clock.format_short(),
                                status: "active".to_string(),
                                visibility: ob.visibility.clone(),
                                suggested_actions: vec![],
                            });
                        }
                    }
                }
            }
            let rumor_ripples = self.tick_rumor_ripple(place_ids, &new_clock.format_short(), base_seed);

            let summary = format!(
                "World advanced {duration_hours}h -> {} (season_changed={season_changed}, weather={}, recoveries={}, markets={}, upkeep={}, npc_movements={moved_count}, overdue_obligations={}, rumors={})",
                new_clock.format_short(),
                weather_updates.len(),
                recovery_updates.len(),
                market_reports.len(),
                upkeep_applied.len(),
                overdue_obligations.len(),
                rumor_ripples.len(),
            );
            let master_ev = self.db.append_event_causal(
                place_ids.first().map(|s| slugify(s)),
                place_ids
                    .iter()
                    .chain(faction_ids.iter())
                    .chain(character_ids.iter())
                    .map(|s| slugify(s))
                    .collect(),
                summary.clone(),
                EventPayload::WorldAdvanced {
                    duration_hours,
                    scoped_places: place_ids.iter().map(|s| slugify(s)).collect(),
                    scoped_factions: faction_ids.iter().map(|s| slugify(s)).collect(),
                    scoped_characters: character_ids.iter().map(|s| slugify(s)).collect(),
                    summary,
                },
                EventCausalMeta {
                    actor_id: None,
                    causal_event_ids: sub_events,
                    visibility: "public".to_string(),
                },
            )?;
            if !tick_errors.is_empty() {
                let _ = self.emit_signal(EngineSignal {
                    id: String::new(),
                    dedup_key: format!("tick_partial_failure:{}", master_ev.seq),
                    code: "TICK_PARTIAL_FAILURE".to_string(),
                    severity: "warning".to_string(),
                    category: "world".to_string(),
                    title: format!("World Tick Partial Failure ({} error(s))", tick_errors.len()),
                    summary: tick_errors.join("; "),
                    entity_ids: vec![],
                    location_id: place_ids.first().map(|s| slugify(s)),
                    suggested_actions: vec![
                        "Inspect failing place/character/faction IDs and run admin(op='diagnose')."
                            .to_string(),
                    ],
                    visibility: "gm_secret".to_string(),
                    status: "active".to_string(),
                    source_event_seq: Some(master_ev.seq),
                    created_at_world_time: new_clock.format_short(),
                    updated_at_world_time: new_clock.format_short(),
                });
            }
            self.maybe_compile()?;
            let active_signals = self
                .list_active_signals(Some("gm"), place_ids.first().map(String::as_str), character_ids, true)
                .unwrap_or_default();
            Ok(serde_json::json!({
                "event_seq": master_ev.seq,
                "world_clock": new_clock,
                "season_changed": season_changed,
                "weather_updates": weather_updates,
                "recovery_updates": recovery_updates,
                "market_reports": market_reports,
                "upkeep_applied": upkeep_applied,
                "npc_movements": npc_movements,
                "overdue_obligations": overdue_obligations,
                "rumor_ripples": rumor_ripples,
                "autonomy_dossiers": dossiers,
                "tick_errors": tick_errors,
                "signals": active_signals
            }))
        })
    }

    /// Creates or updates a structured favor, debt, oath, or social leverage obligation.
    pub fn upsert_obligation(
        &self,
        mut ob: crate::world_sim::ObligationRecord,
    ) -> Result<(crate::world_sim::ObligationRecord, WorldEvent)> {
        ob.creditor_id = resolve_social_entity_id(&self.db, &ob.creditor_id).0;
        ob.debtor_id = resolve_social_entity_id(&self.db, &ob.debtor_id).0;
        if ob.id.trim().is_empty() {
            ob.id = slugify(&format!("{}-{}-{}", ob.kind, ob.debtor_id, ob.creditor_id));
        } else {
            ob.id = slugify(&ob.id);
        }
        ob.weight = ob.weight.clamp(1, 100);
        let now = self.db.get_campaign_meta()?.clock.format_short();
        if ob.created_at_world_time.is_empty() {
            ob.created_at_world_time = now.clone();
        }
        ob.updated_at_world_time = now;
        self.db.upsert_obligation(&ob)?;
        let summary = format!(
            "Obligation [{}]: {} owes {} — {} (weight {}/100, status={})",
            ob.kind, ob.debtor_id, ob.creditor_id, ob.summary, ob.weight, ob.status
        );
        let ev = self.db.append_event_causal(
            None,
            vec![ob.creditor_id.clone(), ob.debtor_id.clone()],
            summary.clone(),
            EventPayload::NarrativeEvent {
                title: format!("Obligation Recorded: {}", ob.id),
                details: summary,
                tags: vec!["obligation".to_string(), ob.kind.clone()],
            },
            EventCausalMeta {
                actor_id: Some(ob.creditor_id.clone()),
                causal_event_ids: vec![],
                visibility: ob.visibility.clone(),
            },
        )?;
        self.maybe_compile()?;
        Ok((ob, ev))
    }

    /// Resolves an obligation as `"fulfilled" | "broken" | "forgiven"`, emitting an
    /// `OBLIGATION_BROKEN` warning signal when broken.
    pub fn resolve_obligation(
        &self,
        obligation_id: &str,
        new_status: &str,
        notes: &str,
    ) -> Result<(crate::world_sim::ObligationRecord, WorldEvent)> {
        let oid = slugify(obligation_id);
        let mut ob = self
            .db
            .get_obligation(&oid)?
            .ok_or_else(|| anyhow!("Obligation '{oid}' not found"))?;
        let st = new_status.trim().to_ascii_lowercase();
        if !matches!(st.as_str(), "open" | "fulfilled" | "broken" | "forgiven") {
            bail!("Invalid obligation status '{new_status}'. Expected: open, fulfilled, broken, forgiven");
        }
        ob.status = st.clone();
        if !notes.is_empty() {
            ob.notes = notes.to_string();
        }
        let now = self.db.get_campaign_meta()?.clock.format_short();
        ob.updated_at_world_time = now.clone();
        self.db.upsert_obligation(&ob)?;

        // Clear any overdue signal
        let _ = self.update_signal(&format!("obligation_overdue:{}", ob.id), "resolved");

        let summary = format!(
            "Obligation '{}' ({} owes {}) marked '{}': {}",
            ob.id, ob.debtor_id, ob.creditor_id, ob.status, ob.summary
        );
        let ev = self.db.append_event_causal(
            None,
            vec![ob.creditor_id.clone(), ob.debtor_id.clone()],
            summary.clone(),
            EventPayload::NarrativeEvent {
                title: format!("Obligation {}: {}", ob.status, ob.id),
                details: summary.clone(),
                tags: vec!["obligation".to_string(), ob.status.clone()],
            },
            EventCausalMeta {
                actor_id: Some(ob.debtor_id.clone()),
                causal_event_ids: vec![],
                visibility: ob.visibility.clone(),
            },
        )?;
        if st == "broken" {
            let _ = self.emit_signal(EngineSignal {
                id: format!("obligation-broken-{}-{}", ob.id, ev.seq),
                dedup_key: format!("obligation_broken:{}", ob.id),
                category: "social".to_string(),
                severity: "warning".to_string(),
                code: "OBLIGATION_BROKEN".to_string(),
                title: format!(
                    "Broken {}: {} defaulted on {}",
                    ob.kind, ob.debtor_id, ob.creditor_id
                ),
                summary,
                entity_ids: vec![ob.creditor_id.clone(), ob.debtor_id.clone()],
                location_id: None,
                source_event_seq: Some(ev.seq),
                created_at_world_time: now.clone(),
                updated_at_world_time: now,
                status: "active".to_string(),
                visibility: ob.visibility.clone(),
                suggested_actions: vec![],
            });
        }
        self.maybe_compile()?;
        Ok((ob, ev))
    }

    /// Subtle organic rumor ripple across co-located characters at scoped places during `advance_world`
    /// (capped to at most 2 ripples per tick so estate/sect gossip emerges naturally without spam).
    fn tick_rumor_ripple(
        &self,
        place_ids: &[String],
        now_world_time: &str,
        base_seed: u64,
    ) -> Vec<serde_json::Value> {
        let mut ripples = Vec::new();
        if place_ids.is_empty() {
            return ripples;
        }
        let Ok(claims) = self.db.list_knowledge_claims() else {
            return ripples;
        };
        let Ok(chars) = self.db.list_character_baselines() else {
            return ripples;
        };
        for (p_idx, raw_pid) in place_ids.iter().enumerate() {
            if ripples.len() >= 2 {
                break;
            }
            let pid = resolve_place_id(&self.db, raw_pid).unwrap_or_else(|_| slugify(raw_pid));
            let mut present: Vec<String> = Vec::new();
            for ch in &chars {
                if let Ok(proj) = load_character_projection(&self.db, &ch.id, None) {
                    let st_l = proj.current.alive_status.to_ascii_lowercase();
                    let can_converse = !matches!(
                        st_l.as_str(),
                        "dead" | "deceased" | "incapacitated" | "unconscious"
                    );
                    if can_converse
                        && proj.current.current_location.as_deref() == Some(pid.as_str())
                    {
                        present.push(ch.id.clone());
                    }
                }
            }
            if present.len() < 2 {
                continue;
            }
            // Find a non-secret claim that one co-located character knows and another does not
            for (c_idx, claim) in claims.iter().enumerate() {
                if ripples.len() >= 2 {
                    break;
                }
                if claim.visibility.eq_ignore_ascii_case("gm_secret") {
                    continue;
                }
                let Ok(beliefs) = self.db.list_beliefs_for_claim(&claim.id) else {
                    continue;
                };
                let knower = present.iter().find(|cid| {
                    beliefs.iter().any(|b| {
                        b.actor_id == **cid
                            && matches!(
                                b.stance.as_str(),
                                "observed" | "testimony" | "documented" | "rumor" | "suspected"
                            )
                    })
                });
                let listener = present
                    .iter()
                    .find(|cid| !beliefs.iter().any(|b| b.actor_id == **cid));
                if let (Some(src), Some(dst)) = (knower, listener) {
                    // Deterministic ~50% gate per candidate so rumors feel organic
                    let hash = base_seed
                        .wrapping_add((p_idx as u64).wrapping_mul(31))
                        .wrapping_add((c_idx as u64).wrapping_mul(131));
                    if hash.is_multiple_of(2) {
                        let belief = crate::autonomy::ActorBelief {
                            claim_id: claim.id.clone(),
                            actor_id: dst.clone(),
                            stance: "rumor".to_string(),
                            confidence: 40,
                            perceived_claim: format!(
                                "Overheard gossip from {src} at {pid}: {}",
                                claim.claim
                            ),
                            source: format!("rumor_ripple:{src}@{pid}"),
                            source_trustworthy: None,
                            concealing: false,
                            outdated: false,
                            learned_at_world_time: now_world_time.to_string(),
                            notes: String::new(),
                        };
                        if self.db.upsert_actor_belief(&belief).is_ok() {
                            let _ = self.emit_signal(EngineSignal {
                                id: format!("rumor-ripple-{}-{dst}", claim.id),
                                dedup_key: format!("rumor_ripple:{}:{dst}", claim.id),
                                category: "epistemic".to_string(),
                                severity: "info".to_string(),
                                code: "RUMOR_RIPPLE".to_string(),
                                title: format!(
                                    "Rumor Spread at {pid}: {dst} heard '{}'",
                                    claim.subject
                                ),
                                summary: format!(
                                    "{dst} picked up a rumor about '{}' from co-located {src} at {pid}.",
                                    claim.subject
                                ),
                                entity_ids: vec![src.clone(), dst.clone(), claim.id.clone()],
                                location_id: Some(pid.clone()),
                                source_event_seq: None,
                                created_at_world_time: now_world_time.to_string(),
                                updated_at_world_time: now_world_time.to_string(),
                                status: "active".to_string(),
                                visibility: "gm_secret".to_string(),
                                suggested_actions: vec![],
                            });
                            ripples.push(serde_json::json!({
                                "claim_id": claim.id,
                                "subject": claim.subject,
                                "place_id": pid,
                                "from": src,
                                "to": dst,
                            }));
                        }
                    }
                }
            }
        }
        ripples
    }

    /// Resolves and cross-links cultivation manual references (`source_text_id`, `source_item_id`, `manual_title`)
    /// against existing StoryTexts (Books & Scrolls) and CatalogItems so links always resolve cleanly by slug or title.
    pub(crate) fn resolve_manual_link(
        &self,
        source_text_id: &mut Option<String>,
        source_item_id: &mut Option<String>,
        manual_title: &mut String,
    ) {
        if let Some(ref s) = source_text_id {
            if s.trim().is_empty() {
                *source_text_id = None;
            }
        }
        if let Some(ref s) = source_item_id {
            if s.trim().is_empty() {
                *source_item_id = None;
            }
        }

        if let Some(raw) = source_text_id.clone() {
            let trimmed = raw.trim();
            let slug = slugify(trimmed);
            let found_text = self
                .db
                .get_text(trimmed)
                .ok()
                .flatten()
                .or_else(|| self.db.get_text(&slug).ok().flatten())
                .or_else(|| {
                    self.db.list_texts().ok().and_then(|list| {
                        list.into_iter()
                            .find(|t| t.title.eq_ignore_ascii_case(trimmed))
                    })
                });
            if let Some(tx) = found_text {
                *source_text_id = Some(tx.id.clone());
                if manual_title.trim().is_empty() {
                    *manual_title = tx.title.clone();
                }
                if source_item_id.is_none() {
                    if let Ok(items) = self.db.list_catalog_items() {
                        if let Some(it) = items
                            .into_iter()
                            .find(|i| i.linked_text_id.as_deref() == Some(tx.id.as_str()))
                        {
                            *source_item_id = Some(it.id);
                        }
                    }
                }
            } else {
                *source_text_id = Some(slug);
            }
        } else if let Some(raw_item) = source_item_id.clone() {
            let trimmed = raw_item.trim();
            let slug = slugify(trimmed);
            let found_item = self
                .db
                .get_catalog_item(trimmed)
                .ok()
                .flatten()
                .or_else(|| self.db.get_catalog_item(&slug).ok().flatten())
                .or_else(|| {
                    self.db.list_catalog_items().ok().and_then(|list| {
                        list.into_iter()
                            .find(|i| i.name.eq_ignore_ascii_case(trimmed))
                    })
                });
            if let Some(it) = found_item {
                *source_item_id = Some(it.id.clone());
                if manual_title.trim().is_empty() {
                    *manual_title = it.name.clone();
                }
                if source_text_id.is_none() {
                    *source_text_id = it.linked_text_id.clone();
                }
            } else {
                *source_item_id = Some(slug);
            }
        }
    }

    pub fn upsert_map_grid(&self, mut grid: MapGrid) -> Result<(MapGrid, WorldEvent)> {
        if grid.name.trim().is_empty() {
            bail!("Map grid `name` cannot be empty");
        }
        grid.id = if grid.id.trim().is_empty() {
            slugify(&grid.name)
        } else {
            slugify(&grid.id)
        };
        grid.width = grid.width.clamp(4, GRID_MAX_DIMENSION);
        grid.height = grid.height.clamp(4, GRID_MAX_DIMENSION);
        if grid.cell_scale_label.trim().is_empty() {
            grid.cell_scale_label = "5 km".to_string();
        }
        if grid.default_terrain.trim().is_empty() {
            grid.default_terrain = "wilderness".to_string();
        }
        if let Some(ref p) = grid.parent_place_id {
            let t = p.trim();
            grid.parent_place_id = if t.is_empty() {
                None
            } else {
                Some(resolve_place_id(&self.db, t).unwrap_or_else(|_| slugify(t)))
            };
        }
        grid.updated_at_world_time = self.db.get_campaign_meta()?.clock.format_short();
        let before = self.db.get_map_grid(&grid.id)?;
        self.db.upsert_map_grid(&grid)?;
        let summary = format!(
            "Saved 2D map grid '{}' (`{}`) [{} • {}x{}, 1 cell = {}]",
            grid.name, grid.id, grid.scale_kind, grid.width, grid.height, grid.cell_scale_label
        );
        let ev = self.db.append_event(
            grid.parent_place_id.clone(),
            vec![grid.id.clone()],
            summary.clone(),
            EventPayload::MapGridUpserted {
                grid: grid.clone(),
                before,
            },
        )?;
        self.maybe_compile()?;
        Ok((grid, ev))
    }

    pub fn list_map_grids_overview(&self) -> Result<serde_json::Value> {
        let grids = self.db.list_map_grids()?;
        let places: Vec<serde_json::Value> = load_all_place_projections(&self.db, None)?
            .values()
            .map(|p| {
                serde_json::json!({
                    "id": p.baseline.id,
                    "name": p.baseline.name,
                    "place_type": p.baseline.place_type,
                    "terrain": p.baseline.terrain,
                    "faction": p.current.controlling_faction
                })
            })
            .collect();
        let factions: Vec<serde_json::Value> = self
            .db
            .list_factions()
            .unwrap_or_default()
            .into_iter()
            .map(|f| serde_json::json!({ "id": f.id, "name": f.name }))
            .collect();
        Ok(serde_json::json!({
            "count": grids.len(),
            "grids": grids,
            "places": places,
            "factions": factions
        }))
    }

    pub fn get_map_grid_snapshot(
        &self,
        grid_id: &str,
        center: Option<(i32, i32)>,
        radius: Option<i32>,
        include_gm_secrets: bool,
    ) -> Result<serde_json::Value> {
        self.get_map_grid_snapshot_ex(grid_id, center, radius, include_gm_secrets, false)
    }

    pub fn get_map_grid_snapshot_ex(
        &self,
        grid_id: &str,
        center: Option<(i32, i32)>,
        radius: Option<i32>,
        include_gm_secrets: bool,
        compact_if_large: bool,
    ) -> Result<serde_json::Value> {
        let gid = slugify(grid_id);
        let grid = self
            .db
            .get_map_grid(&gid)?
            .ok_or_else(|| anyhow!("Map grid '{gid}' not found"))?;
        let raw_cells = self.db.list_map_cells(&gid)?;

        let mut place_coords: std::collections::BTreeMap<String, (i32, i32)> =
            std::collections::BTreeMap::new();
        for c in &raw_cells {
            if let Some(ref pid) = c.place_id {
                place_coords.insert(pid.clone(), (c.x, c.y));
            }
        }

        let mut cells_out: Vec<MapGridCell> = raw_cells
            .iter()
            .filter(|c| {
                if let (Some((cx, cy)), Some(r)) = (center, radius) {
                    (c.x - cx).abs() <= r && (c.y - cy).abs() <= r
                } else {
                    true
                }
            })
            .filter(|c| include_gm_secrets || !c.fog_status.eq_ignore_ascii_case("unexplored"))
            .cloned()
            .collect();
        if !include_gm_secrets {
            for c in &mut cells_out {
                c.gm_notes.clear();
            }
        }

        let (terrain_counts, feature_counts, saturation_channels, districts, key_cells) =
            crate::world_sim::summarize_grid_metadata(&raw_cells, include_gm_secrets);

        let neighborhood_lines = if let Some((cx, cy)) = center {
            format_grid_neighborhood_lines(&grid, &raw_cells, cx, cy, include_gm_secrets)
        } else {
            vec![]
        };

        let all_places = load_all_place_projections(&self.db, None)?;
        let routes_all = self.all_world_routes_merged(&all_places);
        let grid_routes: Vec<serde_json::Value> = routes_all
            .iter()
            .filter_map(|r| {
                let (x1, y1) = place_coords.get(&r.from_place_id).copied()?;
                let (x2, y2) = place_coords.get(&r.to_place_id).copied()?;
                Some(serde_json::json!({
                    "id": r.id,
                    "from_place_id": r.from_place_id,
                    "to_place_id": r.to_place_id,
                    "x1": x1, "y1": y1,
                    "x2": x2, "y2": y2,
                    "status": r.status,
                    "distance_km": r.distance_km,
                    "terrain": r.terrain
                }))
            })
            .collect();

        // Map live character, wandering/roaming, and traveling NPC pins onto cell coordinates
        let now_h = self.db.get_campaign_meta()?.clock.total_hours();
        let primary_civic_anchor: Option<(i32, i32)> = if grid.parent_place_id.is_some() {
            raw_cells
                .iter()
                .find(|c| {
                    c.place_id.is_some()
                        && c.features
                            .iter()
                            .any(|f| matches!(f.as_str(), "yamen" | "plaza" | "palace"))
                })
                .map(|c| (c.x, c.y))
                .or_else(|| place_coords.values().next().copied())
        } else {
            None
        };
        let all_grids = self.db.list_map_grids().unwrap_or_default();
        let resolve_place_on_grid = |pid: &str| -> Option<(i32, i32, bool)> {
            if let Some(&xy) = place_coords.get(pid) {
                return Some((xy.0, xy.1, false));
            }
            let mut cur = pid.to_string();
            for _ in 0..4 {
                let parent = all_places
                    .get(&cur)
                    .and_then(|p| p.baseline.parent_place.as_ref())
                    .filter(|s| !s.trim().is_empty())
                    .map(|s| slugify(s));
                let Some(next) = parent else {
                    break;
                };
                if let Some(&xy) = place_coords.get(&next) {
                    return Some((xy.0, xy.1, true));
                }
                cur = next;
            }
            let settled =
                self.resolve_place_parent_settlement(pid, &all_places, &routes_all, &all_grids);
            if settled != pid {
                if let Some(&xy) = place_coords.get(&settled) {
                    return Some((xy.0, xy.1, true));
                }
            }
            None
        };

        let all_chars = load_all_character_projections(&self.db, None)?;
        let mut pins: Vec<serde_json::Value> = Vec::new();
        for (cid, cp) in &all_chars {
            let prof = self.get_character_profile(cid).ok();
            let is_covert = prof
                .as_ref()
                .map(|p| p.mobility.is_covert())
                .unwrap_or(false);
            if !include_gm_secrets && is_covert {
                continue;
            }
            let mob_status = prof
                .as_ref()
                .map(|p| p.mobility.current_status.as_str())
                .unwrap_or("present");
            let active_trip = prof.as_ref().and_then(|p| p.mobility.active_trip.as_ref());
            let grid_pos_here = prof
                .as_ref()
                .and_then(|p| p.mobility.current_grid_pos.as_ref())
                .filter(|gp| slugify(&gp.grid_id) == gid);
            let excursion_note = prof
                .as_ref()
                .and_then(|p| p.mobility.current_excursion_note.as_deref())
                .unwrap_or("");

            // 1. In-transit NPCs (supports both named-place routes and wilderness grid_pos endpoints!)
            if mob_status == "in_transit" {
                if let Some(tr) = active_trip {
                    let start_xy = resolve_place_on_grid(&tr.origin_place_id)
                        .map(|(x, y, _)| (x, y))
                        .or_else(|| grid_pos_here.map(|gp| (gp.x, gp.y)));
                    let end_xy = tr
                        .target_grid_pos
                        .as_ref()
                        .filter(|gp| slugify(&gp.grid_id) == gid)
                        .map(|gp| (gp.x, gp.y))
                        .or_else(|| {
                            resolve_place_on_grid(&tr.destination_place_id).map(|(x, y, _)| (x, y))
                        });
                    if let (Some((x1, y1)), Some((x2, y2))) = (start_xy, end_xy) {
                        let span = (tr.eta_total_hours - tr.departed_total_hours).max(1) as f64;
                        let frac =
                            ((now_h - tr.departed_total_hours) as f64 / span).clamp(0.15, 0.85);
                        pins.push(serde_json::json!({
                            "character_id": cid,
                            "name": cp.baseline.name,
                            "kind": cp.baseline.kind,
                            "status": "in_transit",
                            "covert": is_covert,
                            "x": x1 as f64 + (x2 as f64 - x1 as f64) * frac,
                            "y": y1 as f64 + (y2 as f64 - y1 as f64) * frac,
                            "origin": tr.origin_place_id,
                            "destination": tr.destination_place_id,
                            "purpose": tr.purpose,
                            "eta": tr.eta_world_time
                        }));
                        continue;
                    } else if let Some((gx, gy)) = end_xy.or(start_xy) {
                        pins.push(serde_json::json!({
                            "character_id": cid,
                            "name": cp.baseline.name,
                            "kind": cp.baseline.kind,
                            "status": "in_transit",
                            "covert": is_covert,
                            "x": gx as f64,
                            "y": gy as f64,
                            "origin": tr.origin_place_id,
                            "destination": tr.destination_place_id,
                            "purpose": tr.purpose,
                            "eta": tr.eta_world_time
                        }));
                        continue;
                    }
                }
            }

            // 2. Wild-roaming NPCs: always show at their live roaming grid_pos (never ghosted at old home!)
            if mob_status == "roaming_wild" {
                if let Some(gp) = grid_pos_here {
                    pins.push(serde_json::json!({
                        "character_id": cid,
                        "name": cp.baseline.name,
                        "kind": cp.baseline.kind,
                        "status": "roaming_wild",
                        "covert": is_covert,
                        "x": gp.x as f64,
                        "y": gp.y as f64,
                        "terrain": gp.terrain,
                        "cell_label": gp.label,
                        "purpose": active_trip.map(|t| t.purpose.as_str()).unwrap_or("wandering"),
                        "excursion_note": excursion_note
                    }));
                }
                continue;
            }

            // 3. Present / Visiting / At-Home characters:
            //    explicit current_grid_pos on this grid (when character's location belongs to this grid)
            //    -> exact place match -> explicit current_grid_pos -> parent_place roll-up -> settlement civic anchor
            if let Some(ref loc) = cp.current.current_location {
                let loc_on_this_grid = place_coords.contains_key(loc)
                    || grid.parent_place_id.as_deref() == Some(loc.as_str())
                    || resolve_place_on_grid(loc).is_some();
                if let Some(gp) = grid_pos_here.filter(|_| loc_on_this_grid) {
                    pins.push(serde_json::json!({
                        "character_id": cid,
                        "name": cp.baseline.name,
                        "kind": cp.baseline.kind,
                        "status": mob_status,
                        "covert": is_covert,
                        "x": gp.x as f64,
                        "y": gp.y as f64,
                        "place_id": loc,
                        "cell_label": gp.label,
                        "purpose": active_trip.map(|t| t.purpose.as_str()).unwrap_or(""),
                        "excursion_note": excursion_note
                    }));
                } else if let Some(&(px, py)) = place_coords.get(loc) {
                    pins.push(serde_json::json!({
                        "character_id": cid,
                        "name": cp.baseline.name,
                        "kind": cp.baseline.kind,
                        "status": mob_status,
                        "covert": is_covert,
                        "x": px as f64,
                        "y": py as f64,
                        "place_id": loc,
                        "purpose": active_trip.map(|t| t.purpose.as_str()).unwrap_or(""),
                        "excursion_note": excursion_note
                    }));
                } else if let Some(gp) = grid_pos_here {
                    pins.push(serde_json::json!({
                        "character_id": cid,
                        "name": cp.baseline.name,
                        "kind": cp.baseline.kind,
                        "status": mob_status,
                        "covert": is_covert,
                        "x": gp.x as f64,
                        "y": gp.y as f64,
                        "place_id": loc,
                        "cell_label": gp.label,
                        "purpose": active_trip.map(|t| t.purpose.as_str()).unwrap_or(""),
                        "excursion_note": excursion_note
                    }));
                } else if let Some((px, py, true)) = resolve_place_on_grid(loc) {
                    pins.push(serde_json::json!({
                        "character_id": cid,
                        "name": cp.baseline.name,
                        "kind": cp.baseline.kind,
                        "status": mob_status,
                        "covert": is_covert,
                        "x": px as f64,
                        "y": py as f64,
                        "place_id": loc,
                        "sub_location": loc,
                        "purpose": active_trip.map(|t| t.purpose.as_str()).unwrap_or("")
                    }));
                } else if grid.parent_place_id.as_deref() == Some(loc.as_str()) {
                    if let Some((px, py)) = primary_civic_anchor {
                        pins.push(serde_json::json!({
                            "character_id": cid,
                            "name": cp.baseline.name,
                            "kind": cp.baseline.kind,
                            "status": mob_status,
                            "covert": is_covert,
                            "x": px as f64,
                            "y": py as f64,
                            "place_id": loc,
                            "broad_location": true,
                            "purpose": active_trip.map(|t| t.purpose.as_str()).unwrap_or("")
                        }));
                    }
                }
            } else if let Some(gp) = grid_pos_here {
                pins.push(serde_json::json!({
                    "character_id": cid,
                    "name": cp.baseline.name,
                    "kind": cp.baseline.kind,
                    "status": mob_status,
                    "covert": is_covert,
                    "x": gp.x as f64,
                    "y": gp.y as f64,
                    "cell_label": gp.label,
                    "excursion_note": excursion_note
                }));
            }
        }

        let placed_places: Vec<serde_json::Value> = place_coords
            .iter()
            .map(|(pid, (px, py))| {
                let pname = all_places
                    .get(pid)
                    .map(|p| p.baseline.name.clone())
                    .unwrap_or_else(|| pid.clone());
                serde_json::json!({ "id": pid, "name": pname, "x": px, "y": py })
            })
            .collect();

        let use_compact = compact_if_large && center.is_none() && cells_out.len() > 160;
        let markers = self.db.list_grid_markers(&grid.id, include_gm_secrets)?;
        if use_compact {
            return Ok(serde_json::json!({
                "grid": grid,
                "compact_mode": true,
                "cell_count": cells_out.len(),
                "terrain_counts": terrain_counts,
                "feature_counts": feature_counts,
                "saturation_channels": saturation_channels,
                "districts": districts,
                "key_cell_count": key_cells.len(),
                "key_cells": key_cells,
                "placed_places": placed_places,
                "routes": grid_routes,
                "markers": markers,
                "character_pins": pins,
                "neighborhood_summary": neighborhood_lines,
                "tip": "Compact context mode returned district bounds, saturation averages, and key landmarks/bridges/gates without dumping bare terrain cells. Pass center_x, center_y, radius (e.g. radius=4) to inspect local tile-by-tile terrain, or compact=false for all raw cells."
            }));
        }

        Ok(serde_json::json!({
            "grid": grid,
            "compact_mode": false,
            "cell_count": cells_out.len(),
            "terrain_counts": terrain_counts,
            "feature_counts": feature_counts,
            "saturation_channels": saturation_channels,
            "districts": districts,
            "cells": cells_out,
            "placed_places": placed_places,
            "routes": grid_routes,
            "markers": markers,
            "character_pins": pins,
            "neighborhood_summary": neighborhood_lines
        }))
    }

    pub fn upsert_map_cells(
        &self,
        grid_id: &str,
        mut cells: Vec<MapGridCell>,
        reason: &str,
    ) -> Result<serde_json::Value> {
        let gid = slugify(grid_id);
        let grid = self
            .db
            .get_map_grid(&gid)?
            .ok_or_else(|| anyhow!("Map grid '{gid}' not found"))?;
        if cells.len() > GRID_SET_CELL_MAX {
            bail!(
                "set_cell accepts at most {} cells per call (got {}); use draw_grid ops for large strokes",
                GRID_SET_CELL_MAX,
                cells.len()
            );
        }
        let now = self.db.get_campaign_meta()?.clock.format_short();
        let mut saved = Vec::new();
        let mut involved = vec![gid.clone()];

        for cell in cells.drain(..) {
            if cell.x < 0
                || cell.y < 0
                || cell.x >= grid.width as i32
                || cell.y >= grid.height as i32
            {
                bail!(
                    "Cell ({}, {}) out of bounds for grid '{}' ({}x{})",
                    cell.x,
                    cell.y,
                    gid,
                    grid.width,
                    grid.height
                );
            }
            let mut cell = cell;
            cell.grid_id = gid.clone();
            if cell.terrain.trim().is_empty() {
                cell.terrain = grid.default_terrain.clone();
            }
            if cell.fog_status.trim().is_empty() {
                cell.fog_status = "charted".to_string();
            }
            if let Some(ref pid_raw) = cell.place_id {
                let t = pid_raw.trim();
                if t.is_empty() {
                    cell.place_id = None;
                } else {
                    let rpid = resolve_place_id(&self.db, t).unwrap_or_else(|_| slugify(t));
                    cell.place_id = Some(rpid.clone());
                    if cell.label.trim().is_empty() {
                        if let Ok(Some(pb)) = self.db.get_place_baseline(&rpid) {
                            cell.label = pb.name;
                        }
                    }
                    // Keep PlaceSpatialExt.coordinates & map_region synchronized!
                    let mut sp =
                        self.db
                            .get_place_spatial(&rpid)?
                            .unwrap_or_else(|| PlaceSpatialExt {
                                place_id: rpid.clone(),
                                ..Default::default()
                            });
                    sp.coordinates = Some([cell.x as f64, cell.y as f64]);
                    sp.map_region = gid.clone();
                    sp.updated_at_world_time = now.clone();
                    self.db.upsert_place_spatial(&sp)?;
                    if !involved.contains(&rpid) {
                        involved.push(rpid);
                    }
                }
            }
            if let Some(ref fac) = cell.faction_control {
                if fac.trim().is_empty() {
                    cell.faction_control = None;
                }
            }
            cell.updated_at_world_time = now.clone();
            saved.push(cell);
        }

        // Before-images for rollback-safe event sourcing (choke point).
        let mut before: std::collections::BTreeMap<(i32, i32), Option<MapGridCell>> =
            Default::default();
        for c in &saved {
            before.insert((c.x, c.y), self.db.get_map_cell(&gid, c.x, c.y)?);
        }
        let (ev_seq, _, _) =
            self.commit_grid_cells(&grid, saved.clone(), Vec::new(), before, Vec::new(), reason)?;

        let summary = format!(
            "Updated {} cell(s) on map grid '{}'{}",
            saved.len(),
            grid.name,
            if reason.is_empty() {
                String::new()
            } else {
                format!(" — {reason}")
            }
        );
        self.maybe_compile()?;
        Ok(serde_json::json!({
            "event_seq": ev_seq,
            "summary": summary,
            "updated_count": saved.len(),
            "cells": saved
        }))
    }

    pub fn clear_map_cell(&self, grid_id: &str, x: i32, y: i32) -> Result<serde_json::Value> {
        let gid = slugify(grid_id);
        let grid = self
            .db
            .get_map_grid(&gid)?
            .ok_or_else(|| anyhow!("Map grid '{gid}' not found"))?;
        let existed_before = self.db.get_map_cell(&gid, x, y)?;
        let mut before: std::collections::BTreeMap<(i32, i32), Option<MapGridCell>> =
            Default::default();
        before.insert((x, y), existed_before.clone());
        let (ev_seq, _, n_rm) =
            self.commit_grid_cells(&grid, Vec::new(), vec![(x, y)], before, Vec::new(), "")?;
        let summary = format!("Cleared cell ({x}, {y}) on map grid '{gid}'");
        self.maybe_compile()?;
        Ok(serde_json::json!({
            "event_seq": ev_seq,
            "cleared": existed_before.is_some() && n_rm > 0,
            "summary": summary
        }))
    }

    /// Places existing campaign places onto a grid using existing PlaceSpatialExt coordinates or clean spacing.
    pub fn auto_layout_places_on_grid(&self, grid_id: &str) -> Result<serde_json::Value> {
        let gid = slugify(grid_id);
        let grid = self
            .db
            .get_map_grid(&gid)?
            .ok_or_else(|| anyhow!("Map grid '{gid}' not found"))?;
        let existing = self.db.list_map_cells(&gid)?;
        let already_placed: std::collections::BTreeSet<String> =
            existing.iter().filter_map(|c| c.place_id.clone()).collect();
        let mut occupied: std::collections::BTreeSet<(i32, i32)> =
            existing.iter().map(|c| (c.x, c.y)).collect();

        let places = load_all_place_projections(&self.db, None)?;
        let mut to_save = Vec::new();
        let mut cursor = 0usize;
        let cols = ((grid.width as usize).saturating_sub(2) / 3).max(1);

        for (pid, pp) in &places {
            if already_placed.contains(pid) {
                continue;
            }
            // Prefer existing PlaceSpatialExt coordinates if inside grid bounds and free
            let mut chosen: Option<(i32, i32)> = None;
            if let Ok(Some(sp)) = self.db.get_place_spatial(pid) {
                if let Some([fx, fy]) = sp.coordinates {
                    let ix = (fx.round() as i32).clamp(0, (grid.width as i32) - 1);
                    let iy = (fy.round() as i32).clamp(0, (grid.height as i32) - 1);
                    if !occupied.contains(&(ix, iy)) {
                        chosen = Some((ix, iy));
                    }
                }
            }
            while chosen.is_none() {
                let gx = (1 + (cursor % cols) * 3) as i32;
                let gy = (1 + (cursor / cols) * 3) as i32;
                cursor += 1;
                if gx < grid.width as i32
                    && gy < grid.height as i32
                    && !occupied.contains(&(gx, gy))
                {
                    chosen = Some((gx, gy));
                } else if cursor > (grid.width * grid.height) as usize {
                    // Fallback scan any free cell
                    'scan: for y in 0..grid.height as i32 {
                        for x in 0..grid.width as i32 {
                            if !occupied.contains(&(x, y)) {
                                chosen = Some((x, y));
                                break 'scan;
                            }
                        }
                    }
                    break;
                }
            }
            if let Some((x, y)) = chosen {
                occupied.insert((x, y));
                let t = pp.baseline.terrain.trim().to_lowercase();
                let terrain = if t.is_empty() {
                    if pp.baseline.place_type.to_lowercase().contains("settlement")
                        || pp.baseline.place_type.to_lowercase().contains("city")
                        || pp.baseline.place_type.to_lowercase().contains("port")
                    {
                        "urban".to_string()
                    } else {
                        grid.default_terrain.clone()
                    }
                } else {
                    t
                };
                to_save.push(MapGridCell {
                    grid_id: gid.clone(),
                    x,
                    y,
                    terrain,
                    elevation: 0,
                    label: pp.baseline.name.clone(),
                    place_id: Some(pid.clone()),
                    landmark_name: String::new(),
                    faction_control: pp.current.controlling_faction.clone(),
                    fog_status: "charted".to_string(),
                    passable: true,
                    hazards: vec![],
                    features: vec![],
                    district: String::new(),
                    saturation: std::collections::BTreeMap::new(),
                    notes: pp.baseline.place_type.clone(),
                    gm_notes: String::new(),
                    updated_at_world_time: String::new(),
                });
            }
        }

        if to_save.is_empty() {
            return Ok(serde_json::json!({
                "placed_count": 0,
                "summary": "All campaign places are already placed on this grid."
            }));
        }
        self.upsert_map_cells(&gid, to_save, "Auto-placed existing campaign places")
    }
}
