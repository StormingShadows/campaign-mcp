//! `engine::autonomy_glue` — moved verbatim from the former `engine.rs` monolith.
use super::*;

impl CampaignEngine {
    /// Phase A (`mode: "prepare"`): Builds a strictly epistemic-isolated Autonomy Dossier for
    /// a solo NPC, group of NPCs, or Faction over `duration_hours`. ZERO GM secrets or unknown claims leak!
    pub fn prepare_autonomy_dossier(
        &self,
        scope_type: &str,
        faction_id: Option<&str>,
        actor_ids: &[String],
        duration_hours: u64,
        location_id: Option<&str>,
    ) -> Result<AutonomyDossier> {
        let meta = self.db.get_campaign_meta()?;
        let all_claims = self.db.list_knowledge_claims()?;

        let faction = match faction_id.filter(|s| !s.trim().is_empty()) {
            Some(fid) => Some(self.get_faction(fid)?),
            None => None,
        };

        let mut target_actor_ids: Vec<String> = Vec::new();
        for raw in actor_ids {
            if let Ok(cid) = resolve_character_id(&self.db, raw) {
                if !target_actor_ids.contains(&cid) {
                    target_actor_ids.push(cid);
                }
            }
        }
        if let Some(ref fac) = faction {
            if target_actor_ids.is_empty() {
                for m in &fac.members {
                    if !target_actor_ids.contains(&m.character_id) {
                        target_actor_ids.push(m.character_id.clone());
                    }
                }
            }
        }

        let mut allowed_claims_set = std::collections::BTreeSet::new();
        let mut actor_briefs = Vec::new();
        let mut reachable_places = std::collections::BTreeSet::new();
        let mut resolved_loc = location_id
            .filter(|s| !s.trim().is_empty())
            .map(|l| resolve_place_id(&self.db, l).unwrap_or_else(|_| slugify(l)));

        for cid in &target_actor_ids {
            let proj = match load_character_projection(&self.db, cid, None) {
                Ok(p) => p,
                Err(_) => continue,
            };
            if resolved_loc.is_none() {
                resolved_loc = proj.current.current_location.clone();
            }
            if let Some(ref loc) = proj.current.current_location {
                reachable_places.insert(loc.clone());
                if let Ok(pl) = load_place_projection(&self.db, loc, None) {
                    for r in &pl.current.routes {
                        if !r.status.eq_ignore_ascii_case("blocked")
                            && !r.status.eq_ignore_ascii_case("destroyed")
                        {
                            reachable_places.insert(r.destination_id.clone());
                        }
                    }
                }
            }

            let ext = self.get_character_profile(cid)?;
            let beliefs = self.db.list_beliefs_for_actor(cid)?;
            let mut known_claims = Vec::new();
            let mut known_claim_ids = std::collections::BTreeSet::new();
            for b in beliefs {
                if let Some(cl) = all_claims.iter().find(|c| c.id == b.claim_id) {
                    known_claim_ids.insert(cl.id.clone());
                    allowed_claims_set.insert(cl.id.clone());
                    known_claims.push(ActorKnowledgeBrief {
                        claim_id: cl.id.clone(),
                        actor_id: cid.clone(),
                        subject: cl.subject.clone(),
                        perceived_claim: if b.perceived_claim.is_empty() {
                            cl.claim.clone()
                        } else {
                            b.perceived_claim.clone()
                        },
                        stance: b.stance,
                        confidence: b.confidence,
                        source: b.source,
                        concealing: b.concealing,
                        outdated: b.outdated || cl.superseded_by_id.is_some(),
                        learned_at: b.learned_at_world_time,
                    });
                }
            }
            // Count active claims this actor does NOT know (number only — ZERO text leaked!)
            let blind_spot_count = all_claims
                .iter()
                .filter(|c| c.superseded_by_id.is_none() && !known_claim_ids.contains(&c.id))
                .count();

            // Gather interpersonal tensions from multi-dimensional relations
            let mut personal_tensions = Vec::new();
            for rel in self.db.list_relations_for_entity(cid)? {
                let other = if rel.source_id == *cid {
                    &rel.target_id
                } else {
                    &rel.source_id
                };
                if rel.dimensions.resentment.unwrap_or(0) >= 25
                    || rel.dimensions.fear.unwrap_or(0) >= 35
                    || rel.dimensions.trust.is_some_and(|t| t <= 35)
                    || rel.relation_type.to_lowercase().contains("rival")
                    || rel.relation_type.to_lowercase().contains("hostil")
                {
                    let dim_str = rel.dimensions.format_compact();
                    personal_tensions.push(format!(
                        "{} -> {} [{}]{}",
                        rel.source_id,
                        other,
                        rel.relation_type,
                        if dim_str.is_empty() {
                            String::new()
                        } else {
                            format!(" ({dim_str})")
                        }
                    ));
                }
            }

            let mut active_goals = ext
                .structured_goals
                .into_iter()
                .filter(|g| g.status.eq_ignore_ascii_case("active"))
                .collect::<Vec<_>>();
            active_goals.sort_by_key(|g| std::cmp::Reverse(g.priority));

            actor_briefs.push(ActorAutonomyBrief {
                character_id: cid.clone(),
                name: proj.baseline.name,
                alive_status: proj.current.alive_status,
                location_id: proj.current.current_location,
                active_conditions: proj
                    .current
                    .conditions
                    .iter()
                    .map(|c| format!("{} ({})", c.name, c.severity))
                    .collect(),
                carried_items: proj
                    .current
                    .equipment
                    .iter()
                    .map(|i| format!("{} x{}", i.name, i.quantity))
                    .collect(),
                resources: proj
                    .current
                    .resources
                    .iter()
                    .map(|(k, v)| (k.clone(), format!("{}/{} {}", v.current, v.max, v.unit)))
                    .collect(),
                risk_tolerance: ext.risk_tolerance,
                morale: ext.morale,
                stress: ext.stress,
                motivations: ext.long_term_motivations,
                fears: ext.fears,
                current_plans: ext.current_plans,
                active_goals,
                known_claims,
                blind_spot_count,
                personal_tensions,
            });
        }

        // Compute deterministic baseline upkeep estimate (days * active headcount)
        let days = ((duration_hours as f64) / 24.0).ceil().max(1.0) as i64;
        let active_headcount = actor_briefs
            .iter()
            .filter(|a| {
                a.alive_status.eq_ignore_ascii_case("alive")
                    || a.alive_status.eq_ignore_ascii_case("active")
            })
            .count()
            .max(faction.as_ref().map(|f| f.members.len()).unwrap_or(0))
            as i64;
        let mut projected_upkeep = std::collections::BTreeMap::new();
        if active_headcount > 0 {
            projected_upkeep.insert("daily_rations".to_string(), active_headcount * days);
        }

        // Institutional relations (strictly faction-kind edges)
        let mut institutional_relations = Vec::new();
        let mut capacity_constraints = Vec::new();
        if let Some(ref fac) = faction {
            for rel in self.db.list_relations_for_entity(&fac.id)? {
                if rel.source_kind == "faction" || rel.target_kind == "faction" {
                    institutional_relations.push(format!(
                        "{} -[{}]-> {} ({})",
                        rel.source_id, rel.relation_type, rel.target_id, rel.notes
                    ));
                }
            }
            capacity_constraints.push(format!(
                "Faction '{}' operational tier is '{}' with {} roster member(s) and morale {}/100. Actions must stay within this physical capacity.",
                fac.name,
                fac.capacity_tier,
                fac.members.len(),
                fac.morale
            ));
            for (rk, rv) in &fac.resources {
                capacity_constraints.push(format!("Available faction resource '{rk}': {rv}"));
            }
        }
        if duration_hours > 0 {
            capacity_constraints.push(format!(
                "Bounded simulation window: {duration_hours} hour(s)."
            ));
        }

        // Only PUBLIC surrounding events (never leak gm_secret events into autonomy brief!)
        let surrounding_public_events: Vec<String> = self
            .db
            .list_recent_events(12)?
            .into_iter()
            .filter(|e| e.visibility == "public")
            .filter(|e| {
                resolved_loc.is_none()
                    || e.location_id == resolved_loc
                    || e.affected_entities
                        .iter()
                        .any(|ae| target_actor_ids.contains(ae))
            })
            .take(8)
            .map(|e| format!("[#{} | {}] {}", e.seq, e.world_time, e.summary))
            .collect();

        Ok(AutonomyDossier {
            scope_type: scope_type.to_string(),
            world_time: meta.clock.format_short(),
            duration_hours,
            location_id: resolved_loc,
            faction,
            actors: actor_briefs,
            reachable_places: reachable_places.into_iter().collect(),
            projected_upkeep,
            institutional_relations,
            surrounding_public_events,
            capacity_constraints,
            allowed_claim_ids: allowed_claims_set.into_iter().collect(),
        })
    }

    /// Phase B (`mode: "commit"`): Validates every proposed action against actual resources,
    /// alive status, and epistemic knowledge boundaries BEFORE atomically committing to SQLite!
    pub fn commit_autonomy_turn(
        &self,
        req: AutonomyCommitRequest,
    ) -> Result<(serde_json::Value, WorldEvent)> {
        // 1. Validate faction resources BEFORE mutating anything (atomic guard — zero resource hallucination!)
        let mut faction_opt = match req.faction_id.as_deref().filter(|s| !s.trim().is_empty()) {
            Some(fid) => Some(self.get_faction(fid)?),
            None => None,
        };
        if let Some(ref fac) = faction_opt {
            for rd in &req.faction_resource_deltas {
                let cur = fac.resources.get(&rd.resource).copied().unwrap_or(0);
                if cur + rd.delta < 0 && !req.allow_debt {
                    bail!(
                        "Autonomy validation failed: faction '{}' only has {} of '{}', cannot apply delta {} (no silent resource creation; pass allow_debt=true to incur debt).",
                        fac.name,
                        cur,
                        rd.resource,
                        rd.delta
                    );
                }
            }
        }

        // 2. Validate every action's actor status AND epistemic knowledge bounds!
        let mut all_actors = Vec::new();
        for raw_aid in &req.actor_ids {
            if let Ok(cid) = resolve_character_id(&self.db, raw_aid) {
                if !all_actors.contains(&cid) {
                    all_actors.push(cid);
                }
            }
        }
        for act in &req.actions {
            let cid = resolve_character_id(&self.db, &act.actor_id)?;
            if !all_actors.contains(&cid) {
                all_actors.push(cid.clone());
            }
            let proj = load_character_projection(&self.db, &cid, None)?;
            if proj.current.alive_status.eq_ignore_ascii_case("deceased")
                || proj.current.alive_status.eq_ignore_ascii_case("dead")
            {
                bail!("Autonomy validation failed: actor '{cid}' is deceased and cannot act.");
            }
            for claim_id in &act.relied_on_claim_ids {
                let cslug = slugify(claim_id);
                if self.db.get_actor_belief(&cslug, &cid)?.is_none() {
                    bail!(
                        "Epistemic guard blocked action by '{cid}': actor does NOT know claim '{cslug}'. NPCs cannot act on GM secrets or unlearned facts!"
                    );
                }
            }
        }

        // 3. Apply optional world clock advance
        let mut sub_events = req.causal_event_ids.clone();
        if req.advance_world_clock && req.duration_hours > 0 {
            let (_, _, ev) = self.advance_time(
                req.duration_hours * 60,
                None,
                Some(format!(
                    "Autonomy window ({}h, {})",
                    req.duration_hours, req.scope_type
                )),
            )?;
            sub_events.push(ev.seq);
        }

        // 4. Commit validated faction updates
        if let Some(ref mut fac) = faction_opt {
            for rd in &req.faction_resource_deltas {
                let cur = fac.resources.get(&rd.resource).copied().unwrap_or(0);
                fac.resources.insert(rd.resource.clone(), cur + rd.delta);
            }
            if let Some(md) = req.morale_delta {
                fac.morale = (fac.morale + md).clamp(0, 100);
            }
            for c in &req.add_internal_conflicts {
                if !c.trim().is_empty() && !fac.internal_conflicts.contains(c) {
                    fac.internal_conflicts.push(c.clone());
                }
            }
            for c in &req.resolve_internal_conflicts {
                fac.internal_conflicts
                    .retain(|x| !x.eq_ignore_ascii_case(c));
            }
            for gu in &req.goal_updates {
                if slugify(&gu.owner_id) == fac.id {
                    let gslug = slugify(&gu.goal_id);
                    if let Some(g) = fac.objectives.iter_mut().find(|o| o.goal_id == gslug) {
                        if let Some(d) = gu.progress_delta {
                            g.progress += d;
                        }
                        if let Some(ref st) = gu.set_status {
                            g.status = st.clone();
                        }
                        if !gu.notes.is_empty() {
                            g.notes = gu.notes.clone();
                        }
                    }
                }
            }
            let (_, fev) = self.upsert_faction(fac.clone(), "Autonomy turn committed")?;
            sub_events.push(fev.seq);
        }

        // 5. Commit character resource & structured goal updates
        for crd in &req.character_resource_deltas {
            let (_, cev) = self.modify_resource(
                &crd.character_id,
                &crd.resource,
                Some(crd.delta),
                None,
                None,
                None,
                "Off-screen autonomy activity",
            )?;
            sub_events.push(cev.seq);
        }
        for gu in &req.goal_updates {
            if faction_opt
                .as_ref()
                .is_some_and(|f| slugify(&gu.owner_id) == f.id)
            {
                continue;
            }
            if let Ok(cid) = resolve_character_id(&self.db, &gu.owner_id) {
                let mut ext = self.get_character_profile(&cid)?;
                let gslug = slugify(&gu.goal_id);
                if let Some(g) = ext.structured_goals.iter_mut().find(|o| o.goal_id == gslug) {
                    if let Some(d) = gu.progress_delta {
                        g.progress += d;
                    }
                    if let Some(ref st) = gu.set_status {
                        g.status = st.clone();
                    }
                    if !gu.notes.is_empty() {
                        g.notes = gu.notes.clone();
                    }
                    ext.updated_at_world_time = self.db.get_campaign_meta()?.clock.format_short();
                    self.db.upsert_character_profile(&ext)?;
                }
            }
        }

        // 6. Log causal summary event
        let summary = if !req.summary.trim().is_empty() {
            req.summary.clone()
        } else {
            let act_lines: Vec<String> = req
                .actions
                .iter()
                .map(|a| format!("{}: {}", a.actor_id, a.action))
                .collect();
            format!(
                "Autonomy [{} | {}h]: {}",
                req.scope_type,
                req.duration_hours,
                if act_lines.is_empty() {
                    "Upkeep & goals updated".to_string()
                } else {
                    act_lines.join("; ")
                }
            )
        };
        let mut affected = all_actors.clone();
        if let Some(ref fac) = faction_opt {
            affected.push(fac.id.clone());
        }
        let loc = req
            .location_id
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(|l| resolve_place_id(&self.db, l).unwrap_or_else(|_| slugify(l)));

        let ev = self.db.append_event_causal(
            loc,
            affected,
            summary.clone(),
            EventPayload::AutonomySimulated {
                scope_type: req.scope_type,
                faction_id: faction_opt.as_ref().map(|f| f.id.clone()),
                actor_ids: all_actors,
                duration_hours: req.duration_hours,
                actions_count: req.actions.len(),
                summary,
            },
            EventCausalMeta {
                actor_id: None,
                causal_event_ids: sub_events,
                visibility: "public".to_string(),
            },
        )?;
        self.maybe_compile()?;
        Ok((
            serde_json::json!({
                "committed": true,
                "event_seq": ev.seq,
                "actions_committed": req.actions.len(),
                "faction": faction_opt
            }),
            ev,
        ))
    }

    pub(crate) fn all_world_routes_merged(
        &self,
        all_places: &std::collections::BTreeMap<String, PlaceProjection>,
    ) -> Vec<TravelRoute> {
        let mut routes = self.db.list_travel_routes().unwrap_or_default();
        let existing_pairs: std::collections::BTreeSet<(String, String)> = routes
            .iter()
            .flat_map(|r| {
                let mut pairs = vec![(r.from_place_id.clone(), r.to_place_id.clone())];
                if r.bidirectional {
                    pairs.push((r.to_place_id.clone(), r.from_place_id.clone()));
                }
                pairs
            })
            .collect();
        for synth in synthesize_routes_from_places(all_places) {
            if !existing_pairs.contains(&(synth.from_place_id.clone(), synth.to_place_id.clone())) {
                routes.push(synth);
            }
        }
        routes
    }

    pub(crate) fn npc_is_mobile_alive(proj: &CharacterProjection) -> bool {
        if proj.baseline.kind.eq_ignore_ascii_case("pc") {
            return false;
        }
        let st = proj.current.alive_status.to_lowercase();
        !matches!(
            st.as_str(),
            "dead"
                | "deceased"
                | "incapacitated"
                | "imprisoned"
                | "missing"
                | "coma"
                | "unconscious"
        )
    }

    pub(crate) fn infer_npc_mobility_mode(
        proj: &CharacterProjection,
        profile: &CharacterProfileExt,
        faction_leaders: &std::collections::BTreeSet<String>,
        auto_include_prominent: bool,
    ) -> Option<(String, Vec<String>)> {
        if !Self::npc_is_mobile_alive(proj) {
            return None;
        }
        let mode_l = profile.mobility.mobility_mode.trim().to_lowercase();
        if mode_l == "stationary" {
            return None;
        }
        if mode_l != "auto" && !mode_l.is_empty() {
            let purposes = if !profile.mobility.purposes.is_empty() {
                profile.mobility.purposes.clone()
            } else {
                default_purposes_for_mode(&mode_l)
            };
            return Some((mode_l, purposes));
        }

        let explicit = profile.mobility.prominent
            || profile.mobility.active_trip.is_some()
            || !profile.mobility.preferred_destinations.is_empty();

        if !explicit && !auto_include_prominent {
            return None;
        }

        let hay = format!(
            "{} {} {} {} {} {}",
            proj.baseline.title,
            proj.baseline.archetype,
            proj.baseline.tags.join(" "),
            profile.occupation,
            profile.social_class,
            proj.baseline.faction
        )
        .to_lowercase();

        let inferred = if hay.contains("merchant")
            || hay.contains("trader")
            || hay.contains("guildmaster")
            || hay.contains("factor")
            || hay.contains("caravan")
            || hay.contains("broker")
            || hay.contains("quartermaster")
            || hay.contains("smuggler")
        {
            "business_circuit"
        } else if hay.contains("envoy")
            || hay.contains("diplomat")
            || hay.contains("ambassador")
            || hay.contains("magistrate")
            || hay.contains("prefect")
            || hay.contains("lord")
            || hay.contains("noble")
            || hay.contains("councilor")
            || hay.contains("archivist")
            || hay.contains("scholar")
            || hay.contains("emissary")
        {
            "networking_envoy"
        } else if hay.contains("elder")
            || hay.contains("sect master")
            || hay.contains("abbot")
            || hay.contains("commander")
            || hay.contains("captain")
            || hay.contains("inspector")
            || hay.contains("warden")
            || hay.contains("steward")
            || hay.contains("marshal")
            || faction_leaders.contains(&proj.baseline.id)
        {
            "inspector"
        } else if hay.contains("wanderer")
            || hay.contains("courier")
            || hay.contains("messenger")
            || hay.contains("scout")
            || hay.contains("mercenary")
            || hay.contains("peddler")
            || hay.contains("bard")
            || hay.contains("ronin")
        {
            "wanderer"
        } else if explicit {
            "business_circuit"
        } else {
            return None;
        };

        let purposes = if !profile.mobility.purposes.is_empty() {
            profile.mobility.purposes.clone()
        } else {
            default_purposes_for_mode(inferred)
        };
        Some((inferred.to_string(), purposes))
    }

    #[allow(clippy::field_reassign_with_default)]
    pub(crate) fn append_event_vis(
        &self,
        visibility: &str,
        location_id: Option<String>,
        affected_entities: Vec<String>,
        summary: String,
        payload: EventPayload,
    ) -> Result<WorldEvent> {
        let mut meta = EventCausalMeta::default();
        meta.visibility = if visibility.trim().is_empty() {
            "public".to_string()
        } else {
            visibility.trim().to_string()
        };
        self.db
            .append_event_causal(location_id, affected_entities, summary, payload, meta)
    }

    pub(crate) fn move_character_vis(
        &self,
        character_id: &str,
        to_place_id: &str,
        travel_notes: &str,
        visibility: &str,
    ) -> Result<(CharacterProjection, WorldEvent)> {
        let cid = resolve_character_id(&self.db, character_id)?;
        let pid = resolve_place_id(&self.db, to_place_id).unwrap_or_else(|_| slugify(to_place_id));
        let proj = load_character_projection(&self.db, &cid, None)?;
        let from_place = proj.current.current_location.clone();

        let mut affected = vec![cid.clone(), pid.clone()];
        if let Some(ref fp) = from_place {
            affected.push(fp.clone());
        }
        let summary = format!(
            "{} traveled from {} to {}{}",
            proj.baseline.name,
            from_place.as_deref().unwrap_or("unknown"),
            pid,
            if travel_notes.is_empty() {
                String::new()
            } else {
                format!(" ({travel_notes})")
            }
        );

        let ev = self.append_event_vis(
            visibility,
            Some(pid.clone()),
            affected,
            summary,
            EventPayload::CharacterMoved {
                character_id: cid.clone(),
                from_place,
                to_place: pid,
                travel_notes: travel_notes.to_string(),
            },
        )?;
        self.maybe_compile()?;
        Ok((load_character_projection(&self.db, &cid, None)?, ev))
    }

    pub fn configure_npc_mobility(
        &self,
        character_id: &str,
        args: &serde_json::Value,
    ) -> Result<serde_json::Value> {
        let cid = resolve_character_id(&self.db, character_id)?;
        let proj = load_character_projection(&self.db, &cid, None)?;
        let mut profile = self.get_character_profile(&cid)?;
        let m = &mut profile.mobility;

        if let Some(p) = args.get("prominent").and_then(|v| v.as_bool()) {
            m.prominent = p;
        }
        if let Some(mode) = args.get("mobility_mode").and_then(|v| v.as_str()) {
            m.mobility_mode = mode.trim().to_lowercase();
            if m.mobility_mode != "stationary" && args.get("prominent").is_none() {
                m.prominent = true;
            }
        }
        if let Some(vis) = args.get("visibility").and_then(|v| v.as_str()) {
            let v = vis.trim().to_lowercase();
            if matches!(v.as_str(), "public" | "gm_secret") {
                m.visibility = v;
            }
        }
        if let Some(role) = args.get("narrative_role").and_then(|v| v.as_str()) {
            let r = role.trim().to_lowercase();
            m.narrative_role = r.clone();
            if !r.is_empty() {
                if args.get("prominent").is_none() && m.mobility_mode != "stationary" {
                    m.prominent = true;
                }
                if args.get("gm_convergence_alert").is_none() {
                    m.gm_convergence_alert = true;
                }
            }
        }
        if let Some(strat) = args.get("roam_strategy").and_then(|v| v.as_str()) {
            let s = strat.trim().to_lowercase();
            if matches!(s.as_str(), "circuit" | "weighted_random" | "map_roam") {
                m.roam_strategy = s;
            }
        }
        if let Some(gid) = args.get("roam_grid_id").and_then(|v| v.as_str()) {
            let trimmed = gid.trim();
            m.roam_grid_id = if trimmed.is_empty() {
                None
            } else {
                Some(slugify(trimmed))
            };
        }
        if let Some(arr) = args.get("roam_terrains").and_then(|v| v.as_array()) {
            m.roam_terrains = arr
                .iter()
                .filter_map(|v| v.as_str().map(|s| s.trim().to_lowercase()))
                .filter(|s| !s.is_empty())
                .collect();
        }
        if let Some(w) = args.get("wild_roam_chance").and_then(|v| v.as_u64()) {
            m.wild_roam_chance = (w.min(100)) as u8;
        }
        if let Some(b) = args.get("pc_proximity_bias").and_then(|v| v.as_u64()) {
            m.pc_proximity_bias = (b.min(100)) as u8;
        }
        if let Some(a) = args.get("gm_convergence_alert").and_then(|v| v.as_bool()) {
            m.gm_convergence_alert = a;
        }
        if let Some(r_km) = args.get("convergence_radius_km").and_then(|v| v.as_f64()) {
            if r_km.is_finite() {
                m.convergence_radius_km = r_km.clamp(1.0, 500.0);
            }
        }
        if let Some(alias) = args.get("incognito_alias").and_then(|v| v.as_str()) {
            let t = alias.trim();
            m.incognito_alias = if t.is_empty() {
                None
            } else {
                Some(t.to_string())
            };
        }
        if let Some(conv_val) = args.get("conveyance") {
            if conv_val.is_null() {
                m.conveyance = None;
            } else if let Some(obj) = conv_val.as_object() {
                let mut cur = m.conveyance.clone().unwrap_or(TravelConveyance {
                    label: String::new(),
                    speed_kmh: None,
                    offroad_capable: false,
                    signature: "discreet".to_string(),
                });
                if let Some(lbl) = obj.get("label").and_then(|v| v.as_str()) {
                    cur.label = lbl.trim().to_string();
                }
                if let Some(spd) = obj.get("speed_kmh") {
                    cur.speed_kmh = spd.as_f64().filter(|v| v.is_finite() && *v >= 0.5);
                }
                if let Some(off) = obj.get("offroad_capable").and_then(|v| v.as_bool()) {
                    cur.offroad_capable = off;
                }
                if let Some(sig) = obj.get("signature").and_then(|v| v.as_str()) {
                    let s = sig.trim().to_lowercase();
                    if matches!(s.as_str(), "conspicuous" | "discreet" | "clandestine") {
                        cur.signature = s;
                    }
                }
                m.conveyance = Some(cur);
            }
        } else if let Some(lbl) = args.get("conveyance_label").and_then(|v| v.as_str()) {
            let trimmed = lbl.trim();
            if trimmed.is_empty() {
                m.conveyance = None;
            } else {
                let mut cur = m.conveyance.clone().unwrap_or(TravelConveyance {
                    label: String::new(),
                    speed_kmh: None,
                    offroad_capable: false,
                    signature: "discreet".to_string(),
                });
                cur.label = trimmed.to_string();
                if let Some(spd) = args.get("conveyance_speed_kmh").and_then(|v| v.as_f64()) {
                    if spd.is_finite() && spd >= 0.5 {
                        cur.speed_kmh = Some(spd);
                    }
                }
                if let Some(off) = args.get("conveyance_offroad").and_then(|v| v.as_bool()) {
                    cur.offroad_capable = off;
                }
                if let Some(sig) = args.get("conveyance_signature").and_then(|v| v.as_str()) {
                    let s = sig.trim().to_lowercase();
                    if matches!(s.as_str(), "conspicuous" | "discreet" | "clandestine") {
                        cur.signature = s;
                    }
                }
                m.conveyance = Some(cur);
            }
        }
        if let Some(home) = args.get("home_place_id").and_then(|v| v.as_str()) {
            let trimmed = home.trim();
            m.home_place_id = if trimmed.is_empty() {
                None
            } else {
                Some(resolve_place_id(&self.db, trimmed).unwrap_or_else(|_| slugify(trimmed)))
            };
        } else if m.home_place_id.is_none() {
            m.home_place_id = proj
                .current
                .current_location
                .clone()
                .or_else(|| proj.baseline.initial_location.clone());
        }
        if let Some(arr) = args
            .get("preferred_destinations")
            .and_then(|v| v.as_array())
        {
            m.preferred_destinations = arr
                .iter()
                .filter_map(|v| v.as_str().map(str::trim).filter(|s| !s.is_empty()))
                .map(|s| resolve_place_id(&self.db, s).unwrap_or_else(|_| slugify(s)))
                .collect();
        }
        if let Some(arr) = args.get("purposes").and_then(|v| v.as_array()) {
            m.purposes = arr
                .iter()
                .filter_map(|v| v.as_str().map(|s| s.trim().to_string()))
                .filter(|s| !s.is_empty())
                .collect();
        }
        if let Some(d) = args.get("trip_cadence_days").and_then(|v| v.as_u64()) {
            m.trip_cadence_days = (d as u32).max(1);
        }
        if let Some(d) = args.get("stay_duration_days").and_then(|v| v.as_u64()) {
            m.stay_duration_days = (d as u32).max(1);
        }
        if let Some(sp) = args.get("travel_speed_mode").and_then(|v| v.as_str()) {
            if !sp.trim().is_empty() {
                m.travel_speed_mode = sp.trim().to_lowercase();
            }
        }
        if let Some(arr) = args.get("entourage_ids").and_then(|v| v.as_array()) {
            m.entourage_ids = arr
                .iter()
                .filter_map(|v| v.as_str().map(str::trim).filter(|s| !s.is_empty()))
                .map(|s| resolve_character_id(&self.db, s).unwrap_or_else(|_| slugify(s)))
                .collect();
        }
        if let Some(st) = args.get("current_status").and_then(|v| v.as_str()) {
            m.current_status = st.trim().to_lowercase();
            if m.current_status == "at_home" {
                m.active_trip = None;
                m.current_grid_pos = None;
                m.current_excursion_note = None;
                m.excursions_since_home = 0;
            }
        }
        if let Some(gp_val) = args.get("current_grid_pos") {
            if gp_val.is_null() {
                m.current_grid_pos = None;
            } else if let Ok(gp) = serde_json::from_value::<GridPosition>(gp_val.clone()) {
                m.current_grid_pos = Some(gp);
            }
        }
        if let Some(note) = args.get("current_excursion_note").and_then(|v| v.as_str()) {
            let t = note.trim();
            m.current_excursion_note = if t.is_empty() {
                None
            } else {
                Some(t.to_string())
            };
        }

        let now = self.db.get_campaign_meta()?.clock.format_short();
        profile.updated_at_world_time = now;
        self.db.upsert_character_profile(&profile)?;
        let vis = profile.mobility.visibility.clone();
        let summary = format!(
            "Configured mobility for {} [prominent={}, mode={}, role={}, vis={}, strategy={}, home={}, stops={}]",
            proj.baseline.name,
            profile.mobility.prominent,
            profile.mobility.mobility_mode,
            if profile.mobility.narrative_role.is_empty() {
                "none"
            } else {
                profile.mobility.narrative_role.as_str()
            },
            vis,
            profile.mobility.roam_strategy,
            profile
                .mobility
                .home_place_id
                .as_deref()
                .unwrap_or("none"),
            profile.mobility.preferred_destinations.len()
        );
        let ev = self.append_event_vis(
            &vis,
            proj.current.current_location,
            vec![cid.clone()],
            summary.clone(),
            EventPayload::CharacterProfileUpdated {
                character_id: cid.clone(),
                fields_updated: vec!["mobility".to_string()],
            },
        )?;
        self.maybe_compile()?;
        Ok(serde_json::json!({
            "event_seq": ev.seq,
            "summary": summary,
            "character_id": cid,
            "mobility": profile.mobility
        }))
    }

    pub fn dispatch_npc_trip(
        &self,
        character_id: &str,
        destination_place_id: &str,
        purpose: &str,
        details: &str,
        stay_duration_days: Option<u32>,
        transport_mode: Option<&str>,
    ) -> Result<serde_json::Value> {
        self.dispatch_npc_trip_ext(
            character_id,
            destination_place_id,
            purpose,
            details,
            stay_duration_days,
            transport_mode,
            None,
            None,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn dispatch_npc_trip_ext(
        &self,
        character_id: &str,
        destination_place_id: &str,
        purpose: &str,
        details: &str,
        stay_duration_days: Option<u32>,
        transport_mode: Option<&str>,
        target_grid_pos: Option<GridPosition>,
        uncharted_label: Option<&str>,
        visibility_override: Option<&str>,
    ) -> Result<serde_json::Value> {
        let cid = resolve_character_id(&self.db, character_id)?;
        let proj = load_character_projection(&self.db, &cid, None)?;
        if !Self::npc_is_mobile_alive(&proj) {
            bail!(
                "Character '{}' ({}, {}) cannot be dispatched on an autonomous NPC trip",
                proj.baseline.name,
                proj.baseline.kind,
                proj.current.alive_status
            );
        }
        let origin = proj
            .current
            .current_location
            .clone()
            .or_else(|| proj.baseline.initial_location.clone())
            .ok_or_else(|| anyhow!("Character '{}' has no current location to depart from", cid))?;

        let meta = self.db.get_campaign_meta()?;
        let all_places = load_all_place_projections(&self.db, None)?;
        let routes = self.all_world_routes_merged(&all_places);
        let mut profile = self.get_character_profile(&cid)?;
        let mode = transport_mode
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.to_lowercase())
            .unwrap_or_else(|| profile.mobility.travel_speed_mode.clone());
        let vis = visibility_override
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.to_lowercase())
            .unwrap_or_else(|| profile.mobility.visibility.clone());

        let clean_uncharted = uncharted_label
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string());

        let (dest, waypoints, travel_hours, detour_note, resolved_grid_pos) = if let Some(mut gp) =
            target_grid_pos
        {
            let grid = self
                .db
                .get_map_grid(&slugify(&gp.grid_id))?
                .ok_or_else(|| anyhow!("Map grid '{}' not found", gp.grid_id))?;
            gp.grid_id = grid.id.clone();
            let cells = self.db.list_map_cells(&grid.id)?;
            if let Some(cell) = cells.iter().find(|c| c.x == gp.x && c.y == gp.y) {
                if gp.terrain.trim().is_empty() {
                    gp.terrain = cell.terrain.clone();
                }
                if gp.label.trim().is_empty() {
                    gp.label = cell.label.clone();
                }
            }
            if gp.terrain.trim().is_empty() {
                gp.terrain = grid.default_terrain.clone();
            }
            let cell_km = grid_cell_scale_km(&grid.cell_scale_label).unwrap_or(5.0);
            let all_grids = self.db.list_map_grids().unwrap_or_default();
            let origin_settlement =
                self.resolve_place_parent_settlement(&origin, &all_places, &routes, &all_grids);
            let from_xy = profile
                .mobility
                .current_grid_pos
                .as_ref()
                .filter(|cur| cur.grid_id == grid.id)
                .map(|cur| (cur.x, cur.y))
                .or_else(|| {
                    cells
                        .iter()
                        .find(|c| {
                            c.place_id.as_deref() == Some(origin.as_str())
                                || c.place_id.as_deref() == Some(origin_settlement.as_str())
                        })
                        .map(|c| (c.x, c.y))
                })
                .unwrap_or(((grid.width / 2) as i32, (grid.height / 2) as i32));
            let hours = Self::estimate_grid_travel_hours(
                from_xy,
                (gp.x, gp.y),
                cell_km,
                &gp.terrain,
                &profile.mobility,
            );
            let anchor_dest = if !destination_place_id.trim().is_empty() {
                resolve_place_id(&self.db, destination_place_id)
                    .unwrap_or_else(|_| slugify(destination_place_id))
            } else {
                format!("wild:{}:{}:{}", gp.grid_id, gp.x, gp.y)
            };
            (anchor_dest, Vec::new(), hours, String::new(), Some(gp))
        } else if let Some(ref ul) = clean_uncharted {
            let speed = effective_travel_speed_kmh(
                &mode,
                profile
                    .mobility
                    .conveyance
                    .as_ref()
                    .and_then(|c| c.speed_kmh),
            );
            let est_h = ((120.0 / speed.max(1.0)).ceil() as u64).clamp(6, 72);
            let anchor_dest = if !destination_place_id.trim().is_empty() {
                resolve_place_id(&self.db, destination_place_id)
                    .unwrap_or_else(|_| slugify(destination_place_id))
            } else {
                format!("uncharted:{}", slugify(ul))
            };
            (anchor_dest, Vec::new(), est_h, String::new(), None)
        } else {
            let dest = resolve_place_id(&self.db, destination_place_id)?;
            if origin == dest && profile.mobility.current_grid_pos.is_none() {
                bail!("'{}' is already at '{}'", proj.baseline.name, dest);
            }
            if let Some((legs, _km, hours_f)) = compute_shortest_route(
                &routes,
                &origin,
                &dest,
                &mode,
                &meta.clock.season,
                &meta.clock.global_weather,
                1.0,
                false,
            ) {
                let mut detour_note = String::new();
                let direct_closed = routes.iter().any(|r| {
                    ((r.from_place_id == origin && r.to_place_id == dest)
                        || (r.bidirectional && r.from_place_id == dest && r.to_place_id == origin))
                        && (r.status.eq_ignore_ascii_case("blocked")
                            || r.status.eq_ignore_ascii_case("destroyed"))
                });
                if direct_closed {
                    detour_note = format!("Detoured around closed direct road {origin} -> {dest}");
                }
                let travel_hours = Self::adjust_hours_for_conveyance(hours_f, &profile.mobility);
                let waypoints: Vec<String> = legs.iter().map(|l| l.to_place_id.clone()).collect();
                (dest, waypoints, travel_hours, detour_note, None)
            } else if let Some(ref gid) = profile.mobility.roam_grid_id {
                // Fallback: map-grid overland travel for speculative/unrouted settlements on the same regional map
                let grid = self
                    .db
                    .get_map_grid(gid)?
                    .ok_or_else(|| anyhow!("No open travel route from '{origin}' to '{dest}'"))?;
                let cells = self.db.list_map_cells(&grid.id)?;
                let all_grids = self.db.list_map_grids().unwrap_or_default();
                let origin_s =
                    self.resolve_place_parent_settlement(&origin, &all_places, &routes, &all_grids);
                let dest_s =
                    self.resolve_place_parent_settlement(&dest, &all_places, &routes, &all_grids);
                let from_xy = profile
                    .mobility
                    .current_grid_pos
                    .as_ref()
                    .filter(|cur| cur.grid_id == grid.id)
                    .map(|cur| (cur.x, cur.y))
                    .or_else(|| {
                        cells
                            .iter()
                            .find(|c| {
                                c.place_id.as_deref() == Some(origin.as_str())
                                    || c.place_id.as_deref() == Some(origin_s.as_str())
                            })
                            .map(|c| (c.x, c.y))
                    });
                let to_cell = cells.iter().find(|c| {
                    c.place_id.as_deref() == Some(dest.as_str())
                        || c.place_id.as_deref() == Some(dest_s.as_str())
                });
                if let (Some(fxy), Some(tc)) = (from_xy, to_cell) {
                    let cell_km = grid_cell_scale_km(&grid.cell_scale_label).unwrap_or(5.0);
                    let hours = Self::estimate_grid_travel_hours(
                        fxy,
                        (tc.x, tc.y),
                        cell_km,
                        &tc.terrain,
                        &profile.mobility,
                    );
                    (
                        dest,
                        Vec::new(),
                        hours,
                        "Overland transit via regional map".to_string(),
                        None,
                    )
                } else {
                    bail!(
                            "No open travel route exists from '{origin}' to '{dest}' (all connecting routes may be blocked/destroyed)"
                        );
                }
            } else {
                bail!(
                        "No open travel route exists from '{origin}' to '{dest}' (all connecting routes may be blocked/destroyed)"
                    );
            }
        };

        let now_h = meta.clock.total_hours();
        let eta_h = now_h + (travel_hours as i64);
        let eta_clock = meta.clock.clock_after_hours(travel_hours);
        let stay_days = stay_duration_days.unwrap_or(profile.mobility.stay_duration_days.max(1));
        let ret_h = eta_h + (stay_days as i64) * 24;
        let ret_clock = eta_clock.clock_after_hours((stay_days as u64) * 24);
        let clean_purpose = if purpose.trim().is_empty() {
            "business".to_string()
        } else {
            purpose.trim().to_string()
        };

        let trip = NpcTripState {
            origin_place_id: origin.clone(),
            destination_place_id: dest.clone(),
            route_waypoints: waypoints,
            purpose: clean_purpose.clone(),
            details: details.trim().to_string(),
            departed_at_world_time: meta.clock.format_short(),
            departed_total_hours: now_h,
            eta_world_time: eta_clock.format_short(),
            eta_total_hours: eta_h,
            return_after_total_hours: ret_h,
            return_after_world_time: ret_clock.format_short(),
            transport_mode: mode.clone(),
            detour_note: detour_note.clone(),
            visibility: vis.clone(),
            target_grid_pos: resolved_grid_pos.clone(),
            uncharted_label: clean_uncharted.clone(),
        };

        if profile.mobility.home_place_id.is_none() {
            profile.mobility.home_place_id = Some(origin.clone());
        }
        profile.mobility.prominent = true;
        profile.mobility.current_status = "in_transit".to_string();
        profile.mobility.active_trip = Some(trip.clone());
        profile.updated_at_world_time = meta.clock.format_short();
        self.db.upsert_character_profile(&profile)?;

        let dest_disp = if let Some(ref gp) = resolved_grid_pos {
            format!("grid `{}` ({},{}) [{}]", gp.grid_id, gp.x, gp.y, gp.terrain)
        } else if let Some(ref ul) = clean_uncharted {
            format!("uncharted: {ul}")
        } else {
            dest.clone()
        };
        let conv_disp = profile
            .mobility
            .conveyance
            .as_ref()
            .filter(|c| !c.label.trim().is_empty())
            .map(|c| c.label.trim().to_string())
            .unwrap_or_else(|| mode.clone());
        let summary = format!(
            "{} departed {} for {} ({}, ~{}h via {}, ETA {}){}{}",
            proj.baseline.name,
            origin,
            dest_disp,
            clean_purpose,
            travel_hours,
            conv_disp,
            trip.eta_world_time,
            if details.trim().is_empty() {
                String::new()
            } else {
                format!(" — {}", details.trim())
            },
            if detour_note.is_empty() {
                String::new()
            } else {
                format!(" [{detour_note}]")
            }
        );
        let ev = self.append_event_vis(
            &vis,
            Some(origin.clone()),
            vec![cid.clone(), origin, dest],
            summary.clone(),
            EventPayload::NarrativeEvent {
                title: format!(
                    "{}Departure: {} ({})",
                    if vis == "gm_secret" { "[Covert] " } else { "" },
                    proj.baseline.name,
                    clean_purpose
                ),
                details: summary.clone(),
                tags: vec!["npc_movement".into(), clean_purpose],
            },
        )?;
        self.maybe_compile()?;
        Ok(serde_json::json!({
            "event_seq": ev.seq,
            "summary": summary,
            "character_id": cid,
            "visibility": vis,
            "trip": trip
        }))
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn resolve_npc_arrival(
        &self,
        cid: &str,
        proj_name: &str,
        profile: &mut CharacterProfileExt,
        now_h: i64,
        now_str: &str,
        all_chars: &std::collections::BTreeMap<String, CharacterProjection>,
        all_places: &std::collections::BTreeMap<String, PlaceProjection>,
    ) -> Result<serde_json::Value> {
        let trip = profile
            .mobility
            .active_trip
            .clone()
            .ok_or_else(|| anyhow!("No active trip to resolve on '{cid}'"))?;
        let is_covert =
            trip.visibility.eq_ignore_ascii_case("gm_secret") || profile.mobility.is_covert();
        let vis = if is_covert { "gm_secret" } else { "public" };
        let is_wild_or_uncharted = trip.target_grid_pos.is_some() || trip.uncharted_label.is_some();
        let dest = trip.destination_place_id.clone();
        let dest_name = if let Some(ref gp) = trip.target_grid_pos {
            if !gp.label.trim().is_empty() {
                format!("{} ({},{})", gp.label.trim(), gp.x, gp.y)
            } else {
                format!("{} wilds ({},{})", gp.terrain, gp.x, gp.y)
            }
        } else if let Some(ref ul) = trip.uncharted_label {
            ul.clone()
        } else {
            all_places
                .get(&dest)
                .map(|p| p.baseline.name.clone())
                .unwrap_or_else(|| dest.clone())
        };

        let mut engagement_opt = None;
        let mut rumor_shared: Option<String> = None;

        if trip.purpose.eq_ignore_ascii_case("return_home") {
            let move_reason = format!("Returned home to {dest_name}");
            let _ = self.move_character_vis(cid, &dest, &move_reason, vis);
            for eid in &profile.mobility.entourage_ids {
                if all_chars
                    .get(eid)
                    .map(Self::npc_is_mobile_alive)
                    .unwrap_or(false)
                {
                    let _ = self.move_character_vis(
                        eid,
                        &dest,
                        &format!("Accompanying {proj_name}"),
                        vis,
                    );
                }
            }
            profile.mobility.current_status = "at_home".to_string();
            profile.mobility.active_trip = None;
            profile.mobility.current_grid_pos = None;
            profile.mobility.current_excursion_note = None;
            profile.mobility.excursions_since_home = 0;
            profile.mobility.last_trip_ended_total_hours = Some(now_h);
        } else if is_wild_or_uncharted {
            // Wilderness or uncharted frontier foray: DO NOT fabricate canon places on the map!
            profile.mobility.current_status = "roaming_wild".to_string();
            profile.mobility.current_grid_pos = trip.target_grid_pos.clone();
            profile.mobility.excursions_since_home =
                profile.mobility.excursions_since_home.saturating_add(1);
            let conv_note = profile
                .mobility
                .conveyance
                .as_ref()
                .filter(|c| !c.label.trim().is_empty())
                .map(|c| format!(" ({})", c.label.trim()))
                .unwrap_or_default();
            let note = if trip.details.is_empty() {
                format!("{} in {dest_name}{conv_note}", trip.purpose)
            } else {
                format!(
                    "{} in {dest_name}{conv_note} — {}",
                    trip.purpose, trip.details
                )
            };
            profile.mobility.current_excursion_note = Some(note.clone());

            let eng_summary = format!("{proj_name} halted at {dest_name} for {}", trip.purpose);
            let eng = NpcEngagement {
                world_time: now_str.to_string(),
                place_id: dest.clone(),
                purpose: trip.purpose.clone(),
                counterparts: Vec::new(),
                summary: eng_summary.clone(),
                visibility: vis.to_string(),
            };
            profile.mobility.recent_engagements.push(eng.clone());
            if profile.mobility.recent_engagements.len() > 10 {
                let drop_n = profile.mobility.recent_engagements.len() - 10;
                profile.mobility.recent_engagements.drain(0..drop_n);
            }
            let _ = self.append_event_vis(
                vis,
                None,
                vec![cid.to_string()],
                eng_summary.clone(),
                EventPayload::NarrativeEvent {
                    title: format!(
                        "{}Excursion Halted: {proj_name} @ {dest_name}",
                        if is_covert { "[Covert] " } else { "" }
                    ),
                    details: note,
                    tags: vec![
                        "npc_movement".into(),
                        "roaming_wild".into(),
                        trip.purpose.clone(),
                    ],
                },
            );
            engagement_opt = Some(eng);
        } else {
            // Move traveler + entourage into destination place
            let move_reason = format!(
                "Arrived for {}{}",
                trip.purpose,
                if trip.details.is_empty() {
                    String::new()
                } else {
                    format!(" ({})", trip.details)
                }
            );
            let _ = self.move_character_vis(cid, &dest, &move_reason, vis);
            for eid in &profile.mobility.entourage_ids {
                if all_chars
                    .get(eid)
                    .map(Self::npc_is_mobile_alive)
                    .unwrap_or(false)
                {
                    let _ = self.move_character_vis(
                        eid,
                        &dest,
                        &format!("Accompanying {proj_name}"),
                        vis,
                    );
                }
            }
            // Update current_grid_pos if this destination is anchored on roam_grid_id
            if let Some(ref gid) = profile.mobility.roam_grid_id {
                if let Ok(cells) = self.db.list_map_cells(gid) {
                    let all_grids = self.db.list_map_grids().unwrap_or_default();
                    let routes = self.all_world_routes_merged(all_places);
                    let dest_s = self
                        .resolve_place_parent_settlement(&dest, all_places, &routes, &all_grids);
                    if let Some(c) = cells.iter().find(|c| {
                        c.place_id.as_deref() == Some(dest.as_str())
                            || c.place_id.as_deref() == Some(dest_s.as_str())
                    }) {
                        profile.mobility.current_grid_pos = Some(GridPosition {
                            grid_id: gid.clone(),
                            x: c.x,
                            y: c.y,
                            terrain: c.terrain.clone(),
                            label: if c.label.is_empty() {
                                dest_name.clone()
                            } else {
                                c.label.clone()
                            },
                        });
                    }
                }
            }

            profile.mobility.current_status = "visiting".to_string();
            profile.mobility.excursions_since_home =
                profile.mobility.excursions_since_home.saturating_add(1);
            profile.mobility.current_excursion_note =
                Some(format!("Visiting {dest_name} for {}", trip.purpose));

            if is_covert {
                // Covert / incognito visits do NOT broadcast public networking engagements or rumors
                let alias_note = profile
                    .mobility
                    .incognito_alias
                    .as_deref()
                    .map(|a| format!(" (incognito as '{a}')"))
                    .unwrap_or_default();
                let eng_summary = format!(
                    "{proj_name} arrived discreetly in {dest_name}{alias_note} for {}",
                    trip.purpose
                );
                let eng = NpcEngagement {
                    world_time: now_str.to_string(),
                    place_id: dest.clone(),
                    purpose: trip.purpose.clone(),
                    counterparts: Vec::new(),
                    summary: eng_summary.clone(),
                    visibility: "gm_secret".to_string(),
                };
                profile.mobility.recent_engagements.push(eng.clone());
                if profile.mobility.recent_engagements.len() > 10 {
                    let drop_n = profile.mobility.recent_engagements.len() - 10;
                    profile.mobility.recent_engagements.drain(0..drop_n);
                }
                let _ = self.append_event_vis(
                    "gm_secret",
                    Some(dest.clone()),
                    vec![cid.to_string(), dest.clone()],
                    eng_summary.clone(),
                    EventPayload::NarrativeEvent {
                        title: format!("[Covert] Arrival: {proj_name} in {dest_name}"),
                        details: eng_summary,
                        tags: vec!["npc_movement".into(), "covert".into(), trip.purpose.clone()],
                    },
                );
                engagement_opt = Some(eng);
            } else {
                // Find counterparts present at destination for organic business / networking engagement
                let counterparts: Vec<(&String, &CharacterProjection)> = all_chars
                    .iter()
                    .filter(|(other_id, other_p)| {
                        other_id.as_str() != cid
                            && !profile.mobility.entourage_ids.contains(*other_id)
                            && Self::npc_is_mobile_alive(other_p)
                            && other_p.current.current_location.as_deref() == Some(dest.as_str())
                    })
                    .take(2)
                    .collect();

                let cp_ids: Vec<String> =
                    counterparts.iter().map(|(id, _)| (*id).clone()).collect();
                let cp_names: Vec<String> = counterparts
                    .iter()
                    .map(|(_, p)| p.baseline.name.clone())
                    .collect();

                let eng_summary = if !cp_names.is_empty() {
                    format!(
                        "{proj_name} arrived in {dest_name} for {} and networked with {}",
                        trip.purpose,
                        cp_names.join(" & ")
                    )
                } else {
                    format!(
                        "{proj_name} arrived in {dest_name} to conduct {} business",
                        trip.purpose
                    )
                };

                let eng = NpcEngagement {
                    world_time: now_str.to_string(),
                    place_id: dest.clone(),
                    purpose: trip.purpose.clone(),
                    counterparts: cp_ids.clone(),
                    summary: eng_summary.clone(),
                    visibility: "public".to_string(),
                };
                profile.mobility.recent_engagements.push(eng.clone());
                if profile.mobility.recent_engagements.len() > 10 {
                    let drop_n = profile.mobility.recent_engagements.len() - 10;
                    profile.mobility.recent_engagements.drain(0..drop_n);
                }

                // Record mirrored engagement on counterparts + organic rumor propagation (1 public claim max)
                let traveler_beliefs = self.db.list_beliefs_for_actor(cid).unwrap_or_default();
                let all_claims = self.db.list_knowledge_claims().unwrap_or_default();
                for cp_id in &cp_ids {
                    if let Ok(mut cp_prof) = self.get_character_profile(cp_id) {
                        cp_prof.mobility.recent_engagements.push(NpcEngagement {
                            world_time: now_str.to_string(),
                            place_id: dest.clone(),
                            purpose: trip.purpose.clone(),
                            counterparts: vec![cid.to_string()],
                            summary: eng_summary.clone(),
                            visibility: "public".to_string(),
                        });
                        if cp_prof.mobility.recent_engagements.len() > 10 {
                            let drop_n = cp_prof.mobility.recent_engagements.len() - 10;
                            cp_prof.mobility.recent_engagements.drain(0..drop_n);
                        }
                        cp_prof.updated_at_world_time = now_str.to_string();
                        let _ = self.db.upsert_character_profile(&cp_prof);
                    }

                    // Propagate up to 1 non-concealed public claim the traveler knows that the counterpart doesn't
                    if rumor_shared.is_none() && !traveler_beliefs.is_empty() {
                        let cp_known: std::collections::BTreeSet<String> = self
                            .db
                            .list_beliefs_for_actor(cp_id)
                            .unwrap_or_default()
                            .into_iter()
                            .map(|b| b.claim_id)
                            .collect();
                        for tb in &traveler_beliefs {
                            if tb.concealing
                                || tb.confidence < 55
                                || cp_known.contains(&tb.claim_id)
                            {
                                continue;
                            }
                            if let Some(cl) = all_claims.iter().find(|c| {
                                c.id == tb.claim_id
                                    && c.superseded_by_id.is_none()
                                    && c.visibility != "gm_secret"
                            }) {
                                let propagated = ActorBelief {
                                    claim_id: cl.id.clone(),
                                    actor_id: cp_id.clone(),
                                    perceived_claim: if tb.perceived_claim.is_empty() {
                                        cl.claim.clone()
                                    } else {
                                        tb.perceived_claim.clone()
                                    },
                                    stance: "believes".to_string(),
                                    confidence: tb.confidence.saturating_sub(10).max(40),
                                    source: format!("networked_with:{cid}"),
                                    source_trustworthy: Some(true),
                                    concealing: false,
                                    outdated: tb.outdated,
                                    learned_at_world_time: now_str.to_string(),
                                    notes: format!(
                                        "Exchanged during {} in {dest_name}",
                                        trip.purpose
                                    ),
                                };
                                if self.db.upsert_actor_belief(&propagated).is_ok() {
                                    rumor_shared = Some(format!(
                                        "{proj_name} shared '{}' with {cp_id} in {dest_name}",
                                        cl.subject
                                    ));
                                }
                                break;
                            }
                        }
                    }
                }

                let mut involved = vec![cid.to_string(), dest.clone()];
                involved.extend(cp_ids.iter().cloned());
                let _ = self.db.append_event(
                    Some(dest.clone()),
                    involved,
                    eng_summary.clone(),
                    EventPayload::NarrativeEvent {
                        title: format!("Arrival & Networking: {proj_name} in {dest_name}"),
                        details: eng_summary,
                        tags: vec!["npc_movement".into(), trip.purpose.clone()],
                    },
                );
                engagement_opt = Some(eng);
            }
        }

        profile.updated_at_world_time = now_str.to_string();
        self.db.upsert_character_profile(profile)?;

        Ok(serde_json::json!({
            "event": if trip.purpose == "return_home" { "returned_home" } else if is_wild_or_uncharted { "roaming_wild" } else { "arrived" },
            "character_id": cid,
            "name": proj_name,
            "destination": dest,
            "destination_name": dest_name,
            "visibility": vis,
            "purpose": trip.purpose,
            "grid_pos": profile.mobility.current_grid_pos,
            "engagement": engagement_opt,
            "rumor_shared": rumor_shared
        }))
    }

    /// Simulates prominent NPC business travel, diplomatic/networking circuits, covert/map-aware roaming,
    /// arrivals, departures, route-disruption detours/stranding, and organic rumor propagation across elapsed in-world hours.
    pub fn tick_npc_movements(
        &self,
        elapsed_hours: u64,
        scope_character_ids: &[String],
        auto_include_prominent: bool,
        seed: u64,
    ) -> Result<serde_json::Value> {
        let meta = self.db.get_campaign_meta()?;
        let now_h = meta.clock.total_hours();
        let now_str = meta.clock.format_short();
        let all_places = load_all_place_projections(&self.db, None)?;
        let routes = self.all_world_routes_merged(&all_places);
        let all_grids = self.db.list_map_grids().unwrap_or_default();
        let all_chars = load_all_character_projections(&self.db, None)?;

        let mut faction_leaders = std::collections::BTreeSet::new();
        for fac in self.db.list_factions().unwrap_or_default() {
            for m in &fac.members {
                let rl = m.rank.to_lowercase();
                if rl.contains("leader")
                    || rl.contains("elder")
                    || rl.contains("master")
                    || rl.contains("captain")
                    || rl.contains("envoy")
                    || rl.contains("steward")
                    || rl.contains("chief")
                {
                    faction_leaders.insert(m.character_id.clone());
                }
            }
        }

        let scope_set: std::collections::BTreeSet<String> = scope_character_ids
            .iter()
            .map(|s| resolve_character_id(&self.db, s).unwrap_or_else(|_| slugify(s)))
            .collect();

        // Precompute PC settlement anchors for optional soft `pc_proximity_bias`
        let pc_locations: Vec<String> = all_chars
            .values()
            .filter(|cp| cp.baseline.kind.eq_ignore_ascii_case("pc"))
            .filter_map(|cp| cp.current.current_location.clone())
            .collect();
        let pc_settlements: Vec<String> = pc_locations
            .iter()
            .map(|loc| self.resolve_place_parent_settlement(loc, &all_places, &routes, &all_grids))
            .collect();

        // Collect all eligible prominent / active-trip NPCs
        let mut candidates: Vec<(String, String, Vec<String>)> = Vec::new();
        for (cid, proj) in &all_chars {
            if !scope_set.is_empty() && !scope_set.contains(cid) {
                let prof = self.get_character_profile(cid)?;
                if prof.mobility.active_trip.is_none() && !prof.mobility.prominent {
                    continue;
                }
            }
            let prof = self.get_character_profile(cid)?;
            if let Some((mode, purposes)) =
                Self::infer_npc_mobility_mode(proj, &prof, &faction_leaders, auto_include_prominent)
            {
                candidates.push((cid.clone(), mode, purposes));
            }
        }

        let mut events_out: Vec<serde_json::Value> = Vec::new();

        for (idx, (cid, effective_mode, purposes)) in candidates.iter().enumerate() {
            let proj = match all_chars.get(cid) {
                Some(p) => p,
                None => continue,
            };
            let mut profile = self.get_character_profile(cid)?;
            if profile.mobility.home_place_id.is_none() {
                profile.mobility.home_place_id = proj
                    .current
                    .current_location
                    .clone()
                    .or_else(|| proj.baseline.initial_location.clone());
            }
            let home_id = match profile.mobility.home_place_id.clone() {
                Some(h) => h,
                None => continue,
            };
            let vis = profile.mobility.visibility.clone();
            let is_covert = profile.mobility.is_covert();
            let is_map_or_weighted = matches!(
                profile.mobility.roam_strategy.as_str(),
                "map_roam" | "weighted_random"
            );

            // PHASE A: Complete in-transit trips whose ETA has arrived
            if profile.mobility.current_status == "in_transit" {
                if let Some(ref tr) = profile.mobility.active_trip {
                    if tr.eta_total_hours <= now_h {
                        if let Ok(ev_json) = self.resolve_npc_arrival(
                            cid,
                            &proj.baseline.name,
                            &mut profile,
                            now_h,
                            &now_str,
                            &all_chars,
                            &all_places,
                        ) {
                            events_out.push(ev_json);
                        }
                    }
                }
            }

            // PHASE B: End visits or wild roams whose stay duration has elapsed -> chain or return home
            let mut chained_to_phase_c = false;
            if profile.mobility.current_status == "visiting"
                || profile.mobility.current_status == "roaming_wild"
            {
                let due_to_leave = profile
                    .mobility
                    .active_trip
                    .as_ref()
                    .map(|t| t.return_after_total_hours <= now_h)
                    .unwrap_or(true);
                if due_to_leave {
                    let was_wild = profile.mobility.current_status == "roaming_wild";
                    // For map_roam / weighted_random: chain up to 2 excursions before returning home to maintain cover
                    if is_map_or_weighted && profile.mobility.excursions_since_home < 2 {
                        chained_to_phase_c = true;
                    } else {
                        let cur_loc = if was_wild {
                            proj.current
                                .current_location
                                .clone()
                                .unwrap_or_else(|| home_id.clone())
                        } else {
                            profile
                                .mobility
                                .active_trip
                                .as_ref()
                                .map(|t| t.destination_place_id.clone())
                                .or_else(|| proj.current.current_location.clone())
                                .unwrap_or_else(|| home_id.clone())
                        };

                        let mut next_dest = home_id.clone();
                        let mut next_purpose = "return_home".to_string();
                        let mut next_details = format!("Returning to {home_id}");

                        if !was_wild
                            && effective_mode == "business_circuit"
                            && !is_map_or_weighted
                            && profile.mobility.preferred_destinations.len() >= 2
                            && cur_loc != home_id
                        {
                            let next_idx = profile.mobility.circuit_cursor + 1;
                            if next_idx < profile.mobility.preferred_destinations.len() {
                                let cand =
                                    profile.mobility.preferred_destinations[next_idx].clone();
                                if cand != cur_loc {
                                    profile.mobility.circuit_cursor = next_idx;
                                    next_dest = cand;
                                    next_purpose = purposes
                                        .get(next_idx % purposes.len().max(1))
                                        .cloned()
                                        .unwrap_or_else(|| "business".to_string());
                                    next_details = "Continuing business circuit".to_string();
                                }
                            } else {
                                profile.mobility.circuit_cursor = 0;
                            }
                        }

                        if !was_wild && cur_loc == next_dest {
                            profile.mobility.current_status = "at_home".to_string();
                            profile.mobility.active_trip = None;
                            profile.mobility.current_grid_pos = None;
                            profile.mobility.current_excursion_note = None;
                            profile.mobility.excursions_since_home = 0;
                            profile.mobility.last_trip_ended_total_hours = Some(now_h);
                            profile.updated_at_world_time = now_str.clone();
                            self.db.upsert_character_profile(&profile)?;
                        } else {
                            // Compute return/next-leg travel hours via Dijkstra OR regional map grid fallback
                            let route_res = if !was_wild {
                                compute_shortest_route(
                                    &routes,
                                    &cur_loc,
                                    &next_dest,
                                    &profile.mobility.travel_speed_mode,
                                    &meta.clock.season,
                                    &meta.clock.global_weather,
                                    1.0,
                                    false,
                                )
                                .map(|(legs, _km, hours_f)| {
                                    (
                                        legs.iter()
                                            .map(|l| l.to_place_id.clone())
                                            .collect::<Vec<_>>(),
                                        Self::adjust_hours_for_conveyance(
                                            hours_f,
                                            &profile.mobility,
                                        ),
                                    )
                                })
                            } else {
                                None
                            };

                            let overland_fallback = if route_res.is_none()
                                && (was_wild || is_map_or_weighted)
                            {
                                let mut est_h = None;
                                if let Some(ref gid) = profile.mobility.roam_grid_id {
                                    if let (Ok(Some(grid)), Ok(cells)) =
                                        (self.db.get_map_grid(gid), self.db.list_map_cells(gid))
                                    {
                                        let dest_s = self.resolve_place_parent_settlement(
                                            &next_dest,
                                            &all_places,
                                            &routes,
                                            &all_grids,
                                        );
                                        let to_xy = cells
                                            .iter()
                                            .find(|c| {
                                                c.place_id.as_deref() == Some(next_dest.as_str())
                                                    || c.place_id.as_deref()
                                                        == Some(dest_s.as_str())
                                            })
                                            .map(|c| (c.x, c.y));
                                        let from_xy = profile
                                            .mobility
                                            .current_grid_pos
                                            .as_ref()
                                            .filter(|g| g.grid_id == grid.id)
                                            .map(|g| (g.x, g.y))
                                            .or_else(|| {
                                                let cur_s = self.resolve_place_parent_settlement(
                                                    &cur_loc,
                                                    &all_places,
                                                    &routes,
                                                    &all_grids,
                                                );
                                                cells
                                                    .iter()
                                                    .find(|c| {
                                                        c.place_id.as_deref()
                                                            == Some(cur_loc.as_str())
                                                            || c.place_id.as_deref()
                                                                == Some(cur_s.as_str())
                                                    })
                                                    .map(|c| (c.x, c.y))
                                            });
                                        if let (Some(fxy), Some(txy)) = (from_xy, to_xy) {
                                            let cell_km =
                                                grid_cell_scale_km(&grid.cell_scale_label)
                                                    .unwrap_or(5.0);
                                            est_h = Some(Self::estimate_grid_travel_hours(
                                                fxy,
                                                txy,
                                                cell_km,
                                                "road",
                                                &profile.mobility,
                                            ));
                                        }
                                    }
                                }
                                Some((Vec::new(), est_h.unwrap_or(18)))
                            } else {
                                None
                            };

                            if let Some((waypoints, travel_h)) = route_res.or(overland_fallback) {
                                let dep_h = profile
                                    .mobility
                                    .active_trip
                                    .as_ref()
                                    .map(|t| t.return_after_total_hours.min(now_h))
                                    .unwrap_or(now_h);
                                let eta_h = dep_h + (travel_h as i64);
                                let stay_d = profile.mobility.stay_duration_days.max(1);
                                let eta_delta = (eta_h - now_h).max(0) as u64;
                                let eta_clock = meta.clock.clock_after_hours(eta_delta);
                                let ret_clock = eta_clock.clock_after_hours((stay_d as u64) * 24);
                                let trip = NpcTripState {
                                    origin_place_id: cur_loc.clone(),
                                    destination_place_id: next_dest.clone(),
                                    route_waypoints: waypoints,
                                    purpose: next_purpose.clone(),
                                    details: next_details,
                                    departed_at_world_time: now_str.clone(),
                                    departed_total_hours: dep_h,
                                    eta_world_time: eta_clock.format_short(),
                                    eta_total_hours: eta_h,
                                    return_after_total_hours: eta_h + (stay_d as i64) * 24,
                                    return_after_world_time: ret_clock.format_short(),
                                    transport_mode: profile.mobility.travel_speed_mode.clone(),
                                    detour_note: String::new(),
                                    visibility: vis.clone(),
                                    target_grid_pos: None,
                                    uncharted_label: None,
                                };
                                profile.mobility.current_status = "in_transit".to_string();
                                profile.mobility.active_trip = Some(trip);
                                profile.updated_at_world_time = now_str.clone();
                                self.db.upsert_character_profile(&profile)?;

                                if eta_h <= now_h {
                                    if let Ok(ev_json) = self.resolve_npc_arrival(
                                        cid,
                                        &proj.baseline.name,
                                        &mut profile,
                                        now_h,
                                        &now_str,
                                        &all_chars,
                                        &all_places,
                                    ) {
                                        events_out.push(ev_json);
                                    }
                                } else {
                                    events_out.push(serde_json::json!({
                                        "event": "departed",
                                        "character_id": cid,
                                        "name": proj.baseline.name,
                                        "from": cur_loc,
                                        "to": next_dest,
                                        "purpose": next_purpose,
                                        "visibility": vis,
                                        "eta": eta_clock.format_short()
                                    }));
                                }
                            } else {
                                // All routes back home are blocked/destroyed -> figure is stranded!
                                profile.mobility.current_status = "stranded".to_string();
                                if let Some(ref mut tr) = profile.mobility.active_trip {
                                    tr.detour_note = format!(
                                        "Stranded in {cur_loc}: no open route to {next_dest} (roads blocked/destroyed)"
                                    );
                                }
                                profile.updated_at_world_time = now_str.clone();
                                self.db.upsert_character_profile(&profile)?;
                                let note = format!(
                                    "{} is stranded in {cur_loc} — route to {next_dest} is severed",
                                    proj.baseline.name
                                );
                                let _ = self.append_event_vis(
                                    &vis,
                                    Some(cur_loc.clone()),
                                    vec![cid.clone(), cur_loc.clone(), next_dest.clone()],
                                    note.clone(),
                                    EventPayload::NarrativeEvent {
                                        title: format!("Traveler Stranded: {}", proj.baseline.name),
                                        details: note.clone(),
                                        tags: vec!["npc_movement".into(), "stranded".into()],
                                    },
                                );
                                events_out.push(serde_json::json!({
                                    "event": "stranded",
                                    "character_id": cid,
                                    "name": proj.baseline.name,
                                    "at": cur_loc,
                                    "intended_destination": next_dest,
                                    "visibility": vis,
                                    "note": note
                                }));
                            }
                        }
                    }
                }
            }

            // PHASE C: Prominent figures at home (or chaining a roam) embark on travel
            if chained_to_phase_c
                || profile.mobility.current_status == "at_home"
                || profile.mobility.current_status == "stranded"
            {
                let cadence_h = (profile.mobility.trip_cadence_days.max(1) as i64) * 24;
                let h_mix = seed
                    .wrapping_add((now_h as u64).wrapping_mul(0x517C_C1B7_2722_0A95))
                    .wrapping_add((idx as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15))
                    .wrapping_add(
                        (profile.mobility.excursions_since_home as u64)
                            .wrapping_mul(0x94D0_49BB_1331_11EB),
                    )
                    .wrapping_add(
                        cid.bytes()
                            .fold(0u64, |acc, b| acc.wrapping_mul(31).wrapping_add(b as u64)),
                    );
                let should_depart = if chained_to_phase_c {
                    true
                } else {
                    match profile.mobility.last_trip_ended_total_hours {
                        Some(last_h) => (now_h - last_h) >= cadence_h,
                        None => {
                            let stagger = (h_mix % (cadence_h.max(24) as u64)).min(48) as i64;
                            (elapsed_hours as i64) >= stagger || profile.mobility.prominent
                        }
                    }
                };

                if should_depart {
                    let origin = proj
                        .current
                        .current_location
                        .clone()
                        .unwrap_or_else(|| home_id.clone());
                    let purpose = purposes
                        .get((h_mix as usize) % purposes.len().max(1))
                        .cloned()
                        .unwrap_or_else(|| "business".to_string());
                    let stay_d = profile.mobility.stay_duration_days.max(1);

                    // Decide whether this excursion is a wilderness / uncharted foray
                    let roll_wild = (h_mix % 100) < (profile.mobility.wild_roam_chance as u64);
                    #[allow(clippy::type_complexity)]
                    let mut chosen_trip: Option<(
                        String,
                        Vec<String>,
                        u64,
                        String,
                        Option<GridPosition>,
                        Option<String>,
                    )> = None;

                    if is_map_or_weighted && roll_wild {
                        if let Some(ref gid) = profile.mobility.roam_grid_id {
                            if let (Ok(Some(grid)), Ok(cells)) =
                                (self.db.get_map_grid(gid), self.db.list_map_cells(gid))
                            {
                                let allowed_terrains: Vec<String> =
                                    if profile.mobility.roam_terrains.is_empty() {
                                        vec![
                                            "forest".into(),
                                            "mountain".into(),
                                            "plains".into(),
                                            "road".into(),
                                            "swamp".into(),
                                            "wilderness".into(),
                                        ]
                                    } else {
                                        profile.mobility.roam_terrains.clone()
                                    };
                                let cell_km =
                                    grid_cell_scale_km(&grid.cell_scale_label).unwrap_or(5.0);
                                let origin_s = self.resolve_place_parent_settlement(
                                    &origin,
                                    &all_places,
                                    &routes,
                                    &all_grids,
                                );
                                let from_xy = profile
                                    .mobility
                                    .current_grid_pos
                                    .as_ref()
                                    .filter(|g| g.grid_id == grid.id)
                                    .map(|g| (g.x, g.y))
                                    .or_else(|| {
                                        cells
                                            .iter()
                                            .find(|c| {
                                                c.place_id.as_deref() == Some(origin.as_str())
                                                    || c.place_id.as_deref()
                                                        == Some(origin_s.as_str())
                                            })
                                            .map(|c| (c.x, c.y))
                                    })
                                    .unwrap_or(((grid.width / 2) as i32, (grid.height / 2) as i32));

                                let eligible: Vec<&MapGridCell> = cells
                                    .iter()
                                    .filter(|c| {
                                        let t = c.terrain.to_ascii_lowercase();
                                        c.place_id.is_none()
                                            && t != "water"
                                            && t != "ocean"
                                            && allowed_terrains.iter().any(|at| t.contains(at))
                                            && (c.x != from_xy.0 || c.y != from_xy.1)
                                    })
                                    .collect();

                                // Soft PC regional gravity without teleporting
                                let bias_hit = profile.mobility.pc_proximity_bias > 0
                                    && ((h_mix >> 11) % 100)
                                        < (profile.mobility.pc_proximity_bias as u64);
                                let mut picked_cell: Option<&MapGridCell> = None;
                                if bias_hit && !pc_settlements.is_empty() {
                                    let pc_xys: Vec<(i32, i32)> = cells
                                        .iter()
                                        .filter(|c| {
                                            c.place_id.as_deref().is_some_and(|pid| {
                                                pc_locations.iter().any(|p| p == pid)
                                                    || pc_settlements.iter().any(|p| p == pid)
                                            })
                                        })
                                        .map(|c| (c.x, c.y))
                                        .collect();
                                    let near_pc: Vec<&MapGridCell> = eligible
                                        .iter()
                                        .copied()
                                        .filter(|c| {
                                            pc_xys.iter().any(|(px, py)| {
                                                let d = ((c.x - px) as f64)
                                                    .hypot((c.y - py) as f64)
                                                    * cell_km;
                                                (5.0..=45.0).contains(&d)
                                            })
                                        })
                                        .collect();
                                    if !near_pc.is_empty() {
                                        picked_cell =
                                            Some(near_pc[((h_mix >> 7) as usize) % near_pc.len()]);
                                    }
                                }
                                if picked_cell.is_none() && !eligible.is_empty() {
                                    picked_cell =
                                        Some(eligible[((h_mix >> 7) as usize) % eligible.len()]);
                                }

                                if let Some(c) = picked_cell {
                                    let travel_h = Self::estimate_grid_travel_hours(
                                        from_xy,
                                        (c.x, c.y),
                                        cell_km,
                                        &c.terrain,
                                        &profile.mobility,
                                    );
                                    let gp = GridPosition {
                                        grid_id: grid.id.clone(),
                                        x: c.x,
                                        y: c.y,
                                        terrain: c.terrain.clone(),
                                        label: c.label.clone(),
                                    };
                                    chosen_trip = Some((
                                        format!("wild:{}:{}:{}", grid.id, c.x, c.y),
                                        Vec::new(),
                                        travel_h,
                                        String::new(),
                                        Some(gp),
                                        None,
                                    ));
                                }
                            }
                        }
                        // Fallback to uncharted frontier excursion (keeps map canon-honest!)
                        if chosen_trip.is_none() {
                            let frontier_labels = [
                                "Uncharted mountain valley",
                                "Unnamed border market road",
                                "Remote woodland ridge",
                                "Quiet river-bend crossing",
                            ];
                            let ul = frontier_labels
                                [((h_mix >> 5) as usize) % frontier_labels.len()]
                            .to_string();
                            let spd = effective_travel_speed_kmh(
                                &profile.mobility.travel_speed_mode,
                                profile
                                    .mobility
                                    .conveyance
                                    .as_ref()
                                    .and_then(|c| c.speed_kmh),
                            );
                            let travel_h = ((100.0 / spd.max(1.0)).ceil() as u64).clamp(6, 48);
                            chosen_trip = Some((
                                format!("uncharted:{}", slugify(&ul)),
                                Vec::new(),
                                travel_h,
                                String::new(),
                                None,
                                Some(ul),
                            ));
                        }
                    }

                    // Otherwise pick a named hub / settlement destination
                    if chosen_trip.is_none() {
                        let mut dest_pool: Vec<String> = Vec::new();
                        if !profile.mobility.preferred_destinations.is_empty() {
                            let cur_i = profile.mobility.circuit_cursor
                                % profile.mobility.preferred_destinations.len();
                            for offset in 0..profile.mobility.preferred_destinations.len() {
                                let p = &profile.mobility.preferred_destinations[(cur_i + offset)
                                    % profile.mobility.preferred_destinations.len()];
                                if p != &origin && !dest_pool.contains(p) {
                                    dest_pool.push(p.clone());
                                }
                            }
                        } else {
                            // If map_roam has a roam_grid_id, prefer named places actually anchored on that regional map!
                            if is_map_or_weighted {
                                if let Some(ref gid) = profile.mobility.roam_grid_id {
                                    if let Ok(cells) = self.db.list_map_cells(gid) {
                                        for c in cells {
                                            if let Some(pid) = c.place_id {
                                                if pid != origin
                                                    && pid != home_id
                                                    && all_places.get(&pid).is_some_and(|pl| {
                                                        !matches!(
                                                            pl.baseline
                                                                .place_type
                                                                .to_ascii_lowercase()
                                                                .as_str(),
                                                            "continent" | "region"
                                                        )
                                                    })
                                                    && !dest_pool.contains(&pid)
                                                {
                                                    dest_pool.push(pid);
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                            if effective_mode == "networking_envoy" {
                                for (oid, op) in &all_chars {
                                    if oid != cid && Self::npc_is_mobile_alive(op) {
                                        if let Some(ref oloc) = op.current.current_location {
                                            if oloc != &origin && !dest_pool.contains(oloc) {
                                                dest_pool.push(oloc.clone());
                                            }
                                        }
                                    }
                                }
                            }
                            if dest_pool.is_empty() {
                                for (pid, pl) in &all_places {
                                    if pid != &origin
                                        && !matches!(
                                            pl.baseline.place_type.to_ascii_lowercase().as_str(),
                                            "continent" | "region"
                                        )
                                        && !dest_pool.contains(pid)
                                    {
                                        dest_pool.push(pid.clone());
                                    }
                                }
                            }
                        }

                        // Filter to reachable via Dijkstra OR overland on roam_grid_id (for speculative/unrouted maps)
                        let mut reachable: Vec<(String, Vec<String>, u64, String)> = Vec::new();
                        let grid_cache = profile.mobility.roam_grid_id.as_ref().and_then(|gid| {
                            let g = self.db.get_map_grid(gid).ok().flatten()?;
                            let cs = self.db.list_map_cells(&g.id).ok()?;
                            let ckm = grid_cell_scale_km(&g.cell_scale_label).unwrap_or(5.0);
                            let os = self.resolve_place_parent_settlement(
                                &origin,
                                &all_places,
                                &routes,
                                &all_grids,
                            );
                            let fxy = profile
                                .mobility
                                .current_grid_pos
                                .as_ref()
                                .filter(|gp| gp.grid_id == g.id)
                                .map(|gp| (gp.x, gp.y))
                                .or_else(|| {
                                    cs.iter()
                                        .find(|c| {
                                            c.place_id.as_deref() == Some(origin.as_str())
                                                || c.place_id.as_deref() == Some(os.as_str())
                                        })
                                        .map(|c| (c.x, c.y))
                                });
                            Some((cs, ckm, fxy))
                        });

                        for cand in &dest_pool {
                            if let Some((legs, _km, hours_f)) = compute_shortest_route(
                                &routes,
                                &origin,
                                cand,
                                &profile.mobility.travel_speed_mode,
                                &meta.clock.season,
                                &meta.clock.global_weather,
                                1.0,
                                false,
                            ) {
                                let direct_closed = routes.iter().any(|r| {
                                    ((r.from_place_id == origin && r.to_place_id == *cand)
                                        || (r.bidirectional
                                            && r.from_place_id == *cand
                                            && r.to_place_id == origin))
                                        && (r.status.eq_ignore_ascii_case("blocked")
                                            || r.status.eq_ignore_ascii_case("destroyed"))
                                });
                                let detour = if direct_closed {
                                    format!("Detoured around closed road {origin} -> {cand}")
                                } else {
                                    String::new()
                                };
                                reachable.push((
                                    cand.clone(),
                                    legs.iter().map(|l| l.to_place_id.clone()).collect(),
                                    Self::adjust_hours_for_conveyance(hours_f, &profile.mobility),
                                    detour,
                                ));
                            } else if is_map_or_weighted {
                                if let Some((ref cs, ckm, Some(fxy))) = grid_cache {
                                    if let Some(tc) = cs
                                        .iter()
                                        .find(|c| c.place_id.as_deref() == Some(cand.as_str()))
                                    {
                                        let travel_h = Self::estimate_grid_travel_hours(
                                            fxy,
                                            (tc.x, tc.y),
                                            ckm,
                                            &tc.terrain,
                                            &profile.mobility,
                                        );
                                        reachable.push((
                                            cand.clone(),
                                            Vec::new(),
                                            travel_h,
                                            String::new(),
                                        ));
                                    }
                                }
                            }
                        }

                        if !reachable.is_empty() {
                            let bias_hit = is_map_or_weighted
                                && profile.mobility.pc_proximity_bias > 0
                                && ((h_mix >> 11) % 100)
                                    < (profile.mobility.pc_proximity_bias as u64);
                            let pick_idx = if bias_hit {
                                reachable
                                    .iter()
                                    .position(|(c, _, _, _)| {
                                        pc_locations.contains(c) || pc_settlements.contains(c)
                                    })
                                    .unwrap_or_else(|| (h_mix as usize) % reachable.len())
                            } else if !is_map_or_weighted
                                && (!profile.mobility.preferred_destinations.is_empty()
                                    || effective_mode == "networking_envoy")
                            {
                                0
                            } else {
                                (h_mix as usize) % reachable.len()
                            };
                            let (dest, waypoints, travel_h, detour_note) =
                                reachable.remove(pick_idx);
                            chosen_trip =
                                Some((dest, waypoints, travel_h, detour_note, None, None));
                        }
                    }

                    if let Some((
                        dest,
                        waypoints,
                        travel_h,
                        detour_note,
                        target_gp,
                        uncharted_lbl,
                    )) = chosen_trip
                    {
                        let dep_offset = if elapsed_hours > travel_h {
                            (elapsed_hours - travel_h).min(elapsed_hours / 2)
                        } else {
                            0
                        };
                        let dep_h = now_h - (elapsed_hours.saturating_sub(dep_offset) as i64);
                        let eta_h = dep_h + (travel_h as i64);
                        let eta_clock = if eta_h > now_h {
                            meta.clock.clock_after_hours((eta_h - now_h) as u64)
                        } else {
                            meta.clock.clone()
                        };
                        let ret_h = eta_h + (stay_d as i64) * 24;
                        let ret_clock = eta_clock.clock_after_hours((stay_d as u64) * 24);
                        let role_tag = if profile.mobility.narrative_role.is_empty() {
                            effective_mode.as_str()
                        } else {
                            profile.mobility.narrative_role.as_str()
                        };
                        let details = format!("Scheduled {role_tag} excursion ({purpose})");

                        let trip = NpcTripState {
                            origin_place_id: origin.clone(),
                            destination_place_id: dest.clone(),
                            route_waypoints: waypoints,
                            purpose: purpose.clone(),
                            details,
                            departed_at_world_time: now_str.clone(),
                            departed_total_hours: dep_h,
                            eta_world_time: eta_clock.format_short(),
                            eta_total_hours: eta_h,
                            return_after_total_hours: ret_h,
                            return_after_world_time: ret_clock.format_short(),
                            transport_mode: profile.mobility.travel_speed_mode.clone(),
                            detour_note: detour_note.clone(),
                            visibility: vis.clone(),
                            target_grid_pos: target_gp.clone(),
                            uncharted_label: uncharted_lbl.clone(),
                        };

                        profile.mobility.prominent = true;
                        profile.mobility.current_status = "in_transit".to_string();
                        profile.mobility.active_trip = Some(trip);
                        profile.updated_at_world_time = now_str.clone();
                        self.db.upsert_character_profile(&profile)?;

                        let dest_disp = if let Some(ref gp) = target_gp {
                            format!("grid `{}` ({},{}) [{}]", gp.grid_id, gp.x, gp.y, gp.terrain)
                        } else if let Some(ref ul) = uncharted_lbl {
                            format!("uncharted: {ul}")
                        } else {
                            dest.clone()
                        };
                        let conv_disp = profile
                            .mobility
                            .conveyance
                            .as_ref()
                            .filter(|c| !c.label.trim().is_empty())
                            .map(|c| c.label.trim().to_string())
                            .unwrap_or_else(|| profile.mobility.travel_speed_mode.clone());
                        let dep_summary = format!(
                            "{} departed {} for {} ({}, ~{}h via {}){}",
                            proj.baseline.name,
                            origin,
                            dest_disp,
                            purpose,
                            travel_h,
                            conv_disp,
                            if detour_note.is_empty() {
                                String::new()
                            } else {
                                format!(" [{detour_note}]")
                            }
                        );
                        let _ = self.append_event_vis(
                            &vis,
                            Some(origin.clone()),
                            vec![cid.clone(), origin.clone(), dest.clone()],
                            dep_summary.clone(),
                            EventPayload::NarrativeEvent {
                                title: format!(
                                    "{}Departure: {}",
                                    if is_covert {
                                        "[Covert] "
                                    } else {
                                        "Business/Networking "
                                    },
                                    proj.baseline.name
                                ),
                                details: dep_summary,
                                tags: vec!["npc_movement".into(), purpose.clone()],
                            },
                        );

                        if eta_h <= now_h {
                            if let Ok(ev_json) = self.resolve_npc_arrival(
                                cid,
                                &proj.baseline.name,
                                &mut profile,
                                now_h,
                                &now_str,
                                &all_chars,
                                &all_places,
                            ) {
                                events_out.push(ev_json);
                            }
                        } else {
                            events_out.push(serde_json::json!({
                                "event": "departed",
                                "character_id": cid,
                                "name": proj.baseline.name,
                                "from": origin,
                                "to": dest,
                                "destination_display": dest_disp,
                                "purpose": purpose,
                                "visibility": vis,
                                "eta": eta_clock.format_short(),
                                "detour_note": detour_note
                            }));
                        }
                    }
                }
            }
        }

        if !events_out.is_empty() {
            self.maybe_compile()?;
        }
        Ok(serde_json::json!({
            "world_time": now_str,
            "elapsed_hours": elapsed_hours,
            "events_count": events_out.len(),
            "events": events_out
        }))
    }

    pub fn list_npc_movements(&self) -> Result<serde_json::Value> {
        self.list_npc_movements_filtered(true)
    }

    pub fn list_npc_movements_filtered(
        &self,
        include_gm_secrets: bool,
    ) -> Result<serde_json::Value> {
        let meta = self.db.get_campaign_meta()?;
        let all_chars = load_all_character_projections(&self.db, None)?;
        let all_places = load_all_place_projections(&self.db, None)?;
        let mut faction_leaders = std::collections::BTreeSet::new();
        for fac in self.db.list_factions().unwrap_or_default() {
            for m in &fac.members {
                let rl = m.rank.to_lowercase();
                if rl.contains("leader")
                    || rl.contains("elder")
                    || rl.contains("master")
                    || rl.contains("captain")
                    || rl.contains("envoy")
                    || rl.contains("steward")
                {
                    faction_leaders.insert(m.character_id.clone());
                }
            }
        }

        let mut figures = Vec::new();
        let mut recent_engagements = Vec::new();
        for (cid, proj) in &all_chars {
            if proj.baseline.kind.eq_ignore_ascii_case("pc") {
                continue;
            }
            let prof = self.get_character_profile(cid)?;
            if prof.mobility.is_covert() && !include_gm_secrets {
                continue;
            }
            let inferred = Self::infer_npc_mobility_mode(proj, &prof, &faction_leaders, true);
            let is_prominent = prof.mobility.prominent || inferred.is_some();
            let effective_mode = inferred
                .as_ref()
                .map(|(m, _)| m.clone())
                .unwrap_or_else(|| prof.mobility.mobility_mode.clone());
            for eng in &prof.mobility.recent_engagements {
                if eng.visibility.eq_ignore_ascii_case("gm_secret") && !include_gm_secrets {
                    continue;
                }
                recent_engagements.push(serde_json::json!({
                    "character_id": cid,
                    "name": proj.baseline.name,
                    "world_time": eng.world_time,
                    "place_id": eng.place_id,
                    "purpose": eng.purpose,
                    "counterparts": eng.counterparts,
                    "summary": eng.summary,
                    "visibility": eng.visibility
                }));
            }
            figures.push(serde_json::json!({
                "character_id": cid,
                "name": proj.baseline.name,
                "title": proj.baseline.title,
                "archetype": proj.baseline.archetype,
                "faction": proj.baseline.faction,
                "alive_status": proj.current.alive_status,
                "current_location": proj.current.current_location,
                "prominent": is_prominent,
                "effective_mode": effective_mode,
                "mobility": prof.mobility
            }));
        }

        let places: Vec<serde_json::Value> = all_places
            .values()
            .map(|p| serde_json::json!({ "id": p.baseline.id, "name": p.baseline.name, "place_type": p.baseline.place_type }))
            .collect();
        let map_grids: Vec<serde_json::Value> = self
            .db
            .list_map_grids()
            .unwrap_or_default()
            .into_iter()
            .map(|g| serde_json::json!({ "id": g.id, "name": g.name, "scale_kind": g.scale_kind, "cell_scale_label": g.cell_scale_label }))
            .collect();

        Ok(serde_json::json!({
            "world_time": meta.clock.format_short(),
            "total_hours": meta.clock.total_hours(),
            "figures": figures,
            "recent_engagements": recent_engagements,
            "places": places,
            "map_grids": map_grids
        }))
    }
}
