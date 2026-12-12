//! `engine::rules` — moved verbatim from the former `engine.rs` monolith.
use super::*;

impl CampaignEngine {
    pub fn upsert_ruleset_profile(
        &self,
        mut profile: RulesetProfile,
    ) -> Result<(RulesetProfile, WorldEvent)> {
        if profile.name.trim().is_empty() {
            bail!("Ruleset profile name cannot be empty");
        }
        profile.id = if profile.id.trim().is_empty() {
            slugify(&profile.name)
        } else {
            slugify(&profile.id)
        };
        let valid_modes = ["roll_over", "roll_under", "dice_pool", "step_dice"];
        let mode_l = profile.resolution_mode.trim().to_lowercase();
        if !valid_modes.contains(&mode_l.as_str()) {
            bail!(
                "Invalid resolution_mode '{}'. Expected one of: roll_over, roll_under, dice_pool, step_dice.",
                profile.resolution_mode
            );
        }
        profile.resolution_mode = mode_l;
        // Validate base dice expression early
        let _ = roll_dice(&profile.base_dice, Some(1)).with_context(|| {
            format!(
                "Invalid base_dice '{}' in profile '{}'",
                profile.base_dice, profile.id
            )
        })?;
        if let Some(ref adv) = profile.advantage_dice {
            let _ = roll_dice(adv, Some(1)).with_context(|| {
                format!("Invalid advantage_dice '{adv}' in profile '{}'", profile.id)
            })?;
        }
        if let Some(ref dis) = profile.disadvantage_dice {
            let _ = roll_dice(dis, Some(1)).with_context(|| {
                format!(
                    "Invalid disadvantage_dice '{dis}' in profile '{}'",
                    profile.id
                )
            })?;
        }

        let existing = self.db.get_ruleset_profile(&profile.id)?;
        profile.version = existing.map(|e| e.version + 1).unwrap_or(1);
        let now = self.db.get_campaign_meta()?.clock.format_short();
        self.db.upsert_ruleset_profile(&profile, &now)?;

        let ev = self.db.append_event(
            None,
            vec![profile.id.clone()],
            format!(
                "Ruleset profile '{}' ({}, {}) v{} saved.",
                profile.name, profile.resolution_mode, profile.base_dice, profile.version
            ),
            EventPayload::RulesetProfileUpserted {
                profile_id: profile.id.clone(),
                resolution_mode: profile.resolution_mode.clone(),
                base_dice: profile.base_dice.clone(),
                version: profile.version,
            },
        )?;
        self.maybe_compile()?;
        Ok((profile, ev))
    }

    pub fn get_ruleset_profile_or_default(
        &self,
        profile_id: Option<&str>,
    ) -> Result<RulesetProfile> {
        let target = profile_id
            .filter(|s| !s.trim().is_empty())
            .map(slugify)
            .unwrap_or_else(|| "default".to_string());
        if let Some(p) = self.db.get_ruleset_profile(&target)? {
            return Ok(p);
        }
        if target != "default" {
            bail!(
                "Ruleset profile '{target}' not found. Define it via `upsert_ruleset_profile` or omit `profile` to use 'default'."
            );
        }
        Ok(RulesetProfile::default())
    }

    pub fn list_ruleset_profiles(&self) -> Result<Vec<RulesetProfile>> {
        self.db.list_ruleset_profiles()
    }

    /// Resolves a structured, system-agnostic action check with automatic live state hydration
    /// (stats, skills, techniques, equipment, character injuries/conditions, & live location weather/conditions).
    pub fn resolve_check(&self, mut req: CheckRequest) -> Result<CheckResolution> {
        if req.action.trim().is_empty() {
            bail!("Check `action` cannot be empty");
        }
        let profile = self.get_ruleset_profile_or_default(req.profile.as_deref())?;
        let hydrate = req.auto_hydrate.unwrap_or(profile.auto_hydrate);

        let (actor_proj, resolved_actor_id) =
            match req.actor_id.as_deref().filter(|s| !s.trim().is_empty()) {
                Some(raw) => {
                    let cid = resolve_character_id(&self.db, raw)?;
                    let proj = load_character_projection(&self.db, &cid, None)?;
                    (Some(proj), Some(cid))
                }
                None => (None, None),
            };
        req.actor_id = resolved_actor_id.clone();

        let place_proj = if let Some(ref ch) = actor_proj {
            if let Some(ref loc_id) = ch.current.current_location {
                load_place_projection(&self.db, loc_id, None).ok()
            } else {
                None
            }
        } else {
            None
        };
        let location_id = place_proj.as_ref().map(|p| p.baseline.id.clone());

        let actor_prof = resolved_actor_id
            .as_deref()
            .and_then(|cid| self.db.get_character_profile(cid).ok().flatten());
        let active_injuries = resolved_actor_id
            .as_deref()
            .and_then(|cid| self.db.list_injuries(Some(cid), false).ok())
            .unwrap_or_default();
        let actor_encumbrance = actor_proj.as_ref().map(|ch| {
            let econ_map = self.db.list_item_economics_map().unwrap_or_default();
            compute_encumbrance(ch, &econ_map)
        });
        let mut hydrated = if hydrate {
            collect_hydrated_modifiers_ext(
                &profile,
                actor_proj.as_ref(),
                actor_prof.as_ref(),
                place_proj.as_ref(),
                req.stat.as_deref(),
                req.skill.as_deref(),
                req.technique.as_deref(),
                &req.equipment,
                &req.action,
                HydrationExtras {
                    injuries: &active_injuries,
                    encumbrance: actor_encumbrance.as_ref(),
                },
            )
        } else {
            HydrationOutcome::default()
        };

        // Hydrate active stateful progression track modifier (explicit `progression_track` or tag match)
        if hydrate {
            if let Some(ref cid) = resolved_actor_id {
                if let Ok(tracks) = self.db.list_character_progressions(cid) {
                    let skill_l = req.skill.as_deref().unwrap_or("").trim().to_lowercase();
                    let action_l = req.action.to_lowercase();
                    let explicit_tr = req
                        .progression_track
                        .as_deref()
                        .map(|s| s.trim().to_lowercase())
                        .filter(|s| !s.is_empty());
                    let mut matched_explicit = false;
                    for tr in &tracks {
                        if matches!(tr.status.as_str(), "halted" | "crippled") {
                            continue;
                        }
                        let is_explicit = explicit_tr.as_ref().is_some_and(|e| {
                            tr.track_id.to_lowercase() == *e
                                || tr.name.to_lowercase() == *e
                                || tr.name.to_lowercase().contains(e)
                        });
                        if is_explicit {
                            matched_explicit = true;
                        }
                        let tag_match = tr.check_tags.iter().any(|tag| {
                            let tl = tag.trim().to_lowercase();
                            !tl.is_empty()
                                && ((!skill_l.is_empty()
                                    && (skill_l.contains(&tl)
                                        || slugify(&skill_l) == slugify(&tl)))
                                    || (tl.len() >= 4 && action_l.contains(&tl)))
                        });
                        if (is_explicit || tag_match) && tr.check_modifier != 0 {
                            hydrated.modifiers.push(ModifierSource {
                                source: format!("progression:{}", tr.track_id),
                                value: tr.check_modifier,
                                category: "progression".to_string(),
                                notes: format!("{} — {}", tr.name, tr.format_stage()),
                            });
                        }
                    }
                    if let Some(ref exp_name) = explicit_tr {
                        if !matched_explicit {
                            let msg = format!(
                                "Unknown progression track '{}' on '{}' (not enrolled; treated as +0).",
                                exp_name, cid
                            );
                            hydrated.warnings.push(msg.clone());
                            hydrated.missing_refs.push(msg);
                        }
                    }
                }
            }
        }

        if req.strict_validation && !hydrated.missing_refs.is_empty() {
            return Err(crate::diegetic::strict_check_missing_refs(
                &req.action,
                &hydrated.missing_refs.join(" | "),
            ));
        }

        // E3: Validate Technique cooldown & resource cost BEFORE rolling/committing.
        // Captures matched technique + debit plan so live checks enforce & debit atomically.
        struct TechniqueSpendPlan {
            actor_id: String,
            technique_name: String,
            world_hours: i64,
            encounter_ctx: Option<(String, u32)>,
            resource_debit: Option<(String, i64, i64, i64)>, // (pool_key, cost, old_cur, max)
            track_usage: bool,
        }
        let mut tech_spend_plan: Option<TechniqueSpendPlan> = None;
        if let (Some(ch), Some(cid), Some(raw_tech)) = (
            actor_proj.as_ref(),
            resolved_actor_id.as_ref(),
            req.technique.as_deref().filter(|s| !s.trim().is_empty()),
        ) {
            let target = raw_tech.trim().to_lowercase();
            let matched_tech = ch
                .current
                .techniques
                .iter()
                .find(|t| t.name.to_lowercase() == target)
                .or_else(|| {
                    ch.current.techniques.iter().find(|t| {
                        let tn = t.name.to_lowercase();
                        tn.contains(&target) || target.contains(&tn)
                    })
                });
            if let Some(tech) = matched_tech {
                let cost_opt = crate::mechanics::parse_technique_cost(tech);
                let (cd_hours, cd_rounds) = crate::mechanics::parse_technique_cooldown(tech);
                let now_hours = self.db.get_campaign_meta()?.clock.total_hours();
                let active_enc = self
                    .db
                    .list_encounters(Some("active"))
                    .ok()
                    .and_then(|encs| {
                        encs.into_iter().find(|e| {
                            e.participants
                                .iter()
                                .any(|p| slugify(&p.entity_id) == *cid)
                        })
                    })
                    .map(|e| (e.id, e.round));

                // 1. Cooldown check (hours)
                if let (Some(req_h), Some(last_h)) = (cd_hours, tech.last_used_world_hours) {
                    let ready_at = last_h.saturating_add(req_h as i64);
                    if now_hours < ready_at {
                        let rem = ready_at - now_hours;
                        let detail = format!("{rem}h remaining of {req_h}h cooldown");
                        if req.dry_run {
                            hydrated.warnings.push(format!(
                                "Technique '{}' is on cooldown ({detail}).",
                                tech.name
                            ));
                        } else {
                            return Err(crate::diegetic::technique_on_cooldown(
                                &ch.baseline.name,
                                &tech.name,
                                &detail,
                            ));
                        }
                    }
                }
                // 2. Cooldown check (encounter rounds)
                if let (Some(req_r), Some((ref enc_id, cur_r)), Some((ref last_eid, last_r))) =
                    (cd_rounds, active_enc.as_ref(), tech.last_used_encounter_round.as_ref())
                {
                    if enc_id == last_eid {
                        let ready_r = last_r.saturating_add(req_r);
                        if *cur_r < ready_r {
                            let rem = ready_r - *cur_r;
                            let detail = format!(
                                "{rem} round(s) remaining in encounter '{enc_id}' (ready at round {ready_r})"
                            );
                            if req.dry_run {
                                hydrated.warnings.push(format!(
                                    "Technique '{}' is on cooldown ({detail}).",
                                    tech.name
                                ));
                            } else {
                                return Err(crate::diegetic::technique_on_cooldown(
                                    &ch.baseline.name,
                                    &tech.name,
                                    &detail,
                                ));
                            }
                        }
                    }
                }
                // 3. Resource cost check
                let mut resource_debit: Option<(String, i64, i64, i64)> = None;
                if let Some((res_name, cost_amt)) = cost_opt {
                    let rl = res_name.to_lowercase();
                    let found_pool = ch
                        .current
                        .resources
                        .iter()
                        .find(|(k, _)| k.to_lowercase() == rl)
                        .or_else(|| {
                            ch.current.resources.iter().find(|(k, _)| {
                                let kl = k.to_lowercase();
                                kl.contains(&rl) || rl.contains(&kl)
                            })
                        });
                    if let Some((pool_key, pool)) = found_pool {
                        if pool.current < cost_amt {
                            if req.dry_run {
                                hydrated.warnings.push(format!(
                                    "Insufficient {pool_key} for technique '{}' (requires {cost_amt}, has {}).",
                                    tech.name, pool.current
                                ));
                            } else {
                                return Err(crate::diegetic::technique_insufficient_resource(
                                    &ch.baseline.name,
                                    &tech.name,
                                    pool_key,
                                    pool.current,
                                    cost_amt,
                                ));
                            }
                        } else {
                            resource_debit = Some((pool_key.clone(), cost_amt, pool.current, pool.max));
                        }
                    } else if tech.cost_resource.is_some() {
                        // Explicit structured cost_resource was configured, so missing pool is a refusal
                        if req.dry_run {
                            hydrated.warnings.push(format!(
                                "Missing resource pool '{}' for technique '{}' (requires {cost_amt}).",
                                res_name, tech.name
                            ));
                        } else {
                            return Err(crate::diegetic::technique_insufficient_resource(
                                &ch.baseline.name,
                                &tech.name,
                                &res_name,
                                0,
                                cost_amt,
                            ));
                        }
                    } else {
                        hydrated.warnings.push(format!(
                            "Technique '{}' lists prose cost '{cost_amt} {res_name}' but '{}' has no matching resource pool (cost not debited).",
                            tech.name, ch.baseline.name
                        ));
                    }
                }
                let track_usage = cd_hours.is_some()
                    || cd_rounds.is_some()
                    || resource_debit.is_some();
                if track_usage {
                    tech_spend_plan = Some(TechniqueSpendPlan {
                        actor_id: cid.clone(),
                        technique_name: tech.name.clone(),
                        world_hours: now_hours,
                        encounter_ctx: active_enc,
                        resource_debit,
                        track_usage,
                    });
                }
            }
        }

        let (final_dc, dc_breakdown) = resolve_dc(
            &profile,
            if req.dc_tier.is_some() && req.difficulty == 0 {
                None
            } else {
                Some(req.difficulty)
            },
            req.dc_tier.as_deref(),
            &req.dc_factors,
        )?;
        req.difficulty = final_dc;

        let mut res = evaluate_check(
            &profile,
            &req,
            hydrated.modifiers,
            hydrated.warnings,
            location_id.clone(),
        )?;
        res.dc_breakdown = dc_breakdown;

        if !req.dry_run {
            if let Some(plan) = tech_spend_plan {
                let mut spend_summary_parts: Vec<String> = Vec::new();
                let mut spent_pair: Option<(String, i64)> = None;
                if let Some((ref pool_key, cost_amt, old_cur, max_val)) = plan.resource_debit {
                    let _ = self.modify_resource(
                        &plan.actor_id,
                        pool_key,
                        Some(-cost_amt),
                        None,
                        None,
                        None,
                        &format!("Technique '{}'", plan.technique_name),
                    )?;
                    let remaining = (old_cur - cost_amt).max(0);
                    spend_summary_parts.push(format!(
                        "Spent {cost_amt} {pool_key} ({remaining}/{max_val} remaining)"
                    ));
                    spent_pair = Some((pool_key.clone(), cost_amt));
                }
                if plan.track_usage {
                    let _ = self.db.append_event_causal(
                        location_id.clone(),
                        vec![plan.actor_id.clone()],
                        format!(
                            "Invoked technique '{}' ({})",
                            plan.technique_name,
                            if spend_summary_parts.is_empty() {
                                "cooldown recorded".to_string()
                            } else {
                                spend_summary_parts.join("; ")
                            }
                        ),
                        EventPayload::TechniqueUsed {
                            character_id: plan.actor_id.clone(),
                            technique_name: plan.technique_name.clone(),
                            world_hours: plan.world_hours,
                            encounter_id: plan.encounter_ctx.as_ref().map(|(id, _)| id.clone()),
                            encounter_round: plan.encounter_ctx.as_ref().map(|(_, r)| *r),
                            resource_spent: spent_pair,
                            reason: res.action.clone(),
                        },
                        EventCausalMeta {
                            actor_id: Some(plan.actor_id.clone()),
                            causal_event_ids: req.causal_event_ids.clone(),
                            visibility: req.visibility.clone(),
                        },
                    )?;
                    res.technique_cost_paid = Some(if spend_summary_parts.is_empty() {
                        format!("Invoked '{}' (cooldown started)", plan.technique_name)
                    } else {
                        spend_summary_parts.join("; ")
                    });
                }
            }
        }

        if !req.dry_run && req.log_to_ledger {
            let mut affected = Vec::new();
            if let Some(ref cid) = resolved_actor_id {
                affected.push(cid.clone());
            }
            let actor_label = actor_proj
                .as_ref()
                .map(|c| c.baseline.name.as_str())
                .unwrap_or("Check");
            let summary = format!(
                "{actor_label} — '{}' [{}]: {} (roll {}, mod {:+}, total {} vs DC {}, margin {:+})",
                res.action,
                res.profile_id,
                res.outcome.to_uppercase(),
                res.roll,
                res.modifier,
                res.total,
                res.difficulty,
                res.margin
            );
            let ev = self.db.append_event_causal(
                location_id,
                affected,
                summary,
                EventPayload::CheckResolved {
                    actor_id: resolved_actor_id.clone(),
                    action: res.action.clone(),
                    profile_id: res.profile_id.clone(),
                    resolution_mode: res.resolution_mode.clone(),
                    expression: res.expression.clone(),
                    seed: res.seed,
                    roll: res.roll,
                    modifier: res.modifier,
                    total: res.total,
                    difficulty: res.difficulty,
                    margin: res.margin,
                    outcome: res.outcome.clone(),
                    stakes: res.stakes.clone(),
                    modifiers_json: serde_json::to_value(&res.modifiers).unwrap_or_default(),
                },
                EventCausalMeta {
                    actor_id: resolved_actor_id.clone(),
                    causal_event_ids: req.causal_event_ids,
                    visibility: req.visibility,
                },
            )?;
            res.event_id = Some(ev.seq);

            // Automatic difficulty-scaled Skill XP progression on live skill checks!
            let should_award_xp = req.award_skill_xp.unwrap_or(profile.auto_skill_xp);
            if should_award_xp {
                if let (Some(ref cid), Some(sk_name)) = (
                    &resolved_actor_id,
                    req.skill.as_deref().filter(|s| !s.trim().is_empty()),
                ) {
                    let has_skill_or_standard = actor_proj.as_ref().is_some_and(|ch| {
                        let tl = sk_name.trim().to_lowercase();
                        ch.current.skills.iter().any(|s| {
                            let sn = s.name.to_lowercase();
                            sn == tl || sn.contains(&tl) || tl.contains(&sn)
                        })
                    }) || lookup_skill_definition(&profile, sk_name)
                        .is_some();

                    if has_skill_or_standard {
                        let xp_gain = calculate_skill_xp_gain(
                            &res.outcome,
                            res.difficulty,
                            &profile.xp_curve,
                        );
                        if xp_gain > 0 {
                            if let Ok((prog, _)) = self.grant_skill_xp(
                                cid,
                                sk_name,
                                xp_gain,
                                Some(&profile.id),
                                &format!("Check '{}' ({})", res.action, res.outcome),
                            ) {
                                if prog.leveled_up {
                                    let _ = self.emit_signal(crate::signals::EngineSignal {
                                        id: String::new(),
                                        dedup_key: format!(
                                            "skill_rank_up:{cid}:{}:{}",
                                            slugify(&prog.skill_name),
                                            prog.new_rank
                                        ),
                                        code: "SKILL_RANK_UP".to_string(),
                                        severity: "info".to_string(),
                                        category: "progression".to_string(),
                                        title: format!(
                                            "Skill Rank Up: '{}' -> {}",
                                            prog.skill_name, prog.new_rank
                                        ),
                                        summary: format!(
                                            "{} advanced '{}' from {} to {} (proficiency {:+}).",
                                            actor_proj
                                                .as_ref()
                                                .map(|c| c.baseline.name.as_str())
                                                .unwrap_or(cid),
                                            prog.skill_name,
                                            prog.old_rank,
                                            prog.new_rank,
                                            prog.new_bonus
                                        ),
                                        entity_ids: vec![cid.clone()],
                                        location_id: res.location_id.clone(),
                                        suggested_actions: vec![],
                                        visibility: "player".to_string(),
                                        status: "active".to_string(),
                                        source_event_seq: res.event_id,
                                        created_at_world_time: String::new(),
                                        updated_at_world_time: String::new(),
                                    });
                                }
                                res.skill_progression = Some(prog);
                            }

                            // Coupled Activity XP: trickle into governing Stat Training XP & matching active Jobs!
                            if profile.auto_stat_and_job_xp {
                                let (st_gained, jb_gained) = self
                                    .award_coupled_activity_xp(
                                        cid,
                                        sk_name,
                                        req.stat.as_deref(),
                                        xp_gain,
                                        &profile,
                                        res.event_id,
                                    )
                                    .unwrap_or((None, Vec::new()));
                                res.stat_xp_gained = st_gained;
                                res.job_xp_gained = jb_gained;
                            }
                        }
                    }
                }
            }

            // Optional crit / fumble / fail-forward consequence table hook on RulesetProfile
            let hook_table: Option<(&str, &str)> = match res.outcome.as_str() {
                "critical_success" => profile
                    .critical_effect_table
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .map(|t| ("critical_effect", t)),
                "critical_failure" => profile
                    .fumble_effect_table
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .map(|t| ("fumble_effect", t)),
                "failure" | "fail" => profile
                    .fail_forward_table
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .map(|t| ("fail_forward_complication", t)),
                _ => None,
            };
            if let Some((hook_kind, table_id)) = hook_table {
                let draw_req = DrawTableRequest {
                    table_id: table_id.to_string(),
                    count: 1,
                    context: crate::mechanics::DrawContext {
                        location: res.location_id.clone(),
                        tags: vec![hook_kind.to_string()],
                        ..Default::default()
                    },
                    seed: Some(res.seed.wrapping_add(0x9E37_79B9_7F4A_7C15)),
                    replacement: true,
                    deck_scope: None,
                    reset_deck: false,
                    stage_discovery: Some(false),
                    log_to_ledger: true,
                    causal_event_ids: res.event_id.into_iter().collect(),
                };
                if let Ok(draw_out) = self.draw_random_table(draw_req) {
                    if let Some(first) = draw_out.draws.first() {
                        res.consequences
                            .push(format!("[{hook_kind}] {}", first.result));
                        res.triggered_effect = Some(serde_json::json!({
                            "kind": hook_kind,
                            "table_id": table_id,
                            "entry_id": first.entry_id,
                            "result": first.result,
                            "rarity": first.rarity,
                            "notes": first.notes,
                            "roll_value": first.roll_value,
                        }));
                    }
                }
            }

            self.maybe_compile()?;
        }

        Ok(res)
    }

    /// Resolves a contested / opposed check between 2+ participants with deterministic derived seeds
    /// and auto-hydrated character/environment modifiers.
    pub fn resolve_contest(&self, req: ContestRequest) -> Result<ContestResolution> {
        if req.action.trim().is_empty() {
            bail!("Contest `action` cannot be empty");
        }
        if req.participants.len() < 2 {
            bail!("resolve_contest requires at least 2 participants");
        }
        let profile = self.get_ruleset_profile_or_default(req.profile.as_deref())?;
        let base_seed = req.seed.unwrap_or_else(|| {
            use rand::Rng;
            rand::thread_rng().gen::<u64>()
        });

        let mut results = Vec::with_capacity(req.participants.len());
        let mut affected = Vec::new();
        let mut shared_loc: Option<String> = None;
        let mut all_warnings: Vec<String> = Vec::new();

        for (idx, p) in req.participants.iter().enumerate() {
            let cid = resolve_character_id(&self.db, &p.actor_id)?;
            let proj = load_character_projection(&self.db, &cid, None)?;
            let place = proj
                .current
                .current_location
                .as_deref()
                .and_then(|lid| load_place_projection(&self.db, lid, None).ok());
            let loc_id = place.as_ref().map(|pl| pl.baseline.id.clone());
            if shared_loc.is_none() {
                shared_loc = loc_id.clone();
            }
            affected.push(cid.clone());

            let actor_prof = self.db.get_character_profile(&cid).ok().flatten();
            let p_injuries = self.db.list_injuries(Some(&cid), false).unwrap_or_default();
            let econ_map = self.db.list_item_economics_map().unwrap_or_default();
            let p_enc = compute_encumbrance(&proj, &econ_map);
            let hydrate = p.auto_hydrate.unwrap_or(profile.auto_hydrate);
            let hydrated = if hydrate {
                collect_hydrated_modifiers_ext(
                    &profile,
                    Some(&proj),
                    actor_prof.as_ref(),
                    place.as_ref(),
                    p.stat.as_deref(),
                    p.skill.as_deref(),
                    p.technique.as_deref(),
                    &p.equipment,
                    &req.action,
                    HydrationExtras {
                        injuries: &p_injuries,
                        encumbrance: Some(&p_enc),
                    },
                )
            } else {
                HydrationOutcome::default()
            };

            if req.strict_validation && !hydrated.missing_refs.is_empty() {
                bail!(
                    "Strict validation failed for contest '{}' participant '{}': {}",
                    req.action,
                    cid,
                    hydrated.missing_refs.join(" | ")
                );
            }
            all_warnings.extend(hydrated.warnings.clone());

            let sub_seed = base_seed.wrapping_add((idx as u64).wrapping_mul(0x9E37_79B9));
            let single_req = CheckRequest {
                actor_id: Some(cid.clone()),
                action: req.action.clone(),
                profile: Some(profile.id.clone()),
                stat: p.stat.clone(),
                skill: p.skill.clone(),
                technique: p.technique.clone(),
                progression_track: p.progression_track.clone(),
                equipment: p.equipment.clone(),
                difficulty: 0,
                dc_tier: None,
                dc_factors: vec![],
                modifier: p.modifier,
                situational_modifiers: p.situational_modifiers.clone(),
                advantage: p.advantage.clone(),
                dice_override: p.dice_override.clone(),
                auto_hydrate: Some(hydrate),
                award_skill_xp: Some(false),
                stakes: req.stakes.clone(),
                seed: Some(sub_seed),
                dry_run: false,
                strict_validation: req.strict_validation,
                log_to_ledger: false,
                causal_event_ids: vec![],
                visibility: req.visibility.clone(),
            };
            let checked = evaluate_check(
                &profile,
                &single_req,
                hydrated.modifiers,
                hydrated.warnings,
                loc_id.clone(),
            )?;
            let role = if p.role.trim().is_empty() {
                if idx == 0 {
                    "initiator".to_string()
                } else if idx == 1 {
                    "defender".to_string()
                } else {
                    format!("participant-{}", idx + 1)
                }
            } else {
                p.role.clone()
            };
            results.push(ContestParticipantResult {
                actor_id: cid,
                role,
                expression: checked.expression,
                advantage: checked.advantage,
                seed: checked.seed,
                rolls: checked.rolls,
                kept: checked.kept,
                roll: checked.roll,
                modifiers: checked.modifiers,
                modifier: checked.modifier,
                total: checked.total,
                location_id: loc_id,
                warnings: checked.warnings,
            });
        }

        // Determine winner (higher total wins for roll_over/dice_pool/step_dice; lower roll_under wins if roll_under)
        let lower_wins = profile.resolution_mode == "roll_under";
        let mut ranked: Vec<usize> = (0..results.len()).collect();
        ranked.sort_by(|&a, &b| {
            if lower_wins {
                results[a].total.cmp(&results[b].total)
            } else {
                results[b].total.cmp(&results[a].total)
            }
        });

        let top_idx = ranked[0];
        let runner_idx = ranked[1];
        let raw_margin = if lower_wins {
            results[runner_idx].total - results[top_idx].total
        } else {
            results[top_idx].total - results[runner_idx].total
        };

        let tb = req.tie_breaker.trim().to_lowercase();
        let (winner_idx, is_tie) = if raw_margin > 0 {
            (Some(top_idx), false)
        } else {
            match tb.as_str() {
                "defender" => {
                    let def = results
                        .iter()
                        .position(|r| r.role.eq_ignore_ascii_case("defender"))
                        .unwrap_or(1);
                    (Some(def), true)
                }
                "higher_modifier" => {
                    if results[top_idx].modifier > results[runner_idx].modifier {
                        (Some(top_idx), true)
                    } else if results[runner_idx].modifier > results[top_idx].modifier {
                        (Some(runner_idx), true)
                    } else {
                        (None, true)
                    }
                }
                _ => (None, true),
            }
        };

        let winner_id = winner_idx.map(|i| results[i].actor_id.clone());
        let winner_role = winner_idx.map(|i| results[i].role.clone());

        let mut resolution = ContestResolution {
            action: req.action.clone(),
            profile_id: profile.id.clone(),
            resolution_mode: profile.resolution_mode.clone(),
            seed: base_seed,
            participants: results,
            winner_id: winner_id.clone(),
            winner_role,
            margin: raw_margin,
            is_tie,
            tie_breaker_used: tb,
            stakes: req.stakes.clone(),
            warnings: all_warnings,
            event_id: None,
        };

        if req.log_to_ledger {
            let summary = format!(
                "Contest '{}' [{}]: winner={} (margin {}){}",
                resolution.action,
                resolution.profile_id,
                winner_id.as_deref().unwrap_or("tie/draw"),
                resolution.margin,
                if resolution.stakes.is_empty() {
                    String::new()
                } else {
                    format!(" — stakes: {}", resolution.stakes)
                }
            );
            let ev = self.db.append_event_causal(
                shared_loc,
                affected,
                summary,
                EventPayload::ContestResolved {
                    action: resolution.action.clone(),
                    profile_id: resolution.profile_id.clone(),
                    seed: resolution.seed,
                    winner_id: resolution.winner_id.clone(),
                    margin: resolution.margin,
                    is_tie: resolution.is_tie,
                    stakes: resolution.stakes.clone(),
                    participants_json: serde_json::to_value(&resolution.participants)
                        .unwrap_or_default(),
                },
                EventCausalMeta {
                    actor_id: resolution.participants.first().map(|p| p.actor_id.clone()),
                    causal_event_ids: req.causal_event_ids,
                    visibility: req.visibility,
                },
            )?;
            resolution.event_id = Some(ev.seq);
            self.maybe_compile()?;
        }

        Ok(resolution)
    }

    /// Creates or updates a versioned random table (weighted, dice-range, nested, conditional, or loot).
    pub fn upsert_random_table(&self, table: RandomTable) -> Result<(RandomTable, WorldEvent)> {
        let mut normalized = normalize_random_table(table)?;
        let now = self.db.get_campaign_meta()?.clock.format_short();
        if let Some(existing) = self.db.get_random_table(&normalized.id)? {
            normalized.version = existing.version + 1;
            normalized.created_at_world_time = existing.created_at_world_time;
        } else {
            normalized.version = 1;
            normalized.created_at_world_time = now.clone();
        }
        normalized.updated_at_world_time = now;
        self.db.upsert_random_table(&normalized)?;

        let ev = self.db.append_event(
            None,
            vec![normalized.id.clone()],
            format!(
                "Random table '{}' [{}] v{} saved ({} entries).",
                normalized.name,
                normalized.category,
                normalized.version,
                normalized.entries.len()
            ),
            EventPayload::RandomTableUpserted {
                table_id: normalized.id.clone(),
                name: normalized.name.clone(),
                category: normalized.category.clone(),
                version: normalized.version,
                entry_count: normalized.entries.len(),
            },
        )?;
        self.maybe_compile()?;
        Ok((normalized, ev))
    }

    pub fn get_random_table(&self, table_id: &str) -> Result<RandomTable> {
        let id = slugify(table_id);
        self.db
            .get_random_table(&id)?
            .ok_or_else(|| anyhow!("Random table '{id}' not found"))
    }

    pub fn list_random_tables(&self) -> Result<Vec<RandomTable>> {
        self.db.list_random_tables()
    }

    /// Draws from a persistent random table with context filtering, stateful without-replacement decks,
    /// seeded repeatability, nested sub-tables, and automatic Staged Discovery Receipts for loot tables.
    pub fn draw_random_table(&self, mut req: DrawTableRequest) -> Result<DrawTableOutcome> {
        use rand::rngs::StdRng;
        use rand::{Rng, SeedableRng};

        let table = self.get_random_table(&req.table_id)?;
        let meta = self.db.get_campaign_meta()?;
        let now = meta.clock.format_short();

        // Auto-hydrate missing DrawContext fields from live campaign clock & place state!
        if req.context.season.is_none() {
            req.context.season = Some(meta.clock.season.clone());
        }
        let resolved_loc = match req
            .context
            .location
            .as_deref()
            .filter(|s| !s.trim().is_empty())
        {
            Some(raw) => {
                let pid = resolve_place_id(&self.db, raw).unwrap_or_else(|_| slugify(raw));
                if let Ok(pl) = load_place_projection(&self.db, &pid, None) {
                    if req.context.weather.is_none() && !pl.current.current_weather.is_empty() {
                        req.context.weather = Some(pl.current.current_weather.clone());
                    }
                    if req.context.place_type.is_none() && !pl.baseline.place_type.is_empty() {
                        req.context.place_type = Some(pl.baseline.place_type.clone());
                    }
                    for tag in &pl.baseline.tags {
                        if !req.context.tags.iter().any(|t| t.eq_ignore_ascii_case(tag)) {
                            req.context.tags.push(tag.clone());
                        }
                    }
                }
                req.context.location = Some(pid.clone());
                Some(pid)
            }
            None => None,
        };
        if req.context.weather.is_none() && !meta.clock.global_weather.is_empty() {
            req.context.weather = Some(meta.clock.global_weather.clone());
        }

        let deck_scope = req
            .deck_scope
            .clone()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| resolved_loc.clone())
            .unwrap_or_else(|| "global".to_string());

        let mut drawn_ids = if req.reset_deck {
            std::collections::BTreeSet::new()
        } else {
            self.db.get_table_drawn_ids(&table.id, &deck_scope)?
        };

        let seed = req.seed.unwrap_or_else(|| rand::thread_rng().gen::<u64>());
        let mut rng = StdRng::seed_from_u64(seed);
        let mut visited = std::collections::BTreeSet::new();

        let (eligible_count, draws) = execute_table_draw(
            &table,
            &req.context,
            req.count.max(1),
            req.replacement,
            &mut drawn_ids,
            &mut rng,
            0,
            &mut visited,
            &|sub_id| self.db.get_random_table(&slugify(sub_id)),
        )?;

        if !req.replacement || req.reset_deck {
            self.db
                .set_table_drawn_ids(&table.id, &deck_scope, &drawn_ids, &now)?;
        }

        // Stage loot/discovery receipt without auto-granting any item to any character!
        let should_stage = req
            .stage_discovery
            .unwrap_or(table.is_loot_table || table.category.eq_ignore_ascii_case("loot"));
        let mut staged_items: Vec<StagedDiscoveryItem> = Vec::new();
        if should_stage {
            for d in &draws {
                if let Some(ref li) = d.loot_item {
                    let mut item = li.clone();
                    item.index = staged_items.len();
                    staged_items.push(item);
                }
                for sub in &d.subtable_results {
                    if let Some(ref li) = sub.loot_item {
                        let mut item = li.clone();
                        item.index = staged_items.len();
                        staged_items.push(item);
                    }
                }
            }
        }

        let mut staged_discovery = if should_stage && !staged_items.is_empty() {
            let disc_id = format!("disc-{}-{:06x}", table.id, (seed & 0xFF_FFFF));
            Some(StagedDiscovery {
                id: disc_id,
                source_table_id: table.id.clone(),
                table_version: table.version,
                location_id: resolved_loc.clone(),
                source_description: req
                    .context
                    .source_description
                    .clone()
                    .unwrap_or_else(|| format!("Drawn from table '{}'", table.name)),
                seed,
                status: "pending".to_string(),
                items: staged_items,
                created_at_world_time: now,
                draw_event_id: None,
            })
        } else {
            None
        };

        let event_id = if req.log_to_ledger {
            let mut affected = vec![table.id.clone()];
            for p in &req.context.party {
                affected.push(slugify(p));
            }
            if let Some(ref disc) = staged_discovery {
                affected.push(disc.id.clone());
            }
            let result_labels: Vec<String> = draws.iter().map(|d| d.result.clone()).collect();
            let summary = format!(
                "Drew {}x from '{}' (v{}, seed {}): {}{}",
                draws.len(),
                table.name,
                table.version,
                seed,
                result_labels.join(" | "),
                staged_discovery
                    .as_ref()
                    .map(|d| format!(" [staged discovery: {} — NOT yet claimed]", d.id))
                    .unwrap_or_default()
            );
            let ev = self.db.append_event_causal(
                resolved_loc.clone(),
                affected,
                summary,
                EventPayload::RandomTableDrawn {
                    table_id: table.id.clone(),
                    table_version: table.version,
                    seed,
                    replacement: req.replacement,
                    count: draws.len(),
                    staged_discovery_id: staged_discovery.as_ref().map(|d| d.id.clone()),
                    results: result_labels,
                },
                EventCausalMeta {
                    actor_id: req.context.party.first().map(|s| slugify(s)),
                    causal_event_ids: req.causal_event_ids,
                    visibility: "public".to_string(),
                },
            )?;
            Some(ev.seq)
        } else {
            None
        };

        if let Some(ref mut disc) = staged_discovery {
            disc.draw_event_id = event_id;
            self.db.upsert_staged_discovery(disc)?;
        }

        self.maybe_compile()?;
        Ok(DrawTableOutcome {
            table_id: table.id,
            table_name: table.name,
            table_version: table.version,
            seed,
            replacement: req.replacement,
            deck_scope,
            eligible_entry_count: eligible_count,
            draws,
            staged_discovery,
            event_id,
        })
    }

    /// Atomically claims selected items from a Staged Discovery Receipt into a character's inventory
    /// (and optionally creates full carryable `CatalogItem`s with provenance). Prevents double-claiming!
    pub fn claim_discovery(
        &self,
        discovery_id: &str,
        claimant_id: &str,
        item_indices: Option<Vec<usize>>,
        create_catalog_items: bool,
        notes: &str,
    ) -> Result<(StagedDiscovery, Vec<String>, WorldEvent)> {
        let mut disc = self
            .db
            .get_staged_discovery(discovery_id)?
            .ok_or_else(|| anyhow!("Staged discovery '{discovery_id}' not found"))?;
        let cid = resolve_character_id(&self.db, claimant_id)?;
        let char_proj = load_character_projection(&self.db, &cid, None)?;

        let target_indices: Vec<usize> = match item_indices {
            Some(idxs) if !idxs.is_empty() => idxs,
            _ => disc
                .items
                .iter()
                .filter(|it| it.claimed_by.is_none())
                .map(|it| it.index)
                .collect(),
        };

        if target_indices.is_empty() {
            bail!("No unclaimed items remain in discovery '{discovery_id}'");
        }

        // Validate ALL indices before mutating anything (atomic guard — no partial duplication!)
        for &idx in &target_indices {
            let Some(item) = disc.items.iter().find(|it| it.index == idx) else {
                bail!("Invalid item index {idx} in discovery '{discovery_id}'");
            };
            if let Some(ref prev) = item.claimed_by {
                bail!(
                    "Item #{idx} ('{}') in discovery '{discovery_id}' was already claimed by '{prev}'",
                    item.name
                );
            }
        }

        let mut claimed_names = Vec::new();
        for &idx in &target_indices {
            if let Some(item) = disc.items.iter_mut().find(|it| it.index == idx) {
                item.claimed_by = Some(cid.clone());
                claimed_names.push(format!("{} (x{})", item.name, item.quantity));

                if create_catalog_items {
                    let item_slug = slugify(&format!("{}-{}", item.name, disc.id));
                    let cat = CatalogItem {
                        id: item_slug,
                        name: item.name.clone(),
                        item_type: item.item_type.clone(),
                        rarity_or_tier: item.rarity_or_tier.clone(),
                        slot: None,
                        quantity: item.quantity,
                        equipped: false,
                        condition_or_durability: item.condition_or_durability.clone(),
                        origin_and_maker: disc.source_description.clone(),
                        previous_owners: disc.location_id.clone().into_iter().collect(),
                        current_holder_id: Some(cid.clone()),
                        significance: format!(
                            "Claimed from staged discovery '{}' (table '{}', seed {}).",
                            disc.id, disc.source_table_id, disc.seed
                        ),
                        properties_and_effects: item.properties_and_effects.clone(),
                        description: item.description.clone(),
                        linked_text_id: None,
                        gm_notes: String::new(),
                        keywords: item.tags.clone(),
                        tags: item.tags.clone(),
                        related_ids: disc.location_id.clone().into_iter().collect(),
                        created_at_world_time: String::new(),
                        updated_at_world_time: String::new(),
                        ..Default::default()
                    };
                    let _ = self.upsert_catalog_item(cat, &format!("Claimed from {}", disc.id))?;
                } else {
                    let inv_item = Item {
                        name: item.name.clone(),
                        slot: None,
                        quantity: item.quantity,
                        equipped: false,
                        durability: Some(item.condition_or_durability.clone()),
                        tags: item.tags.clone(),
                        description: item.description.clone(),
                        ..Default::default()
                    };
                    let _ = self.add_item(
                        &cid,
                        inv_item,
                        &format!("Claimed from {} ({})", disc.source_description, disc.id),
                    )?;
                }
            }
        }

        let all_claimed = disc.items.iter().all(|it| it.claimed_by.is_some());
        disc.status = if all_claimed {
            "claimed".to_string()
        } else {
            "partially_claimed".to_string()
        };
        self.db.upsert_staged_discovery(&disc)?;

        let causal_parents: Vec<i64> = disc.draw_event_id.into_iter().collect();
        let ev = self.db.append_event_causal(
            disc.location_id
                .clone()
                .or(char_proj.current.current_location),
            vec![cid.clone(), disc.id.clone()],
            format!(
                "{} claimed {} from '{}' ({}){}",
                char_proj.baseline.name,
                claimed_names.join(", "),
                disc.source_description,
                disc.id,
                if notes.is_empty() {
                    String::new()
                } else {
                    format!(" — {notes}")
                }
            ),
            EventPayload::DiscoveryClaimed {
                discovery_id: disc.id.clone(),
                claimant_id: cid.clone(),
                claimed_items: claimed_names.clone(),
                notes: notes.to_string(),
            },
            EventCausalMeta {
                actor_id: Some(cid),
                causal_event_ids: causal_parents,
                visibility: "public".to_string(),
            },
        )?;
        self.maybe_compile()?;
        Ok((disc, claimed_names, ev))
    }

    pub fn list_staged_discoveries(
        &self,
        status_filter: Option<&str>,
    ) -> Result<Vec<StagedDiscovery>> {
        self.db.list_staged_discoveries(status_filter)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn start_encounter(
        &self,
        id: Option<String>,
        title: &str,
        encounter_type: &str,
        location_id: Option<String>,
        mut participants: Vec<EncounterParticipant>,
        auto_roll_initiative_dice: Option<&str>,
        zones: Vec<String>,
        environmental_notes: &str,
        seed: Option<u64>,
    ) -> Result<(EncounterState, WorldEvent)> {
        use rand::Rng;
        if title.trim().is_empty() {
            bail!("Encounter title cannot be empty");
        }
        if participants.is_empty() {
            bail!("Encounter must have at least one participant");
        }
        let enc_id = match id.filter(|s| !s.trim().is_empty()) {
            Some(s) => slugify(&s),
            None => slugify(title),
        };
        let resolved_loc = location_id
            .filter(|s| !s.trim().is_empty())
            .map(|l| resolve_place_id(&self.db, &l).unwrap_or_else(|_| slugify(&l)));
        let base_seed = seed.unwrap_or_else(|| rand::thread_rng().gen::<u64>());

        for (idx, p) in participants.iter_mut().enumerate() {
            if let Ok(cid) = resolve_character_id(&self.db, &p.entity_id) {
                p.entity_id = cid.clone();
                if p.name.trim().is_empty() {
                    if let Ok(ch) = load_character_projection(&self.db, &cid, None) {
                        p.name = ch.baseline.name;
                    }
                }
            } else {
                p.entity_id = slugify(&p.entity_id);
                if p.name.trim().is_empty() {
                    p.name = p.entity_id.clone();
                }
            }
            if let Some(init_dice) = auto_roll_initiative_dice {
                if p.initiative_roll.is_none() {
                    let r = roll_dice(
                        init_dice,
                        Some(base_seed.wrapping_add((idx as u64).wrapping_mul(0x517C_C1B7))),
                    )?;
                    p.initiative_roll = Some(r.total);
                    p.initiative += r.total;
                }
            }
            p.reaction_available = true;
            if p.status.trim().is_empty() {
                p.status = "active".to_string();
            }
        }

        let now = self.db.get_campaign_meta()?.clock.format_short();
        let mut enc = EncounterState {
            id: enc_id.clone(),
            title: title.to_string(),
            encounter_type: if encounter_type.trim().is_empty() {
                "combat".to_string()
            } else {
                encounter_type.trim().to_lowercase()
            },
            location_id: resolved_loc.clone(),
            status: "active".to_string(),
            round: 1,
            active_turn_index: 0,
            zones,
            environmental_notes: environmental_notes.to_string(),
            participants,
            action_log: vec![],
            outcome: String::new(),
            aftermath: String::new(),
            started_at_world_time: now,
            ended_at_world_time: None,
        };
        enc.sort_initiative();
        self.db.upsert_encounter(&enc)?;

        let p_ids: Vec<String> = enc
            .participants
            .iter()
            .map(|p| p.entity_id.clone())
            .collect();
        let mut affected = vec![enc.id.clone()];
        affected.extend(p_ids.clone());
        let ev = self.db.append_event(
            resolved_loc,
            affected,
            format!(
                "Encounter started: '{}' [{}] ({} participants; first up: {}).",
                enc.title,
                enc.encounter_type,
                enc.participants.len(),
                enc.active_participant()
                    .map(|p| p.name.as_str())
                    .unwrap_or("none")
            ),
            EventPayload::EncounterStarted {
                encounter_id: enc.id.clone(),
                title: enc.title.clone(),
                encounter_type: enc.encounter_type.clone(),
                participants: p_ids,
            },
        )?;
        self.maybe_compile()?;
        Ok((enc, ev))
    }

    #[allow(clippy::too_many_arguments)]
    pub fn resolve_encounter_action(
        &self,
        encounter_id: &str,
        actor_id: &str,
        action_type: &str,
        description: &str,
        target_ids: Vec<String>,
        new_position: Option<String>,
        new_range_band: Option<String>,
        resource_deltas: Vec<(String, String, i64)>, // (character_id, resource_name, delta)
        add_conditions: Vec<(String, StatusCondition)>,
        remove_conditions: Vec<(String, String)>,
        advance_turn: bool,
        causal_event_ids: Vec<i64>,
    ) -> Result<(EncounterState, WorldEvent)> {
        let eid = slugify(encounter_id);
        let mut enc = self
            .db
            .get_encounter(&eid)?
            .ok_or_else(|| anyhow!("Encounter '{eid}' not found"))?;
        if !enc.status.eq_ignore_ascii_case("active") {
            bail!("Encounter '{}' is already '{}'", enc.id, enc.status);
        }

        let resolved_actor =
            resolve_character_id(&self.db, actor_id).unwrap_or_else(|_| slugify(actor_id));
        let act_type = if action_type.trim().is_empty() {
            "action".to_string()
        } else {
            action_type.trim().to_lowercase()
        };

        // Update participant position/range/reaction if present
        if let Some(p) = enc
            .participants
            .iter_mut()
            .find(|p| p.entity_id == resolved_actor)
        {
            if act_type == "reaction" {
                if !p.reaction_available {
                    bail!(
                        "Participant '{}' has already spent their reaction this round",
                        p.name
                    );
                }
                p.reaction_available = false;
            }
            if let Some(pos) = new_position {
                p.position = pos;
            }
            if let Some(rb) = new_range_band {
                p.range_band = rb;
            }
        }

        // Apply live resource deltas and conditions to actual character projections!
        let mut sub_events = causal_event_ids;
        for (cid, res_name, delta) in resource_deltas {
            if let Ok((_, ev)) = self.modify_resource(
                &cid,
                &res_name,
                Some(delta),
                None,
                None,
                None,
                &format!(
                    "Encounter '{}' (Round {}): {}",
                    enc.title, enc.round, description
                ),
            ) {
                sub_events.push(ev.seq);
            }
        }
        for (cid, cond) in add_conditions {
            if let Ok((_, ev)) = self.add_condition(&cid, cond) {
                sub_events.push(ev.seq);
            }
        }
        for (cid, cond_name) in remove_conditions {
            if let Ok((_, ev)) = self.remove_condition(
                &cid,
                &cond_name,
                &format!("Encounter '{}' (Round {})", enc.title, enc.round),
            ) {
                sub_events.push(ev.seq);
            }
        }

        let resolved_targets: Vec<String> = target_ids
            .into_iter()
            .map(|t| resolve_character_id(&self.db, &t).unwrap_or_else(|_| slugify(&t)))
            .collect();

        let mut affected = vec![enc.id.clone(), resolved_actor.clone()];
        affected.extend(resolved_targets.clone());

        let ev = self.db.append_event_causal(
            enc.location_id.clone(),
            affected,
            format!(
                "[{} R{}] {} ({}): {}",
                enc.title, enc.round, resolved_actor, act_type, description
            ),
            EventPayload::EncounterActionResolved {
                encounter_id: enc.id.clone(),
                round: enc.round,
                actor_id: resolved_actor.clone(),
                action_type: act_type.clone(),
                description: description.to_string(),
                target_ids: resolved_targets.clone(),
            },
            EventCausalMeta {
                actor_id: Some(resolved_actor.clone()),
                causal_event_ids: sub_events,
                visibility: "public".to_string(),
            },
        )?;

        enc.action_log.push(EncounterLogEntry {
            round: enc.round,
            actor_id: resolved_actor,
            action_type: act_type,
            description: description.to_string(),
            target_ids: resolved_targets,
            event_id: Some(ev.seq),
        });

        if advance_turn {
            let _ = enc.advance_turn();
        }
        self.db.upsert_encounter(&enc)?;
        self.maybe_compile()?;
        Ok((enc, ev))
    }

    pub fn advance_encounter_turn(
        &self,
        encounter_id: &str,
        advance_world_minutes: Option<u64>,
    ) -> Result<(EncounterState, Option<String>)> {
        let eid = slugify(encounter_id);
        let mut enc = self
            .db
            .get_encounter(&eid)?
            .ok_or_else(|| anyhow!("Encounter '{eid}' not found"))?;
        if !enc.status.eq_ignore_ascii_case("active") {
            bail!("Encounter '{}' is already '{}'", enc.id, enc.status);
        }
        let prev_round = enc.round;
        let next_actor = enc.advance_turn();
        if enc.round > prev_round {
            if let Some(mins) = advance_world_minutes.filter(|&m| m > 0) {
                let _ = self.advance_time(
                    mins,
                    None,
                    Some(format!(
                        "Encounter '{}' advanced to Round {}",
                        enc.title, enc.round
                    )),
                )?;
            }
        }
        self.db.upsert_encounter(&enc)?;
        self.maybe_compile()?;
        Ok((enc, next_actor))
    }

    pub fn update_encounter_participant(
        &self,
        encounter_id: &str,
        participant: EncounterParticipant,
    ) -> Result<EncounterState> {
        let eid = slugify(encounter_id);
        let mut enc = self
            .db
            .get_encounter(&eid)?
            .ok_or_else(|| anyhow!("Encounter '{eid}' not found"))?;
        let pid = resolve_character_id(&self.db, &participant.entity_id)
            .unwrap_or_else(|_| slugify(&participant.entity_id));
        if let Some(existing) = enc.participants.iter_mut().find(|p| p.entity_id == pid) {
            if !participant.name.trim().is_empty() {
                existing.name = participant.name;
            }
            if !participant.side.trim().is_empty() {
                existing.side = participant.side;
            }
            if !participant.position.is_empty() {
                existing.position = participant.position;
            }
            if !participant.range_band.is_empty() {
                existing.range_band = participant.range_band;
            }
            if !participant.status.trim().is_empty() {
                existing.status = participant.status;
            }
            if !participant.notes.is_empty() {
                existing.notes = participant.notes;
            }
            if participant.initiative != 0 {
                existing.initiative = participant.initiative;
            }
            existing.reaction_available = participant.reaction_available;
        } else {
            let mut new_p = participant;
            new_p.entity_id = pid.clone();
            enc.participants.push(new_p);
            enc.sort_initiative();
        }
        self.db.upsert_encounter(&enc)?;
        let _ = self.db.append_event(
            enc.location_id.clone(),
            vec![eid.clone(), pid.clone()],
            format!("Encounter '{}' participant updated: {}", enc.title, pid),
            EventPayload::NarrativeEvent {
                title: format!("Encounter Participant Updated: {pid}"),
                details: format!("Updated participant '{pid}' in encounter '{}'", enc.title),
                tags: vec!["encounter".to_string(), "participant".to_string()],
            },
        )?;
        self.maybe_compile()?;
        Ok(enc)
    }

    /// Rolls a 2d6 encounter morale check for `side`. If the roll exceeds `threshold`
    /// (default 7, or derived from `faction_id`'s morale `0..=100` → `4..=11`), active
    /// participants on that side break (`fled`, or `surrendered` on margin >= 4) and a signal fires.
    pub fn encounter_morale_check(
        &self,
        encounter_id: &str,
        side: &str,
        threshold_opt: Option<i64>,
        faction_id_opt: Option<&str>,
        reason: &str,
        seed: Option<u64>,
    ) -> Result<(EncounterState, serde_json::Value, WorldEvent)> {
        let eid = slugify(encounter_id);
        let mut enc = self
            .db
            .get_encounter(&eid)?
            .ok_or_else(|| anyhow!("Encounter '{eid}' not found"))?;
        if enc.status != "active" {
            bail!("Encounter '{eid}' is not active (status: {})", enc.status);
        }
        let threshold = if let Some(t) = threshold_opt {
            t.clamp(2, 12)
        } else if let Some(fid) = faction_id_opt.filter(|s| !s.trim().is_empty()) {
            let fslug = slugify(fid);
            self.db
                .get_faction(&fslug)?
                .map(|f| (4 + ((f.morale.clamp(0, 100) * 7) / 100)).clamp(4, 11))
                .unwrap_or(7)
        } else {
            7
        };

        let dice = crate::dice::roll_dice("2d6", seed)?;
        let roll = dice.total;
        let broken = roll > threshold;
        let margin = roll - threshold;
        let new_status = if margin >= 4 { "surrendered" } else { "fled" };
        let mut affected_ids = Vec::new();
        if broken {
            for p in &mut enc.participants {
                if p.side.eq_ignore_ascii_case(side) && p.status.eq_ignore_ascii_case("active") {
                    p.status = new_status.to_string();
                    affected_ids.push(p.entity_id.clone());
                }
            }
            self.db.upsert_encounter(&enc)?;
        }

        let summary = if broken {
            format!(
                "Encounter '{}' morale BROKEN for side '{}' (2d6={} > threshold {}; {} participant(s) {}){}",
                enc.title,
                side,
                roll,
                threshold,
                affected_ids.len(),
                new_status,
                if reason.is_empty() {
                    String::new()
                } else {
                    format!(" — {reason}")
                }
            )
        } else {
            format!(
                "Encounter '{}' morale HELD for side '{}' (2d6={} <= threshold {}){}",
                enc.title,
                side,
                roll,
                threshold,
                if reason.is_empty() {
                    String::new()
                } else {
                    format!(" — {reason}")
                }
            )
        };

        let mut ev_entities = vec![enc.id.clone()];
        ev_entities.extend(affected_ids.clone());
        let ev = self.db.append_event(
            enc.location_id.clone(),
            ev_entities,
            summary.clone(),
            EventPayload::NarrativeEvent {
                title: format!(
                    "Morale {}: {}",
                    if broken { "Broken" } else { "Held" },
                    side
                ),
                details: summary.clone(),
                tags: vec!["encounter".to_string(), "morale".to_string()],
            },
        )?;

        if broken {
            let _ = self.emit_signal(EngineSignal {
                id: String::new(),
                dedup_key: format!(
                    "encounter_morale:{}:{}:r{}",
                    enc.id,
                    slugify(side),
                    enc.round
                ),
                category: "encounter".to_string(),
                code: "ENCOUNTER_MORALE_BROKEN".to_string(),
                severity: "warning".to_string(),
                title: format!("Morale broken: '{}' ({})", side, new_status),
                summary: summary.clone(),
                entity_ids: affected_ids.clone(),
                location_id: enc.location_id.clone(),
                suggested_actions: vec![],
                visibility: "player".to_string(),
                status: "active".to_string(),
                source_event_seq: Some(ev.seq),
                created_at_world_time: String::new(),
                updated_at_world_time: String::new(),
            });
        }
        self.maybe_compile()?;
        let outcome = serde_json::json!({
            "side": side,
            "roll": roll,
            "rolls": dice.rolls,
            "threshold": threshold,
            "morale_broken": broken,
            "new_status": if broken { serde_json::Value::String(new_status.to_string()) } else { serde_json::Value::Null },
            "affected_participants": affected_ids,
        });
        Ok((enc, outcome, ev))
    }

    pub fn end_encounter(
        &self,
        encounter_id: &str,
        outcome: &str,
        aftermath: &str,
    ) -> Result<(EncounterState, WorldEvent)> {
        let eid = slugify(encounter_id);
        let mut enc = self
            .db
            .get_encounter(&eid)?
            .ok_or_else(|| anyhow!("Encounter '{eid}' not found"))?;
        let now = self.db.get_campaign_meta()?.clock.format_short();
        enc.status = "ended".to_string();
        enc.outcome = outcome.to_string();
        enc.aftermath = aftermath.to_string();
        enc.ended_at_world_time = Some(now);
        self.db.upsert_encounter(&enc)?;

        let mut affected = vec![enc.id.clone()];
        for p in &enc.participants {
            affected.push(p.entity_id.clone());
        }
        let ev = self.db.append_event(
            enc.location_id.clone(),
            affected,
            format!(
                "Encounter ended: '{}' after {} round(s) — {}{}",
                enc.title,
                enc.round,
                outcome,
                if aftermath.is_empty() {
                    String::new()
                } else {
                    format!(" ({aftermath})")
                }
            ),
            EventPayload::EncounterEnded {
                encounter_id: enc.id.clone(),
                title: enc.title.clone(),
                rounds: enc.round,
                outcome: outcome.to_string(),
                aftermath: aftermath.to_string(),
            },
        )?;
        self.maybe_compile()?;
        Ok((enc, ev))
    }

    pub fn get_encounter(&self, encounter_id: &str) -> Result<EncounterState> {
        let eid = slugify(encounter_id);
        self.db
            .get_encounter(&eid)?
            .ok_or_else(|| anyhow!("Encounter '{eid}' not found"))
    }

    pub fn list_encounters(&self, status_filter: Option<&str>) -> Result<Vec<EncounterState>> {
        self.db.list_encounters(status_filter)
    }
}
