//! `engine::travel` — moved verbatim from the former `engine.rs` monolith.
use super::*;

impl CampaignEngine {
    pub fn all_effective_routes(&self) -> Result<Vec<TravelRoute>> {
        let mut explicit = self.db.list_travel_routes()?;
        let explicit_pairs: std::collections::BTreeSet<(String, String)> = explicit
            .iter()
            .flat_map(|r| {
                let mut v = vec![(r.from_place_id.clone(), r.to_place_id.clone())];
                if r.bidirectional {
                    v.push((r.to_place_id.clone(), r.from_place_id.clone()));
                }
                v
            })
            .collect();
        let places = load_all_place_projections(&self.db, None)?;
        for syn in synthesize_routes_from_places(&places) {
            if !explicit_pairs.contains(&(syn.from_place_id.clone(), syn.to_place_id.clone())) {
                explicit.push(syn);
            }
        }
        Ok(explicit)
    }

    pub fn calculate_travel(
        &self,
        from_place_id: &str,
        to_place_id: &str,
        character_ids: &[String],
        transport_mode: &str,
        forced_march: bool,
    ) -> Result<TravelPlan> {
        let from_id =
            resolve_place_id(&self.db, from_place_id).unwrap_or_else(|_| slugify(from_place_id));
        let to_id =
            resolve_place_id(&self.db, to_place_id).unwrap_or_else(|_| slugify(to_place_id));
        let meta = self.db.get_campaign_meta()?;
        let season = meta.clock.season.clone();
        let weather = load_place_projection(&self.db, &from_id, None)
            .ok()
            .map(|p| p.current.current_weather)
            .filter(|w| !w.is_empty())
            .unwrap_or_else(|| meta.clock.global_weather.clone());

        let econ_map = self.db.list_item_economics_map()?;
        let mut slowest_speed_mult = if forced_march { 1.25f64 } else { 1.0f64 };
        let mut enc_notes = Vec::new();
        let mut inj_notes = Vec::new();
        let mut traveler_count = 0i64;

        for raw_cid in character_ids {
            if let Ok(cid) = resolve_character_id(&self.db, raw_cid) {
                if let Ok(proj) = load_character_projection(&self.db, &cid, None) {
                    traveler_count += 1;
                    let enc = compute_encumbrance(&proj, &econ_map);
                    if enc.travel_speed_multiplier < 1.0 {
                        slowest_speed_mult = slowest_speed_mult.min(enc.travel_speed_multiplier);
                        enc_notes.push(format!(
                            "{}: {} load ({:.1}/{:.1} kg, speed x{:.2})",
                            proj.baseline.name,
                            enc.load_tier,
                            enc.total_weight_kg,
                            enc.carry_capacity_kg,
                            enc.travel_speed_multiplier
                        ));
                    }
                    let (inj_f, notes) = travel_injury_factor(&proj);
                    if inj_f < 1.0 {
                        slowest_speed_mult *= inj_f;
                        inj_notes.extend(notes);
                    }
                }
            }
        }
        traveler_count = traveler_count.max(1);

        let routes = self.all_effective_routes()?;
        let baseline = compute_shortest_route(
            &routes,
            &from_id,
            &to_id,
            transport_mode,
            &season,
            &weather,
            slowest_speed_mult,
            true,
        );
        let live = compute_shortest_route(
            &routes,
            &from_id,
            &to_id,
            transport_mode,
            &season,
            &weather,
            slowest_speed_mult,
            false,
        );

        let mut rerouted_around = Vec::new();
        if let Some((ref base_legs, _, _)) = baseline {
            for bl in base_legs {
                if !matches!(bl.status.as_str(), "open" | "hazardous") {
                    rerouted_around.push(format!("{} ({})", bl.route_id, bl.status));
                }
            }
        }

        match live {
            Some((legs, total_km, travel_hours)) => {
                let daily_travel_cap = if forced_march { 12.0 } else { 8.0 };
                let rest_stops =
                    ((travel_hours / daily_travel_cap).floor() as u32).saturating_sub(0);
                let total_elapsed =
                    ((travel_hours + (rest_stops as f64 * 8.0)) * 10.0).round() / 10.0;
                let days = ((total_elapsed / 24.0).ceil() as i64).max(1);
                let rations = days * traveler_count;
                let mut tolls: std::collections::BTreeMap<String, i64> =
                    std::collections::BTreeMap::new();
                let mut hazards = Vec::new();
                for l in &legs {
                    if l.toll_cost > 0 {
                        *tolls.entry(l.toll_currency.clone()).or_insert(0) += l.toll_cost;
                    }
                    for h in &l.hazards {
                        if !hazards.contains(h) {
                            hazards.push(h.clone());
                        }
                    }
                }
                if forced_march {
                    hazards.push("Forced march fatigue risk".to_string());
                }
                let mut warnings = Vec::new();
                for l in &legs {
                    if let Some(orig_r) = routes.iter().find(|r| r.id == l.route_id) {
                        if orig_r.distance_estimated {
                            if orig_r.distance_km <= 0.0 {
                                warnings.push(format!(
                                    "Route '{}' has no configured distance or parseable travel_time ('{}'); configure exact distance_km via manage_travel_and_exploration(action='upsert_route').",
                                    orig_r.id, orig_r.canonical_travel_time
                                ));
                            } else {
                                warnings.push(format!(
                                    "Route '{}' distance ({:.1} km) was estimated from prose travel_time '{}'.",
                                    orig_r.id, orig_r.distance_km, orig_r.canonical_travel_time
                                ));
                            }
                        }
                    }
                }
                Ok(TravelPlan {
                    from_place_id: from_id,
                    to_place_id: to_id,
                    viable: true,
                    transport_mode: transport_mode.to_string(),
                    forced_march,
                    season,
                    weather,
                    legs,
                    total_distance_km: total_km,
                    total_travel_hours: travel_hours,
                    rest_stops_required: rest_stops,
                    total_elapsed_hours: total_elapsed,
                    rations_required: rations,
                    tolls_by_currency: tolls,
                    hazards,
                    rerouted_around,
                    encumbrance_notes: enc_notes,
                    injury_fatigue_notes: inj_notes,
                    warnings,
                })
            }
            None => Ok(TravelPlan {
                from_place_id: from_id,
                to_place_id: to_id,
                viable: false,
                transport_mode: transport_mode.to_string(),
                forced_march,
                season,
                weather,
                legs: vec![],
                total_distance_km: 0.0,
                total_travel_hours: 0.0,
                rest_stops_required: 0,
                total_elapsed_hours: 0.0,
                rations_required: 0,
                tolls_by_currency: std::collections::BTreeMap::new(),
                hazards: vec!["No passable route exists between origin and destination".to_string()],
                rerouted_around,
                encumbrance_notes: enc_notes,
                injury_fatigue_notes: inj_notes,
                warnings: vec![],
            }),
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn advance_travel(
        &self,
        from_place_id: &str,
        to_place_id: &str,
        character_ids: &[String],
        transport_mode: &str,
        forced_march: bool,
        pay_tolls_from: Option<&str>,
        hazard_table_id: Option<&str>,
        seed: Option<u64>,
    ) -> Result<(TravelPlan, Option<DrawTableOutcome>, WorldEvent)> {
        let plan = self.calculate_travel(
            from_place_id,
            to_place_id,
            character_ids,
            transport_mode,
            forced_march,
        )?;
        if !plan.viable {
            bail!(
                "Cannot advance travel from '{}' to '{}': no passable route exists (blocked: {:?})",
                plan.from_place_id,
                plan.to_place_id,
                plan.rerouted_around
            );
        }

        // Validate & deduct tolls atomically before moving!
        if let Some(payer) = pay_tolls_from.filter(|s| !s.trim().is_empty()) {
            let payer_id = slugify(payer);
            for (curr, amt) in &plan.tolls_by_currency {
                if *amt > 0 {
                    let _ = self.transfer_currency(
                        &payer_id,
                        "road-tolls-treasury",
                        *amt,
                        curr,
                        &format!(
                            "Travel tolls {} -> {}",
                            plan.from_place_id, plan.to_place_id
                        ),
                    )?;
                }
            }
        }

        let mins = (plan.total_elapsed_hours * 60.0).round().max(15.0) as u64;
        let (_, _, time_ev) = self.advance_time(
            mins,
            None,
            Some(format!(
                "Overland travel {} -> {} ({:.1} km via {})",
                plan.from_place_id, plan.to_place_id, plan.total_distance_km, plan.transport_mode
            )),
        )?;

        let mut moved_ids = Vec::new();
        for raw_cid in character_ids {
            if let Ok(cid) = resolve_character_id(&self.db, raw_cid) {
                let _ = self.move_character(
                    &cid,
                    &plan.to_place_id,
                    &format!(
                        "Traveled {:.1} km from {} ({:.1}h, {})",
                        plan.total_distance_km,
                        plan.from_place_id,
                        plan.total_elapsed_hours,
                        plan.transport_mode
                    ),
                )?;
                moved_ids.push(cid);
            }
        }

        let hazard_draw = if let Some(tid) = hazard_table_id.filter(|s| !s.trim().is_empty()) {
            Some(self.draw_random_table(DrawTableRequest {
                table_id: tid.to_string(),
                context: crate::mechanics::DrawContext {
                    location: Some(plan.to_place_id.clone()),
                    season: Some(plan.season.clone()),
                    weather: Some(plan.weather.clone()),
                    party: moved_ids.clone(),
                    source_description: Some(format!(
                        "Travel along {} -> {}",
                        plan.from_place_id, plan.to_place_id
                    )),
                    ..Default::default()
                },
                count: 1,
                replacement: true,
                deck_scope: None,
                reset_deck: false,
                seed,
                stage_discovery: None,
                log_to_ledger: true,
                causal_event_ids: vec![time_ev.seq],
            })?)
        } else {
            None
        };

        let mut affected = vec![plan.from_place_id.clone(), plan.to_place_id.clone()];
        affected.extend(moved_ids.clone());
        let ev = self.db.append_event_causal(
            Some(plan.to_place_id.clone()),
            affected,
            format!(
                "Traveled {} -> {} ({:.1} km, {:.1}h, {}){}",
                plan.from_place_id,
                plan.to_place_id,
                plan.total_distance_km,
                plan.total_elapsed_hours,
                plan.transport_mode,
                if plan.rerouted_around.is_empty() {
                    String::new()
                } else {
                    format!(" [detoured around: {}]", plan.rerouted_around.join(", "))
                }
            ),
            EventPayload::TravelResolved {
                from_place_id: plan.from_place_id.clone(),
                to_place_id: plan.to_place_id.clone(),
                transport_mode: plan.transport_mode.clone(),
                distance_km: plan.total_distance_km,
                elapsed_hours: plan.total_elapsed_hours,
                travelers: moved_ids,
                rerouted_around: plan.rerouted_around.clone(),
            },
            EventCausalMeta {
                actor_id: character_ids.first().map(|s| slugify(s)),
                causal_event_ids: vec![time_ev.seq],
                visibility: "public".to_string(),
            },
        )?;
        self.maybe_compile()?;
        Ok((plan, hazard_draw, ev))
    }

    #[allow(clippy::too_many_arguments)]
    pub fn explore_area(
        &self,
        place_id: &str,
        actor_id: Option<&str>,
        mode: &str,
        skill: Option<&str>,
        difficulty: Option<i64>,
        table_id: Option<&str>,
        seed: Option<u64>,
    ) -> Result<serde_json::Value> {
        let pid = resolve_place_id(&self.db, place_id)?;
        let place = load_place_projection(&self.db, &pid, None)?;
        let spatial = self.db.get_place_spatial(&pid)?;
        let mut causal_ids = Vec::new();
        let mut findings = Vec::new();

        let check = if let Some(dc) = difficulty {
            let res = self.resolve_check(CheckRequest {
                actor_id: actor_id.map(|s| s.to_string()),
                action: format!("Explore {} ({mode})", place.baseline.name),
                profile: None,
                stat: None,
                skill: skill.map(|s| s.to_string()),
                technique: None,
                progression_track: None,
                equipment: vec![],
                difficulty: dc,
                dc_tier: None,
                dc_factors: vec![],
                modifier: 0,
                situational_modifiers: vec![],
                advantage: "none".to_string(),
                dice_override: None,
                auto_hydrate: Some(true),
                award_skill_xp: None,
                stakes: format!("Discovery quality while {mode}ing {}", place.baseline.name),
                seed,
                dry_run: false,
                strict_validation: false,
                log_to_ledger: true,
                causal_event_ids: vec![],
                visibility: "public".to_string(),
            })?;
            if let Some(eid) = res.event_id {
                causal_ids.push(eid);
            }
            Some(res)
        } else {
            None
        };

        let succeeded = check
            .as_ref()
            .map(|c| {
                matches!(
                    c.outcome.as_str(),
                    "critical_success" | "success" | "partial_success"
                )
            })
            .unwrap_or(true);

        if succeeded {
            for lm in &place.current.landmarks {
                findings.push(format!(
                    "Landmark: {} ({}) — {}",
                    lm.name, lm.status, lm.description
                ));
            }
            if let Some(ref sp) = spatial {
                for dep in &sp.resource_deposits {
                    findings.push(format!("Resource deposit: {dep}"));
                }
            }
        }

        let draw = if succeeded {
            if let Some(tid) = table_id.filter(|s| !s.trim().is_empty()) {
                let out = self.draw_random_table(DrawTableRequest {
                    table_id: tid.to_string(),
                    context: crate::mechanics::DrawContext {
                        location: Some(pid.clone()),
                        party: actor_id.into_iter().map(slugify).collect(),
                        source_description: Some(format!(
                            "Exploration ({mode}) of {}",
                            place.baseline.name
                        )),
                        ..Default::default()
                    },
                    count: 1,
                    replacement: true,
                    deck_scope: None,
                    reset_deck: false,
                    seed,
                    stage_discovery: None,
                    log_to_ledger: true,
                    causal_event_ids: causal_ids.clone(),
                })?;
                for d in &out.draws {
                    findings.push(format!("Discovery: {}", d.result));
                }
                Some(out)
            } else {
                None
            }
        } else {
            None
        };

        let resolved_actor = actor_id
            .filter(|s| !s.trim().is_empty())
            .map(|a| resolve_character_id(&self.db, a).unwrap_or_else(|_| slugify(a)));
        let ev = self.db.append_event_causal(
            Some(pid.clone()),
            resolved_actor
                .clone()
                .into_iter()
                .chain(std::iter::once(pid.clone()))
                .collect(),
            format!(
                "Explored {} ({mode}): {} finding(s)",
                place.baseline.name,
                findings.len()
            ),
            EventPayload::AreaExplored {
                place_id: pid.clone(),
                mode: mode.to_string(),
                actor_id: resolved_actor.clone(),
                findings: findings.clone(),
            },
            EventCausalMeta {
                actor_id: resolved_actor,
                causal_event_ids: causal_ids,
                visibility: "public".to_string(),
            },
        )?;
        self.maybe_compile()?;
        Ok(serde_json::json!({
            "event_seq": ev.seq,
            "place_id": pid,
            "mode": mode,
            "check": check,
            "findings": findings,
            "table_draw": draw,
            "spatial": spatial
        }))
    }

    pub(crate) fn adjust_hours_for_conveyance(hours_f: f64, m: &NpcMobilityProfile) -> u64 {
        let base = base_speed_kmh(&m.travel_speed_mode).max(0.5);
        let eff = effective_travel_speed_kmh(
            &m.travel_speed_mode,
            m.conveyance.as_ref().and_then(|c| c.speed_kmh),
        );
        let speed_ratio = (eff / base).clamp(0.25, 10.0);
        let offroad_factor = if m.conveyance.as_ref().is_some_and(|c| c.offroad_capable) {
            0.9
        } else {
            1.0
        };
        ((hours_f / speed_ratio) * offroad_factor).ceil().max(2.0) as u64
    }

    pub(crate) fn estimate_grid_travel_hours(
        from_xy: (i32, i32),
        to_xy: (i32, i32),
        cell_km: f64,
        terrain: &str,
        m: &NpcMobilityProfile,
    ) -> u64 {
        let dist_cells =
            (((to_xy.0 - from_xy.0) as f64).hypot((to_xy.1 - from_xy.1) as f64)).max(1.0);
        let dist_km = dist_cells * cell_km.max(0.1);
        let speed_kmh = effective_travel_speed_kmh(
            &m.travel_speed_mode,
            m.conveyance.as_ref().and_then(|c| c.speed_kmh),
        );
        let terrain_pen = match terrain.to_ascii_lowercase().as_str() {
            "mountain" | "swamp" | "marsh" => {
                if m.conveyance.as_ref().is_some_and(|c| c.offroad_capable) {
                    0.8
                } else {
                    0.55
                }
            }
            "forest" | "wilderness" => {
                if m.conveyance.as_ref().is_some_and(|c| c.offroad_capable) {
                    0.9
                } else {
                    0.75
                }
            }
            _ => 1.0,
        };
        // Account for ~10h daily traveling pace on multi-day overland journeys
        let moving_h = dist_km / (speed_kmh * terrain_pen).max(0.5);
        let rest_days = (moving_h / 10.0).floor();
        (moving_h + rest_days * 10.0).ceil().max(2.0) as u64
    }

    pub(crate) fn resolve_place_parent_settlement(
        &self,
        place_id: &str,
        all_places: &std::collections::BTreeMap<String, PlaceProjection>,
        routes: &[TravelRoute],
        all_grids: &[MapGrid],
    ) -> String {
        if let Some(p) = all_places.get(place_id) {
            if let Some(ref parent) = p.baseline.parent_place {
                if !parent.trim().is_empty() {
                    return parent.clone();
                }
            }
        }
        // Check if place appears on a settlement map grid whose parent_place_id is a settlement
        for g in all_grids {
            if g.scale_kind.eq_ignore_ascii_case("settlement") {
                if let Some(ref parent) = g.parent_place_id {
                    if let Ok(cells) = self.db.list_map_cells(&g.id) {
                        if cells
                            .iter()
                            .any(|c| c.place_id.as_deref() == Some(place_id))
                        {
                            return parent.clone();
                        }
                    }
                }
            }
        }
        // Fallback: check short local routes (<= 2.0 km) to a settlement
        for r in routes {
            if r.distance_km <= 2.0 {
                let other = if r.from_place_id == place_id {
                    Some(r.to_place_id.as_str())
                } else if r.bidirectional && r.to_place_id == place_id {
                    Some(r.from_place_id.as_str())
                } else {
                    None
                };
                if let Some(oid) = other {
                    if all_places
                        .get(oid)
                        .is_some_and(|op| op.baseline.place_type.eq_ignore_ascii_case("settlement"))
                    {
                        return oid.to_string();
                    }
                }
            }
        }
        place_id.to_string()
    }
}
