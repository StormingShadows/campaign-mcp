//! `engine::signals_glue` — moved verbatim from the former `engine.rs` monolith.
use super::*;

impl CampaignEngine {
    pub fn emit_signal(
        &self,
        sig: crate::signals::EngineSignal,
    ) -> Result<crate::signals::EngineSignal> {
        let now_str = self
            .db
            .get_campaign_meta()
            .map(|m| m.clock.format_short())
            .unwrap_or_default();
        let norm = sig.normalized(&now_str);
        self.db.upsert_signal(&norm)?;
        Ok(norm)
    }

    pub fn list_active_signals(
        &self,
        perspective: Option<&str>,
        place_id: Option<&str>,
        character_ids: &[String],
        include_gm_secrets: bool,
    ) -> Result<Vec<crate::signals::EngineSignal>> {
        let meta = self.db.get_campaign_meta()?;
        let all_chars = load_all_character_projections(&self.db, None)?;
        let all_places = load_all_place_projections(&self.db, None)?;
        let resolved_place = place_id
            .filter(|s| !s.trim().is_empty())
            .map(|p| resolve_place_id(&self.db, p).unwrap_or_else(|_| slugify(p)));

        let focus_set_opt: Option<std::collections::BTreeSet<String>> =
            if resolved_place.is_none() && character_ids.is_empty() {
                None
            } else {
                let mut set = std::collections::BTreeSet::new();
                if let Some(ref pid) = resolved_place {
                    set.insert(pid.clone());
                    if let Some(pp) = all_places.get(pid) {
                        for cid in &pp.current.present_characters {
                            set.insert(cid.clone());
                        }
                    }
                }
                for raw_cid in character_ids {
                    if !raw_cid.trim().is_empty() {
                        let cid = resolve_character_id(&self.db, raw_cid)
                            .unwrap_or_else(|_| slugify(raw_cid));
                        set.insert(cid);
                    }
                }
                Some(set)
            };

        let raw_persp = perspective
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("gm");
        let is_gm = raw_persp.eq_ignore_ascii_case("gm");
        let pov_actor: Option<String> = if is_gm || raw_persp.eq_ignore_ascii_case("player") {
            None
        } else {
            Some(resolve_character_id(&self.db, raw_persp).unwrap_or_else(|_| slugify(raw_persp)))
        };
        let pc_ids: std::collections::BTreeSet<String> = all_chars
            .values()
            .filter(|c| c.baseline.kind.eq_ignore_ascii_case("pc"))
            .map(|c| c.baseline.id.clone())
            .collect();

        let signals = crate::signals::evaluate_live_signals(
            &self.db,
            &all_chars,
            &all_places,
            focus_set_opt.as_ref(),
            resolved_place.as_deref(),
            &meta.clock.format_short(),
        )?;
        Ok(crate::signals::filter_signals_for_perspective(
            signals,
            raw_persp,
            pov_actor.as_deref(),
            &pc_ids,
            is_gm && include_gm_secrets,
        ))
    }

    pub fn list_director_directives(&self) -> Result<Vec<crate::signals::EngineSignal>> {
        let all = self.db.list_signals(None)?;
        let mut dirs: Vec<crate::signals::EngineSignal> = all
            .into_iter()
            .filter(|s| s.category.eq_ignore_ascii_case("director"))
            .collect();
        let status_rank = |st: &str| match st {
            "active" => 3u8,
            "paused" => 2u8,
            "acknowledged" => 1u8,
            _ => 0u8,
        };
        let sev_rank = |sv: &str| match sv {
            "critical" => 3u8,
            "warning" => 2u8,
            _ => 1u8,
        };
        dirs.sort_by(|a, b| {
            status_rank(&b.status)
                .cmp(&status_rank(&a.status))
                .then_with(|| sev_rank(&b.severity).cmp(&sev_rank(&a.severity)))
                .then_with(|| b.updated_at_world_time.cmp(&a.updated_at_world_time))
                .then_with(|| a.id.cmp(&b.id))
        });
        Ok(dirs)
    }

    pub fn update_signal(
        &self,
        id_or_dedup: &str,
        action_or_status: &str,
    ) -> Result<Option<crate::signals::EngineSignal>> {
        let act = action_or_status.trim().to_ascii_lowercase();
        if act == "delete" || act == "clear" {
            let _ = self.db.delete_signal(id_or_dedup)?;
            return Ok(None);
        }
        let new_status = match act.as_str() {
            "ack" | "acknowledge" | "acknowledged" => "acknowledged",
            "resolve" | "resolved" | "dismiss" => "resolved",
            "pause" | "paused" => "paused",
            "resume" | "reactivate" | "reopen" | "active" => "active",
            other => bail!("Unknown signal status/action '{other}'. Expected acknowledge, resolve, pause, active/resume, or delete."),
        };
        let now_str = self
            .db
            .get_campaign_meta()
            .map(|m| m.clock.format_short())
            .unwrap_or_default();
        if let Some(updated) = self
            .db
            .update_signal_status(id_or_dedup, new_status, &now_str)?
        {
            return Ok(Some(updated));
        }
        // Materialize live-derived signal so acknowledging/resolving suppresses it cleanly!
        if let Ok(live) = self.list_active_signals(Some("gm"), None, &[], true) {
            if let Some(mut found) = live
                .into_iter()
                .find(|s| s.id == id_or_dedup || s.dedup_key == id_or_dedup)
            {
                found.status = new_status.to_string();
                found.updated_at_world_time = now_str;
                self.db.upsert_signal(&found)?;
                return Ok(Some(found));
            }
        }
        Ok(None)
    }

    pub fn upsert_routine(
        &self,
        mut routine: crate::routines::CharacterRoutine,
    ) -> Result<(crate::routines::CharacterRoutine, WorldEvent)> {
        let cid = resolve_character_id(&self.db, &routine.character_id)?;
        routine.character_id = cid.clone();
        if routine.name.trim().is_empty() {
            bail!("Routine `name` cannot be empty");
        }
        if routine.id.trim().is_empty() {
            routine.id = slugify(&format!("{cid}-{}", routine.name));
        } else {
            routine.id = slugify(&routine.id);
        }
        routine.cadence_hours = routine.cadence_hours.max(1);
        if let Some(ref req_loc) = routine.require_location_id {
            let t = req_loc.trim();
            routine.require_location_id = if t.is_empty() {
                None
            } else {
                Some(resolve_place_id(&self.db, t).unwrap_or_else(|_| slugify(t)))
            };
        }
        routine.min_currency = routine
            .min_currency
            .into_iter()
            .map(|(k, v)| (normalize_currency_key(&k), v))
            .collect();
        routine.currency_deltas = routine
            .currency_deltas
            .into_iter()
            .map(|(k, v)| (normalize_currency_key(&k), v))
            .collect();

        let meta = self.db.get_campaign_meta()?;
        if routine.last_tick_total_hours.is_none() {
            if let Some(existing) = self.db.get_routine(&routine.id)? {
                routine.last_tick_total_hours = existing.last_tick_total_hours;
            }
            if routine.last_tick_total_hours.is_none() {
                routine.last_tick_total_hours = Some(meta.clock.total_hours());
            }
        }
        routine.updated_at_world_time = meta.clock.format_short();
        self.db.upsert_routine(&routine)?;

        let proj = load_character_projection(&self.db, &cid, None)?;
        let summary = format!(
            "Configured standing routine '{}' [{} | every {}h | {}] for {}",
            routine.name,
            routine.category,
            routine.cadence_hours,
            if routine.enabled {
                "enabled"
            } else {
                "disabled"
            },
            proj.baseline.name
        );
        let ev = self.append_event_vis(
            &routine.visibility,
            proj.current.current_location,
            vec![cid, routine.id.clone()],
            summary.clone(),
            EventPayload::NarrativeEvent {
                title: format!("Standing Routine Saved: {}", routine.name),
                details: summary,
                tags: vec!["routine".into(), routine.category.clone()],
            },
        )?;
        self.maybe_compile()?;
        Ok((routine, ev))
    }

    pub fn list_routines(
        &self,
        character_id: Option<&str>,
    ) -> Result<Vec<crate::routines::CharacterRoutine>> {
        let resolved = character_id
            .filter(|s| !s.trim().is_empty())
            .map(|raw| resolve_character_id(&self.db, raw).unwrap_or_else(|_| slugify(raw)));
        self.db.list_routines(resolved.as_deref())
    }

    pub fn delete_routine(&self, routine_id: &str) -> Result<bool> {
        let rid = slugify(routine_id);
        let removed = self.db.delete_routine(&rid)?;
        let _ = self.db.delete_signal(&format!("routine_paused:{rid}"));
        Ok(removed)
    }

    pub(crate) fn tick_character_routines(
        &self,
        prev_total_hours: i64,
        new_total_hours: i64,
        now_str: &str,
    ) -> Result<Vec<String>> {
        let mut digests = Vec::new();
        let routines = self.db.list_routines(None)?;
        if routines.is_empty() {
            return Ok(digests);
        }

        for mut r in routines {
            if !r.enabled {
                continue;
            }
            let cadence = r.cadence_hours.max(1);
            let anchor = r.last_tick_total_hours.unwrap_or(prev_total_hours);
            if new_total_hours <= anchor {
                continue;
            }
            let elapsed = (new_total_hours - anchor) as u64;
            let cycles = elapsed / cadence;
            if cycles == 0 {
                if r.last_tick_total_hours.is_none() {
                    r.last_tick_total_hours = Some(anchor);
                    self.db.upsert_routine(&r)?;
                }
                continue;
            }

            let Ok(proj) = load_character_projection(&self.db, &r.character_id, None) else {
                continue;
            };
            let cid = proj.baseline.id.clone();

            // 1. Evaluate guard conditions
            let mut guard_fail: Option<String> = None;
            if let Some(ref req_loc) = r.require_location_id {
                if proj.current.current_location.as_deref() != Some(req_loc.as_str()) {
                    guard_fail = Some(format!(
                        "{} is at '{}' instead of required '{}'",
                        proj.baseline.name,
                        proj.current
                            .current_location
                            .as_deref()
                            .unwrap_or("unknown"),
                        req_loc
                    ));
                }
            }
            if guard_fail.is_none() {
                if let Some(ref min_inj) = r.halt_on_injury_severity {
                    let thresh = crate::routines::injury_severity_rank(min_inj);
                    if thresh > 0 {
                        let active_inj =
                            self.db.list_injuries(Some(&cid), false).unwrap_or_default();
                        if let Some(hit) = active_inj.iter().find(|i| {
                            !i.status.eq_ignore_ascii_case("healed")
                                && crate::routines::injury_severity_rank(&i.severity) >= thresh
                        }) {
                            guard_fail = Some(format!(
                                "Halted due to {} injury '{}'",
                                hit.severity, hit.name
                            ));
                        }
                    }
                }
            }
            if guard_fail.is_none() && !r.halt_if_conditions.is_empty() {
                for hc in &r.halt_if_conditions {
                    let hcl = hc.trim().to_lowercase();
                    if !hcl.is_empty() {
                        if let Some(c) = proj
                            .current
                            .conditions
                            .iter()
                            .find(|c| c.name.to_lowercase().contains(&hcl))
                        {
                            guard_fail =
                                Some(format!("Halted due to active condition '{}'", c.name));
                            break;
                        }
                    }
                }
            }
            // Validate min_currency and negative currency_deltas purely in-memory
            // (never mutate DB balances via auto-change during validation!).
            let needs_currency_check = guard_fail.is_none()
                && (!r.min_currency.is_empty()
                    || r.currency_deltas.values().any(|d| *d < 0));
            let mut eff_cycles = cycles;
            if needs_currency_check {
                let ruleset = self.get_ruleset_profile_or_default(None)?;
                let initial_balances = self.db.list_currency_balances(&cid)?;

                if !r.min_currency.is_empty() {
                    let mut sim = initial_balances.clone();
                    for (curr, min_amt) in &r.min_currency {
                        let cur_key = normalize_currency_key(curr);
                        Self::simulate_currency_change_in_memory(
                            &mut sim,
                            &ruleset,
                            &cur_key,
                            *min_amt,
                        );
                        let bal = sim.get(&cur_key).copied().unwrap_or(0);
                        if bal < *min_amt {
                            guard_fail = Some(format!(
                                "Insufficient {cur_key} reserve (has {bal}, requires {min_amt})"
                            ));
                            break;
                        }
                    }
                }

                // Determine maximum simultaneously affordable cycles in 0..=cycles without DB writes
                if guard_fail.is_none() {
                    let neg_costs: Vec<(String, i64)> = r
                        .currency_deltas
                        .iter()
                        .filter(|(_, d)| **d < 0)
                        .map(|(c, d)| (normalize_currency_key(c), d.unsigned_abs() as i64))
                        .collect();
                    if !neg_costs.is_empty() {
                        let can_pay_cycles = |k: u64| -> std::result::Result<(), (String, i64, i64)> {
                            let mut sim = initial_balances.clone();
                            for (cur_key, cost_per) in &neg_costs {
                                let total_cost = cost_per.saturating_mul(k as i64);
                                Self::simulate_currency_change_in_memory(
                                    &mut sim,
                                    &ruleset,
                                    cur_key,
                                    total_cost,
                                );
                                let bal = sim.get(cur_key).copied().unwrap_or(0);
                                if bal < total_cost {
                                    return Err((cur_key.clone(), *cost_per, bal));
                                }
                                sim.insert(cur_key.clone(), bal - total_cost);
                            }
                            Ok(())
                        };

                        if can_pay_cycles(cycles).is_err() {
                            match can_pay_cycles(1) {
                                Err((cur_key, cost_per, bal)) => {
                                    guard_fail = Some(format!(
                                        "Insufficient {cur_key} to pay routine cost ({cost_per} {cur_key}/cycle; balance {bal})"
                                    ));
                                }
                                Ok(()) => {
                                    // Binary search highest affordable k in 1..cycles
                                    let mut lo: u64 = 1;
                                    let mut hi: u64 = cycles.saturating_sub(1);
                                    while lo < hi {
                                        let mid = lo + (hi - lo + 1) / 2;
                                        if can_pay_cycles(mid).is_ok() {
                                            lo = mid;
                                        } else {
                                            hi = mid - 1;
                                        }
                                    }
                                    eff_cycles = lo;
                                }
                            }
                        }
                    }
                }
            }

            let is_secret_routine = r.visibility.eq_ignore_ascii_case("gm_secret");
            let routine_sig_vis = if is_secret_routine {
                "gm_secret"
            } else {
                "player"
            };
            let routine_ev_vis = if is_secret_routine {
                "gm_secret"
            } else {
                "public"
            };

            if let Some(reason_msg) = guard_fail {
                r.paused_reason = reason_msg.clone();
                r.last_tick_total_hours = Some(anchor + (cycles * cadence) as i64);
                r.updated_at_world_time = now_str.to_string();
                self.db.upsert_routine(&r)?;
                let _ = self.emit_signal(crate::signals::EngineSignal {
                    id: String::new(),
                    dedup_key: format!("routine_paused:{}", r.id),
                    code: "ROUTINE_PAUSED".to_string(),
                    severity: "warning".to_string(),
                    category: "routine".to_string(),
                    title: format!("Routine Paused: '{}' ({})", r.name, proj.baseline.name),
                    summary: reason_msg,
                    entity_ids: vec![cid],
                    location_id: proj.current.current_location,
                    suggested_actions: vec![
                        "Address the blocking condition/location/funds to resume routine ticks."
                            .to_string(),
                    ],
                    visibility: routine_sig_vis.to_string(),
                    status: "active".to_string(),
                    source_event_seq: None,
                    created_at_world_time: now_str.to_string(),
                    updated_at_world_time: now_str.to_string(),
                });
                continue;
            }

            // Clear any prior paused notice
            if !r.paused_reason.is_empty() {
                r.paused_reason.clear();
                let _ = self.db.delete_signal(&format!("routine_paused:{}", r.id));
            }

            let mut applied_parts: Vec<String> = Vec::new();
            let reason_tag = format!("Routine '{}' ({} cycle(s))", r.name, eff_cycles);

            // Apply currency deltas
            for (curr, delta) in &r.currency_deltas {
                if *delta == 0 {
                    continue;
                }
                let total_d = delta.saturating_mul(eff_cycles as i64);
                let cur_key = normalize_currency_key(curr);
                if total_d > 0 {
                    if let Some(ref cp_owner) = r.counterparty_id {
                        let cpo = slugify(cp_owner);
                        let cp_bal = self.db.get_currency_balance(&cpo, &cur_key)?;
                        if cp_bal >= total_d {
                            let _ =
                                self.transfer_currency(&cpo, &cid, total_d, &cur_key, &reason_tag);
                        } else {
                            let cur_bal = self.db.get_currency_balance(&cid, &cur_key)?;
                            self.db.set_currency_balance(
                                &cid,
                                &cur_key,
                                cur_bal + total_d,
                                now_str,
                            )?;
                        }
                    } else {
                        let cur_bal = self.db.get_currency_balance(&cid, &cur_key)?;
                        self.db
                            .set_currency_balance(&cid, &cur_key, cur_bal + total_d, now_str)?;
                    }
                    applied_parts.push(format!("+{total_d} {cur_key}"));
                } else {
                    let cost = total_d.unsigned_abs() as i64;
                    let mut cur_bal = self.db.get_currency_balance(&cid, &cur_key)?;
                    if cur_bal < cost {
                        let _ = self.try_make_currency_change(&cid, &cur_key, cost, now_str);
                        cur_bal = self.db.get_currency_balance(&cid, &cur_key)?;
                    }
                    let new_bal = (cur_bal - cost).max(0);
                    self.db
                        .set_currency_balance(&cid, &cur_key, new_bal, now_str)?;
                    if let Some(ref cp_owner) = r.counterparty_id {
                        let cpo = slugify(cp_owner);
                        let cpb = self.db.get_currency_balance(&cpo, &cur_key)?;
                        self.db
                            .set_currency_balance(&cpo, &cur_key, cpb + cost, now_str)?;
                    }
                    applied_parts.push(format!("-{cost} {cur_key}"));
                }
            }

            // Apply resource deltas
            for (res_name, delta) in &r.resource_deltas {
                if *delta != 0 {
                    let total_d = delta.saturating_mul(eff_cycles as i64);
                    let _ = self.modify_resource(
                        &cid,
                        res_name,
                        Some(total_d),
                        None,
                        None,
                        None,
                        &reason_tag,
                    );
                    applied_parts.push(format!("{res_name} {total_d:+}"));
                }
            }

            // Apply progression XP
            for (track_id, xp_per) in &r.progression_xp {
                let total_xp = xp_per.saturating_mul(eff_cycles);
                if total_xp > 0 {
                    if let Ok((resp, _)) = self.advance_progression_xp_vis(
                        &cid,
                        track_id,
                        total_xp,
                        &reason_tag,
                        routine_ev_vis,
                    ) {
                        let stg = resp["track"]["sub_stage_label"]
                            .as_str()
                            .filter(|s| !s.is_empty())
                            .or_else(|| resp["track"]["major_stage_name"].as_str())
                            .unwrap_or(track_id);
                        applied_parts.push(format!("{track_id} +{total_xp} XP ({stg})"));
                    }
                }
            }

            // Apply skill XP
            for (sk_name, xp_per) in &r.skill_xp {
                let total_xp = xp_per.saturating_mul(eff_cycles);
                if total_xp > 0 {
                    if let Ok((prog, _)) =
                        self.grant_skill_xp(&cid, sk_name, total_xp, None, &reason_tag)
                    {
                        applied_parts.push(format!(
                            "{} +{total_xp} XP ({})",
                            prog.skill_name, prog.new_rank
                        ));
                    }
                }
            }

            // Apply job XP
            for (job_id, xp_per) in &r.job_xp {
                let total_xp = xp_per.saturating_mul(eff_cycles);
                if total_xp > 0 {
                    let _ = self.manage_player_character_action(
                        Some(&cid),
                        "adjust_job_xp",
                        &serde_json::json!({
                            "job_id": job_id,
                            "delta_xp": total_xp as i64,
                            "reason": reason_tag
                        }),
                    );
                    applied_parts.push(format!("job:{job_id} +{total_xp} XP"));
                }
            }

            // Apply stat training XP
            for (stat_name, xp_per) in &r.stat_training_xp {
                let total_xp = xp_per.saturating_mul(eff_cycles);
                if total_xp > 0 {
                    let _ = self.manage_player_character_action(
                        Some(&cid),
                        "adjust_stat_xp",
                        &serde_json::json!({
                            "stat": stat_name,
                            "delta_xp": total_xp as i64,
                            "reason": reason_tag
                        }),
                    );
                    applied_parts.push(format!("stat:{stat_name} +{total_xp} XP"));
                }
            }

            // Advance anchor by full elapsed cycles (preventing retroactive backlog bursts)
            // and emit a shortfall signal if only a subset of elapsed cycles were affordable.
            r.last_tick_total_hours = Some(anchor + (cycles * cadence) as i64);
            r.updated_at_world_time = now_str.to_string();
            self.db.upsert_routine(&r)?;

            if eff_cycles < cycles {
                let skipped = cycles - eff_cycles;
                let _ = self.emit_signal(crate::signals::EngineSignal {
                    id: String::new(),
                    dedup_key: format!("routine_shortfall:{}", r.id),
                    code: "ROUTINE_SHORTFALL".to_string(),
                    severity: "warning".to_string(),
                    category: "routine".to_string(),
                    title: format!("Routine Shortfall: '{}' ({})", r.name, proj.baseline.name),
                    summary: format!(
                        "Paid {eff_cycles}/{cycles} elapsed cycle(s) for '{}'; {skipped} unaffordable cycle(s) skipped due to insufficient funds.",
                        r.name
                    ),
                    entity_ids: vec![cid.clone()],
                    location_id: proj.current.current_location.clone(),
                    suggested_actions: vec![
                        "Replenish funds or adjust routine costs if arrears/consequences should follow."
                            .to_string(),
                    ],
                    visibility: routine_sig_vis.to_string(),
                    status: "active".to_string(),
                    source_event_seq: None,
                    created_at_world_time: now_str.to_string(),
                    updated_at_world_time: now_str.to_string(),
                });
            } else {
                let _ = self.db.delete_signal(&format!("routine_shortfall:{}", r.id));
            }

            if !applied_parts.is_empty() {
                let digest = format!(
                    "{}{} — Routine '{}' x{} cycle(s): {}",
                    if is_secret_routine {
                        "[GM SECRET] "
                    } else {
                        ""
                    },
                    proj.baseline.name,
                    r.name,
                    eff_cycles,
                    applied_parts.join(", ")
                );
                let ev = self.append_event_vis(
                    routine_ev_vis,
                    proj.current.current_location.clone(),
                    vec![cid.clone(), r.id.clone()],
                    digest.clone(),
                    EventPayload::NarrativeEvent {
                        title: format!(
                            "{}Routine Completed: {}",
                            if is_secret_routine {
                                "[GM SECRET] "
                            } else {
                                ""
                            },
                            r.name
                        ),
                        details: digest.clone(),
                        tags: vec!["routine".into(), r.category.clone()],
                    },
                )?;
                let _ = self.emit_signal(crate::signals::EngineSignal {
                    id: String::new(),
                    dedup_key: format!("routine_digest:{}", r.id),
                    code: "ROUTINE_DIGEST".to_string(),
                    severity: "info".to_string(),
                    category: "routine".to_string(),
                    title: format!(
                        "{} — '{}' ({} cycle(s))",
                        proj.baseline.name, r.name, eff_cycles
                    ),
                    summary: applied_parts.join(", "),
                    entity_ids: vec![cid],
                    location_id: proj.current.current_location,
                    suggested_actions: vec![],
                    visibility: routine_sig_vis.to_string(),
                    status: "active".to_string(),
                    source_event_seq: Some(ev.seq),
                    created_at_world_time: now_str.to_string(),
                    updated_at_world_time: now_str.to_string(),
                });
                digests.push(digest);
            }
        }
        Ok(digests)
    }

    pub(crate) fn lookup_stage_rule(
        track: &CharacterProgressionTrack,
        ladder: Option<&ProgressionLadder>,
        major_idx: u32,
        sub_stage: u32,
    ) -> Option<crate::routines::StageTransitionRule> {
        let composite_key = format!("{major_idx}:{sub_stage}");
        if let Some(r) = track.stage_rules.get(&composite_key) {
            return Some(r.clone());
        }
        if major_idx == 0 {
            if let Some(r) = track.stage_rules.get(&sub_stage.to_string()) {
                return Some(r.clone());
            }
        }
        // Fallback: if track has a single major stage or keyed by 1-based stage name/number
        if let Some(r) = track.stage_rules.get(&sub_stage.to_string()) {
            if ladder.is_none_or(|l| l.stages.len() <= 1) {
                return Some(r.clone());
            }
        }
        if let Some(lad) = ladder {
            if let Some(st) = lad.stages.get(major_idx as usize) {
                if let Some(r) = st.sub_stage_rules.get(&sub_stage) {
                    return Some(r.clone());
                }
                if sub_stage == 1 {
                    if let Some(ref r) = st.stage_rule {
                        return Some(r.clone());
                    }
                }
            }
        }
        None
    }

    pub fn apply_stage_transition_rule(
        &self,
        character_id: &str,
        track_name: &str,
        stage_label: &str,
        rule: &crate::routines::StageTransitionRule,
        source_event_seq: Option<i64>,
    ) -> Result<serde_json::Value> {
        let cid = resolve_character_id(&self.db, character_id)?;
        let now_str = self.db.get_campaign_meta()?.clock.format_short();
        let proj = load_character_projection(&self.db, &cid, None)?;
        let mut prof = self.get_character_profile(&cid)?;
        let mut changes: Vec<String> = Vec::new();
        let mut avatar_changed = false;

        // Preserve Day-1 baseline measurements/height/weight automatically before applying first transformation!
        if !rule.height.trim().is_empty() {
            if prof.avatar.baseline_height.trim().is_empty()
                && !prof.avatar.height.trim().is_empty()
            {
                prof.avatar.baseline_height = prof.avatar.height.clone();
            }
            prof.avatar.height = rule.height.trim().to_string();
            avatar_changed = true;
            changes.push(format!("Height -> {}", prof.avatar.height));
        }
        if !rule.weight.trim().is_empty() {
            if prof.avatar.baseline_weight.trim().is_empty()
                && !prof.avatar.weight.trim().is_empty()
            {
                prof.avatar.baseline_weight = prof.avatar.weight.clone();
            }
            prof.avatar.weight = rule.weight.trim().to_string();
            avatar_changed = true;
            changes.push(format!("Weight -> {}", prof.avatar.weight));
        }
        if !rule.measurements.is_empty() {
            if prof.avatar.baseline_measurements.is_empty() && !prof.avatar.measurements.is_empty()
            {
                prof.avatar.baseline_measurements = prof.avatar.measurements.clone();
            }
            let mut m_list = Vec::new();
            for (k, v) in &rule.measurements {
                let nk = crate::autonomy::normalize_measurement_key(k);
                if !nk.is_empty() && !v.trim().is_empty() {
                    prof.avatar
                        .measurements
                        .insert(nk.clone(), v.trim().to_string());
                    m_list.push(format!("{nk} {}", v.trim()));
                }
            }
            if !m_list.is_empty() {
                avatar_changed = true;
                changes.push(format!("Measurements: {}", m_list.join(", ")));
            }
        }

        if !rule.appearance_stage.trim().is_empty() {
            prof.avatar.appearance_stage = rule.appearance_stage.trim().to_string();
            avatar_changed = true;
        }
        if !rule.avatar_summary.trim().is_empty() {
            prof.avatar.avatar_summary = rule.avatar_summary.trim().to_string();
            avatar_changed = true;
        }
        if !rule.body_type_or_build.trim().is_empty() {
            prof.avatar.body_type_or_build = rule.body_type_or_build.trim().to_string();
            avatar_changed = true;
        }
        if !rule.silhouette.trim().is_empty() {
            prof.avatar.silhouette = rule.silhouette.trim().to_string();
            avatar_changed = true;
        }
        if !rule.posture_and_gait.trim().is_empty() {
            prof.avatar.posture_and_gait = rule.posture_and_gait.trim().to_string();
            avatar_changed = true;
        }
        if !rule.proportions_summary.trim().is_empty() {
            prof.avatar.proportions_summary = rule.proportions_summary.trim().to_string();
            avatar_changed = true;
        }
        if !rule.clothing_fit.trim().is_empty() {
            prof.avatar.clothing_fit = rule.clothing_fit.trim().to_string();
            avatar_changed = true;
        }
        if !rule.face_shape_and_features.trim().is_empty() {
            prof.avatar.face_shape_and_features = rule.face_shape_and_features.trim().to_string();
            avatar_changed = true;
        }
        if !rule.skin_tone_and_texture.trim().is_empty() {
            prof.avatar.skin_tone_and_texture = rule.skin_tone_and_texture.trim().to_string();
            avatar_changed = true;
        }
        if !rule.hair.trim().is_empty() {
            prof.avatar.hair = rule.hair.trim().to_string();
            avatar_changed = true;
        }
        if let Some(ref fh) = rule.facial_hair {
            prof.avatar.facial_hair = fh.trim().to_string();
            avatar_changed = true;
            changes.push(if prof.avatar.facial_hair.is_empty() {
                "Facial hair cleared".to_string()
            } else {
                format!("Facial hair -> {}", prof.avatar.facial_hair)
            });
        }
        if !rule.voice_and_speech.trim().is_empty() {
            prof.avatar.voice_and_speech = rule.voice_and_speech.trim().to_string();
            avatar_changed = true;
        }
        if !rule.perceived_change_note.trim().is_empty() {
            prof.avatar.perceived_change_note = rule.perceived_change_note.trim().to_string();
            avatar_changed = true;
        }
        if !rule.next_transformation_trajectory.trim().is_empty() {
            prof.avatar.transformation_trajectory =
                rule.next_transformation_trajectory.trim().to_string();
        }
        if !rule.visual_prompt_anchor.trim().is_empty() {
            prof.avatar.visual_prompt_anchor = rule.visual_prompt_anchor.trim().to_string();
            avatar_changed = true;
            changes.push("Updated visual_prompt_anchor".to_string());
        }
        if !rule.body_constitution.trim().is_empty() {
            prof.body_constitution = rule.body_constitution.trim().to_string();
            changes.push("Updated body_constitution".to_string());
        }
        if !rule.body_tempering.trim().is_empty() {
            prof.body_tempering = rule.body_tempering.trim().to_string();
            changes.push("Updated body_tempering".to_string());
        }

        for rt in &rule.retire_traits {
            let rt_trimmed = rt.trim();
            if rt_trimmed.is_empty() {
                continue;
            }
            let rt_slug = slugify(rt_trimmed);
            let before = prof.traits_and_perks.len();
            prof.traits_and_perks.retain(|t| {
                t.id != rt_trimmed
                    && t.id != rt_slug
                    && !t.name.eq_ignore_ascii_case(rt_trimmed)
            });
            if prof.traits_and_perks.len() < before {
                changes.push(format!("Retired trait: {rt_trimmed}"));
            }
        }

        if rule.unspent_stat_points_delta != 0 {
            prof.unspent_stat_points =
                (prof.unspent_stat_points + rule.unspent_stat_points_delta).max(0);
            changes.push(format!(
                "Unspent stat points {:+} (now {})",
                rule.unspent_stat_points_delta, prof.unspent_stat_points
            ));
        }

        for gt in &rule.grant_traits {
            let tid = if gt.id.trim().is_empty() {
                slugify(&gt.name)
            } else {
                slugify(&gt.id)
            };
            let tr_obj = CharacterTrait {
                id: tid.clone(),
                name: gt.name.clone(),
                category: gt.category.clone(),
                rank_or_grade: gt.rank_or_grade.clone(),
                active: gt.active,
                effect: gt.effect.clone(),
                notes: gt.notes.clone(),
            };
            if let Some(ex) = prof
                .traits_and_perks
                .iter_mut()
                .find(|x| x.id == tid || x.name.eq_ignore_ascii_case(&gt.name))
            {
                *ex = tr_obj;
            } else {
                prof.traits_and_perks.push(tr_obj);
            }
            changes.push(format!("Trait granted: {}", gt.name));
        }

        if avatar_changed || !rule.checkpoint_summary.trim().is_empty() {
            let cp_stage = if !rule.appearance_stage.trim().is_empty() {
                rule.appearance_stage.trim().to_string()
            } else {
                format!("{track_name} — {stage_label}")
            };
            let cp = crate::autonomy::AppearanceCheckpoint {
                stage: cp_stage.clone(),
                world_time: now_str.clone(),
                summary: if !rule.checkpoint_summary.trim().is_empty() {
                    rule.checkpoint_summary.trim().to_string()
                } else {
                    changes.join("; ")
                },
                height: prof.avatar.height.clone(),
                weight: prof.avatar.weight.clone(),
                measurements: prof.avatar.measurements.clone(),
            };
            if let Some(ex) = prof
                .avatar
                .transformation_log
                .iter_mut()
                .find(|x| x.stage.eq_ignore_ascii_case(&cp_stage))
            {
                *ex = cp;
            } else {
                prof.avatar.transformation_log.push(cp);
            }
            if !prof.avatar.height.is_empty() || !prof.avatar.body_type_or_build.is_empty() {
                prof.height_and_build = [
                    prof.avatar.height.as_str(),
                    prof.avatar.weight.as_str(),
                    prof.avatar.body_type_or_build.as_str(),
                ]
                .iter()
                .filter(|s| !s.is_empty())
                .copied()
                .collect::<Vec<_>>()
                .join(" • ");
            }
        }

        prof.updated_at_world_time = now_str.clone();
        self.db.upsert_character_profile(&prof)?;

        // Stat overrides & deltas
        let reason_note = format!("Stage rule: {track_name} ({stage_label})");
        for (st_k, st_v) in &rule.stat_set {
            let _ = self.modify_stat(&cid, st_k, None, Some(*st_v), &reason_note)?;
            changes.push(format!("{st_k} = {st_v}"));
        }
        for (st_k, st_d) in &rule.stat_deltas {
            if *st_d != 0 {
                let _ = self.modify_stat(&cid, st_k, Some(*st_d), None, &reason_note)?;
                changes.push(format!("{st_k} {st_d:+}"));
            }
        }

        // Remove & upsert conditions
        for rc in &rule.remove_conditions {
            if !rc.trim().is_empty() {
                let _ = self.remove_condition(&cid, rc.trim(), &reason_note);
                changes.push(format!("Cleared condition '{rc}'"));
            }
        }
        for uc in &rule.upsert_conditions {
            if !uc.name.trim().is_empty() {
                let _ = self.add_condition(
                    &cid,
                    StatusCondition {
                        name: uc.name.clone(),
                        kind: uc.kind.clone(),
                        severity: uc.severity.clone(),
                        duration: uc.duration.clone(),
                        source: if uc.source.is_empty() {
                            format!("{track_name} ({stage_label})")
                        } else {
                            uc.source.clone()
                        },
                        notes: uc.notes.clone(),
                        ..Default::default()
                    },
                )?;
                changes.push(format!("Condition: {} ({})", uc.name, uc.severity));
            }
        }

        // Optional track active_properties replacement & dirty-field audit
        let track_slug = slugify(track_name);
        let mut matched_track = self
            .db
            .list_character_progressions(&cid)
            .unwrap_or_default()
            .into_iter()
            .find(|t| t.track_id == track_slug || t.name.eq_ignore_ascii_case(track_name));
        if !rule.replace_track_properties.is_empty() {
            if let Some(ref mut tr) = matched_track {
                tr.active_properties = rule.replace_track_properties.clone();
                tr.updated_at_world_time = now_str.clone();
                let _ = self.db.upsert_character_progression(tr);
                changes.push(format!(
                    "Replaced {} active_properties on '{}'",
                    tr.active_properties.len(),
                    tr.track_id
                ));
            }
        }

        // Detect parallel prose/linked fields that were NOT updated by this rule so nothing goes silently stale
        let mut dirty_fields: Vec<String> = Vec::new();
        let mut suggested_actions: Vec<String> = Vec::new();
        if avatar_changed
            && rule.visual_prompt_anchor.trim().is_empty()
            && !prof.avatar.visual_prompt_anchor.trim().is_empty()
        {
            dirty_fields.push("avatar.visual_prompt_anchor".to_string());
            suggested_actions.push(format!(
                "Update visual_prompt_anchor for '{cid}' via character(op='pc_sheet', sub_action='update_avatar')"
            ));
        }
        let mech_changed = avatar_changed
            || !rule.stat_set.is_empty()
            || !rule.stat_deltas.is_empty()
            || !rule.upsert_conditions.is_empty()
            || !rule.remove_conditions.is_empty();
        if mech_changed
            && rule.body_constitution.trim().is_empty()
            && !prof.body_constitution.trim().is_empty()
        {
            dirty_fields.push("profile.body_constitution".to_string());
            suggested_actions.push(format!(
                "Sync profile.body_constitution for '{cid}' to {stage_label}"
            ));
        }
        if avatar_changed
            && rule.body_tempering.trim().is_empty()
            && !prof.body_tempering.trim().is_empty()
        {
            dirty_fields.push("profile.body_tempering".to_string());
            suggested_actions.push(format!(
                "Sync profile.body_tempering for '{cid}' to {stage_label}"
            ));
        }
        if let Some(ref tr) = matched_track {
            let stg_lower = stage_label.to_ascii_lowercase();
            let sub_lower = tr.sub_stage_label.to_ascii_lowercase();
            if rule.replace_track_properties.is_empty()
                && !tr.active_properties.is_empty()
                && !tr.active_properties.iter().any(|p| {
                    let pl = p.to_ascii_lowercase();
                    (!stg_lower.is_empty() && pl.contains(&stg_lower))
                        || (!sub_lower.is_empty() && pl.contains(&sub_lower))
                })
            {
                dirty_fields.push(format!("progression.{}.active_properties", tr.track_id));
                suggested_actions.push(format!(
                    "Review/update active_properties on progression track '{}'",
                    tr.track_id
                ));
            }
            for tech in &proj.current.techniques {
                if tech.progression_track_id.as_deref() == Some(tr.track_id.as_str()) {
                    let combined = format!(
                        "{} {}",
                        tech.tier.to_ascii_lowercase(),
                        tech.mastery.to_ascii_lowercase()
                    );
                    let reflects_stage = (!stg_lower.is_empty() && combined.contains(&stg_lower))
                        || (!sub_lower.is_empty() && combined.contains(&sub_lower));
                    if !reflects_stage {
                        dirty_fields.push(format!("technique:{}", tech.name));
                        suggested_actions.push(format!(
                            "Sync linked technique '{}' mastery/tier to {stage_label}",
                            tech.name
                        ));
                    }
                }
            }
        }

        // Re-evaluate worn garment fit & discomfort immediately against the updated body!
        let _ = self.sync_apparel_discomfort(&cid, 0);

        // Only auto-resolve APPEARANCE_SYNC_DUE if no appearance/prose fields were left dirty
        if dirty_fields.is_empty() {
            for s in self.db.list_signals(Some("active")).unwrap_or_default() {
                if s.code == "APPEARANCE_SYNC_DUE" && s.entity_ids.contains(&cid) {
                    let _ = self.db.update_signal_status(&s.id, "resolved", &now_str);
                }
            }
        }

        let mut sig_summary = if changes.is_empty() {
            format!(
                "Applied stage rule for {} at {stage_label}.",
                proj.baseline.name
            )
        } else {
            format!("Auto-applied: {}.", changes.join(" | "))
        };
        if !dirty_fields.is_empty() {
            sig_summary.push_str(&format!(
                " Needs manual sync (dirty fields): {}.",
                dirty_fields.join(", ")
            ));
        }
        if !rule.narrative_directive.trim().is_empty() {
            sig_summary.push_str(&format!(" Directive: {}", rule.narrative_directive.trim()));
        }

        let emitted = self.emit_signal(crate::signals::EngineSignal {
            id: String::new(),
            dedup_key: format!(
                "stage_rule_applied:{cid}:{}:{}",
                slugify(track_name),
                slugify(stage_label)
            ),
            code: "STAGE_RULE_APPLIED".to_string(),
            severity: "critical".to_string(),
            category: "progression".to_string(),
            title: format!(
                "{} — {} Transition Applied ({stage_label})",
                proj.baseline.name, track_name
            ),
            summary: sig_summary.clone(),
            entity_ids: vec![cid.clone()],
            location_id: proj.current.current_location,
            suggested_actions,
            visibility: rule.signal_visibility.clone(),
            status: "active".to_string(),
            source_event_seq,
            created_at_world_time: now_str.clone(),
            updated_at_world_time: now_str,
        })?;

        Ok(serde_json::json!({
            "stage": stage_label,
            "changes": changes,
            "dirty_fields": dirty_fields,
            "narrative_directive": rule.narrative_directive,
            "signal_id": emitted.id
        }))
    }
}
