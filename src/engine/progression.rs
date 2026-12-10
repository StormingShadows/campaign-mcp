//! `engine::progression` — moved verbatim from the former `engine.rs` monolith.
use super::*;

impl CampaignEngine {
    pub fn define_progression_ladder(
        &self,
        mut ladder: ProgressionLadder,
    ) -> Result<(ProgressionLadder, WorldEvent)> {
        if ladder.name.trim().is_empty() {
            bail!("Progression ladder `name` cannot be empty");
        }
        if ladder.stages.is_empty() {
            bail!("Progression ladder must define at least one stage");
        }
        if ladder.id.trim().is_empty() {
            ladder.id = slugify(&ladder.name);
        } else {
            ladder.id = slugify(&ladder.id);
        }
        self.resolve_manual_link(
            &mut ladder.source_text_id,
            &mut ladder.source_item_id,
            &mut ladder.manual_title,
        );
        ladder.updated_at_world_time = self.db.get_campaign_meta()?.clock.format_short();
        self.db.upsert_progression_ladder(&ladder)?;
        let summary = format!(
            "Progression ladder '{}' [{}] defined ({} major stage(s))",
            ladder.name,
            ladder.kind,
            ladder.stages.len()
        );
        let mut involved = vec![ladder.id.clone()];
        if let Some(ref st) = ladder.source_text_id {
            involved.push(st.clone());
        }
        let ev = self.db.append_event(
            None,
            involved,
            summary,
            EventPayload::NarrativeEvent {
                title: format!("Progression Ladder Defined: {}", ladder.name),
                details: format!(
                    "Ladder '{}' ({}) with {} major stages.",
                    ladder.id,
                    ladder.kind,
                    ladder.stages.len()
                ),
                tags: vec!["progression".into(), "ladder".into()],
            },
        )?;
        self.maybe_compile()?;
        Ok((ladder, ev))
    }

    pub fn list_progression_ladders(&self) -> Result<Vec<ProgressionLadder>> {
        self.db.list_progression_ladders()
    }

    pub fn list_character_progressions(
        &self,
        character_id: &str,
    ) -> Result<Vec<CharacterProgressionTrack>> {
        let cid = resolve_character_id(&self.db, character_id)?;
        self.db.list_character_progressions(&cid)
    }

    pub fn enroll_progression_track(
        &self,
        mut track: CharacterProgressionTrack,
        reason: &str,
    ) -> Result<(CharacterProgressionTrack, WorldEvent)> {
        let cid = resolve_character_id(&self.db, &track.character_id)?;
        track.character_id = cid.clone();
        if track.track_id.trim().is_empty() {
            track.track_id = slugify(&track.name);
        } else {
            track.track_id = slugify(&track.track_id);
        }
        if track.name.trim().is_empty() {
            track.name = track.track_id.clone();
        }
        if track.status.trim().is_empty() {
            track.status = "active".to_string();
        }

        // Hydrate stage defaults from ladder if `ladder_id` is linked
        if let Some(ref lid) = track.ladder_id {
            let lid_slug = slugify(lid);
            if let Some(ladder) = self.db.get_progression_ladder(&lid_slug)? {
                track.ladder_id = Some(ladder.id.clone());
                let st_idx =
                    (track.major_stage_index as usize).min(ladder.stages.len().saturating_sub(1));
                if let Some(st) = ladder.stages.get(st_idx) {
                    if track.major_stage_name.trim().is_empty() {
                        track.major_stage_name = st.name.clone();
                    }
                    track.sub_stage_max = st.sub_stages.max(1);
                    track.sub_stage = track.sub_stage.clamp(1, track.sub_stage_max);
                    track.sub_stage_label = st.format_sub_stage(track.sub_stage);
                    if track.xp_to_next == 0 || track.xp_to_next == 100 {
                        track.xp_to_next = st.xp_for_sub_stage(track.sub_stage);
                    }
                    if track.check_modifier == 0 {
                        track.check_modifier = st.passive_modifier;
                    }
                    if track.active_properties.is_empty() {
                        track.active_properties = st.properties.clone();
                    }
                    if track.halt_conditions.is_empty() {
                        track.halt_conditions = st.halt_conditions.clone();
                    }
                    if track.check_tags.is_empty() {
                        track.check_tags = ladder.default_check_tags.clone();
                    }
                    if track.source_text_id.is_none() {
                        track.source_text_id = ladder.source_text_id.clone();
                    }
                    if track.source_item_id.is_none() {
                        track.source_item_id = ladder.source_item_id.clone();
                    }
                    if track.manual_title.trim().is_empty() && !ladder.manual_title.is_empty() {
                        track.manual_title = ladder.manual_title.clone();
                    }
                    if track.manual_notes.trim().is_empty() && !ladder.manual_notes.is_empty() {
                        track.manual_notes = ladder.manual_notes.clone();
                    }
                }
            }
        } else if track.sub_stage_label.is_empty() && track.sub_stage_max > 1 {
            track.sub_stage_label = format!("Layer {}/{}", track.sub_stage, track.sub_stage_max);
        }

        self.resolve_manual_link(
            &mut track.source_text_id,
            &mut track.source_item_id,
            &mut track.manual_title,
        );

        track.updated_at_world_time = self.db.get_campaign_meta()?.clock.format_short();
        self.db.upsert_character_progression(&track)?;
        let proj = load_character_projection(&self.db, &cid, None)?;
        let manual_tag = if !track.manual_title.is_empty() {
            format!(" (Manual: {})", track.manual_title)
        } else if let Some(ref st) = track.source_text_id {
            format!(" (Manual: {st})")
        } else {
            String::new()
        };
        let summary = format!(
            "{} enrolled progression track '{}' [{}] at {}{}{}",
            proj.baseline.name,
            track.name,
            track.track_kind,
            track.format_stage(),
            manual_tag,
            if reason.is_empty() {
                String::new()
            } else {
                format!(" — {reason}")
            }
        );
        let mut involved = vec![cid.clone(), track.track_id.clone()];
        if let Some(ref st) = track.source_text_id {
            involved.push(st.clone());
        }
        let ev = self.db.append_event_causal(
            proj.current.current_location.clone(),
            involved,
            summary,
            EventPayload::ProgressionResolved {
                actor_id: cid,
                progression_kind: format!("enroll:{}", track.track_id),
                outcome: track.format_stage(),
                notes: reason.to_string(),
            },
            EventCausalMeta {
                actor_id: Some(track.character_id.clone()),
                causal_event_ids: vec![],
                visibility: "public".to_string(),
            },
        )?;
        self.maybe_compile()?;
        Ok((track, ev))
    }

    pub fn advance_progression_xp(
        &self,
        character_id: &str,
        track_id: &str,
        xp_delta: u64,
        reason: &str,
    ) -> Result<(serde_json::Value, WorldEvent)> {
        self.advance_progression_xp_vis(character_id, track_id, xp_delta, reason, "public")
    }

    pub fn advance_progression_xp_vis(
        &self,
        character_id: &str,
        track_id: &str,
        xp_delta: u64,
        reason: &str,
        visibility: &str,
    ) -> Result<(serde_json::Value, WorldEvent)> {
        let cid = resolve_character_id(&self.db, character_id)?;
        let tid = slugify(track_id);
        let mut track = self
            .db
            .get_character_progression(&cid, &tid)?
            .ok_or_else(|| {
                anyhow!(
                    "Progression track '{tid}' not enrolled on character '{cid}'. Enroll it first via manage_progression(action: 'enroll_track')."
                )
            })?;
        if track.status.eq_ignore_ascii_case("halted")
            || track.status.eq_ignore_ascii_case("crippled")
        {
            bail!(
                "Progression track '{}' on '{}' is currently '{}' (halt conditions: {:?}). Clear the halt condition via update_track before advancing XP.",
                track.name,
                cid,
                track.status,
                track.halt_conditions
            );
        }

        let ladder = match track.ladder_id.as_deref() {
            Some(lid) => self.db.get_progression_ladder(lid)?,
            None => None,
        };
        let old_stage_str = track.format_stage();
        track.cumulative_xp = track.cumulative_xp.saturating_add(xp_delta);
        track.current_xp = track.current_xp.saturating_add(xp_delta);

        let mut stages_advanced: u32 = 0;
        let mut major_promoted = false;
        let mut hit_bottleneck_now = false;
        let mut entered_stages: Vec<(u32, u32, String)> = Vec::new();

        loop {
            let need = track.xp_to_next.max(1);
            if track.current_xp < need {
                break;
            }
            if track.sub_stage < track.sub_stage_max {
                track.current_xp -= need;
                track.sub_stage += 1;
                stages_advanced += 1;
                if let Some(ref lad) = ladder {
                    if let Some(st) = lad.stages.get(track.major_stage_index as usize) {
                        track.sub_stage_label = st.format_sub_stage(track.sub_stage);
                        track.xp_to_next = st.xp_for_sub_stage(track.sub_stage);
                    }
                } else if track.sub_stage_max > 1 {
                    track.sub_stage_label =
                        format!("Layer {}/{}", track.sub_stage, track.sub_stage_max);
                }
                entered_stages.push((
                    track.major_stage_index,
                    track.sub_stage,
                    track.format_stage(),
                ));
            } else {
                // Reached peak sub-stage of current major stage!
                let requires_bt = ladder
                    .as_ref()
                    .and_then(|l| l.stages.get(track.major_stage_index as usize))
                    .map(|s| s.breakthrough_required_at_peak)
                    .unwrap_or(true);
                let has_next_major = ladder
                    .as_ref()
                    .map(|l| ((track.major_stage_index + 1) as usize) < l.stages.len())
                    .unwrap_or(false);

                if requires_bt || !has_next_major {
                    if !track.at_bottleneck && has_next_major {
                        hit_bottleneck_now = true;
                    }
                    if has_next_major {
                        track.at_bottleneck = true;
                        let next_name = ladder
                            .as_ref()
                            .and_then(|l| l.stages.get((track.major_stage_index + 1) as usize))
                            .map(|s| s.name.clone())
                            .unwrap_or_else(|| "Next Major Realm".to_string());
                        if track.bottleneck_reason.is_empty() {
                            track.bottleneck_reason = format!(
                                "Peak reached — breakthrough check required to enter {next_name}"
                            );
                        }
                    } else {
                        track.status = "completed".to_string();
                    }
                    break;
                } else if let Some(ref lad) = ladder {
                    // Auto-promote across flat levels (e.g., D&D Level 1 -> Level 2 -> ...)
                    track.current_xp -= need;
                    track.major_stage_index += 1;
                    let next_st = &lad.stages[track.major_stage_index as usize];
                    track.major_stage_name = next_st.name.clone();
                    track.sub_stage_max = next_st.sub_stages.max(1);
                    track.sub_stage = 1;
                    track.sub_stage_label = next_st.format_sub_stage(1);
                    track.xp_to_next = next_st.xp_for_sub_stage(1);
                    track.check_modifier = next_st.passive_modifier;
                    for prop in &next_st.properties {
                        if !track.active_properties.contains(prop) {
                            track.active_properties.push(prop.clone());
                        }
                    }
                    stages_advanced += 1;
                    major_promoted = true;
                    entered_stages.push((
                        track.major_stage_index,
                        track.sub_stage,
                        track.format_stage(),
                    ));
                }
            }
        }

        self.with_deferred_compile(|_| {
            track.updated_at_world_time = self.db.get_campaign_meta()?.clock.format_short();
            self.db.upsert_character_progression(&track)?;
            let proj = load_character_projection(&self.db, &cid, None)?;
            let new_stage_str = track.format_stage();
            let summary = format!(
                "{} '{}' +{} XP (total {}): {} -> {}{}{}",
                proj.baseline.name,
                track.name,
                xp_delta,
                track.cumulative_xp,
                old_stage_str,
                new_stage_str,
                if track.at_bottleneck { " [AT BOTTLENECK]" } else { "" },
                if reason.is_empty() {
                    String::new()
                } else {
                    format!(" — {reason}")
                }
            );
            let ev = self.db.append_event_causal(
                proj.current.current_location.clone(),
                vec![cid.clone(), track.track_id.clone()],
                summary.clone(),
                EventPayload::ProgressionResolved {
                    actor_id: cid.clone(),
                    progression_kind: format!("xp:{}", track.track_id),
                    outcome: new_stage_str.clone(),
                    notes: summary.clone(),
                },
                EventCausalMeta {
                    actor_id: Some(cid.clone()),
                    causal_event_ids: vec![],
                    visibility: if visibility.trim().is_empty() {
                        "public".to_string()
                    } else {
                        visibility.trim().to_string()
                    },
                },
            )?;

            // Execute declarative StageTransitionRules for every newly entered stage/sub-stage!
            let mut applied_rules = Vec::new();
            for (m_idx, s_stg, stg_label) in &entered_stages {
                if let Some(rule) = Self::lookup_stage_rule(&track, ladder.as_ref(), *m_idx, *s_stg) {
                    if let Ok(rep) = self.apply_stage_transition_rule(&cid, &track.name, stg_label, &rule, Some(ev.seq)) {
                        applied_rules.push(rep);
                    }
                }
            }

            let sync_notice: Option<String> = if stages_advanced > 0 && applied_rules.is_empty() {
                self.db.get_character_profile(&cid).ok().flatten().and_then(|prof| {
                    let traj = prof.avatar.transformation_trajectory.trim();
                    let stg = prof.avatar.appearance_stage.trim();
                    if !traj.is_empty() {
                        let msg = format!(
                            "STAGE ADVANCED ({old_stage_str} -> {new_stage_str}) on a transforming character! Immediately update ALL axes in the same turn via manage_player_character(action='update_avatar'), modify_character_stat, and update_character_condition (or attach declarative `stage_rules` on the track). Active Trajectory: {traj}"
                        );
                        let _ = self.emit_signal(crate::signals::EngineSignal {
                            id: String::new(),
                            dedup_key: format!("appearance_sync_due:{cid}:{}:{}", track.track_id, new_stage_str),
                            code: "APPEARANCE_SYNC_DUE".to_string(),
                            severity: "critical".to_string(),
                            category: "appearance".to_string(),
                            title: format!("{} — Stage Transition Requires Appearance/Stat Sync ({new_stage_str})", proj.baseline.name),
                            summary: msg.clone(),
                            entity_ids: vec![cid.clone(), track.track_id.clone()],
                            location_id: proj.current.current_location.clone(),
                            suggested_actions: vec![format!("character(action='pc_sheet', sub_action='update_avatar', character_id='{cid}')")],
                            visibility: "gm_secret".to_string(),
                            status: "active".to_string(),
                            source_event_seq: Some(ev.seq),
                            created_at_world_time: String::new(),
                            updated_at_world_time: String::new(),
                        });
                        Some(msg)
                    } else if !stg.is_empty() {
                        Some(format!(
                            "STAGE ADVANCED ({old_stage_str} -> {new_stage_str}) on a character with appearance_stage '{stg}'. Check whether avatar measurements, qualitative traits, clothing fit, stats, and conditions need to advance now."
                        ))
                    } else {
                        None
                    }
                })
            } else {
                None
            };

            self.maybe_compile()?;
            let mut resp = serde_json::json!({
                "event_seq": ev.seq,
                "summary": summary,
                "xp_gained": xp_delta,
                "stages_advanced": stages_advanced,
                "major_promoted": major_promoted,
                "hit_bottleneck": hit_bottleneck_now,
                "at_bottleneck": track.at_bottleneck,
                "track": track
            });
            let mut dirty_fields: Vec<String> = Vec::new();
            for rep in &applied_rules {
                if let Some(arr) = rep.get("dirty_fields").and_then(|v| v.as_array()) {
                    for item in arr.iter().filter_map(|x| x.as_str()) {
                        if !dirty_fields.iter().any(|d| d == item) {
                            dirty_fields.push(item.to_string());
                        }
                    }
                }
            }
            if stages_advanced > 0 && applied_rules.is_empty() {
                let stg_lower = new_stage_str.to_ascii_lowercase();
                let sub_lower = track.sub_stage_label.to_ascii_lowercase();
                for tech in &proj.current.techniques {
                    if tech.progression_track_id.as_deref() == Some(track.track_id.as_str()) {
                        let combined = format!(
                            "{} {}",
                            tech.tier.to_ascii_lowercase(),
                            tech.mastery.to_ascii_lowercase()
                        );
                        if !((!stg_lower.is_empty() && combined.contains(&stg_lower))
                            || (!sub_lower.is_empty() && combined.contains(&sub_lower)))
                        {
                            dirty_fields.push(format!("technique:{}", tech.name));
                        }
                    }
                }
            }
            if !applied_rules.is_empty() {
                resp["stage_rules_applied"] = serde_json::json!(applied_rules);
            }
            if !dirty_fields.is_empty() {
                resp["dirty_fields"] = serde_json::json!(dirty_fields);
            }
            if let Some(notice) = sync_notice {
                resp["appearance_sync_required"] = serde_json::json!(true);
                resp["appearance_sync_notice"] = serde_json::json!(notice);
            }
            Ok((resp, ev))
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub fn attempt_progression_breakthrough(
        &self,
        character_id: &str,
        track_id: &str,
        profile_id: Option<&str>,
        stat: Option<String>,
        skill: Option<String>,
        explicit_dc: Option<i64>,
        dc_tier: Option<String>,
        dc_factors: Vec<crate::mechanics::DcFactorInput>,
        modifier: i64,
        advantage: String,
        stakes: String,
        seed: Option<u64>,
        next_stage_name_override: Option<String>,
    ) -> Result<(serde_json::Value, WorldEvent)> {
        let cid = resolve_character_id(&self.db, character_id)?;
        let tid = slugify(track_id);
        let mut track = self
            .db
            .get_character_progression(&cid, &tid)?
            .ok_or_else(|| anyhow!("Progression track '{tid}' not enrolled on '{cid}'"))?;
        if track.status.eq_ignore_ascii_case("halted")
            || track.status.eq_ignore_ascii_case("crippled")
        {
            bail!(
                "Cannot attempt breakthrough while track '{}' is '{}' (halt conditions: {:?}).",
                track.name,
                track.status,
                track.halt_conditions
            );
        }

        let ladder = match track.ladder_id.as_deref() {
            Some(lid) => self.db.get_progression_ladder(lid)?,
            None => None,
        };
        let cur_stage_def = ladder
            .as_ref()
            .and_then(|l| l.stages.get(track.major_stage_index as usize))
            .cloned();
        let next_stage_def = ladder
            .as_ref()
            .and_then(|l| l.stages.get((track.major_stage_index + 1) as usize))
            .cloned();

        let resolved_dc_opt =
            explicit_dc.or_else(|| cur_stage_def.as_ref().and_then(|s| s.breakthrough_dc));
        let resolved_tier = dc_tier.or_else(|| {
            if resolved_dc_opt.is_none() {
                cur_stage_def
                    .as_ref()
                    .and_then(|s| s.breakthrough_dc_tier.clone())
                    .or_else(|| Some("hard".to_string()))
            } else {
                None
            }
        });

        let target_label = next_stage_name_override
            .clone()
            .or_else(|| next_stage_def.as_ref().map(|s| s.name.clone()))
            .unwrap_or_else(|| format!("Next Stage ({})", track.major_stage_index + 2));

        let check = self.resolve_check(CheckRequest {
            actor_id: Some(cid.clone()),
            action: format!("Breakthrough '{}' -> {}", track.name, target_label),
            profile: profile_id.map(|s| s.to_string()),
            stat,
            skill,
            technique: None,
            progression_track: Some(track.track_id.clone()),
            equipment: vec![],
            difficulty: resolved_dc_opt.unwrap_or(0),
            dc_tier: resolved_tier,
            dc_factors,
            modifier,
            situational_modifiers: vec![],
            advantage,
            dice_override: None,
            auto_hydrate: Some(true),
            award_skill_xp: None,
            stakes: if stakes.is_empty() {
                format!("Advance into {target_label} vs stalled bottleneck / backlash")
            } else {
                stakes
            },
            seed,
            dry_run: false,
            strict_validation: false,
            log_to_ledger: true,
            causal_event_ids: vec![],
            visibility: "public".to_string(),
        })?;

        let old_stage = track.format_stage();
        let succeeded = matches!(check.outcome.as_str(), "success" | "critical_success");
        if succeeded {
            track.major_stage_index += 1;
            track.at_bottleneck = false;
            track.bottleneck_reason.clear();
            let carried_overflow = track.current_xp.saturating_sub(track.xp_to_next);
            track.current_xp = carried_overflow;
            if let Some(ns) = next_stage_def {
                track.major_stage_name = next_stage_name_override.unwrap_or(ns.name.clone());
                track.sub_stage_max = ns.sub_stages.max(1);
                track.sub_stage = 1;
                track.sub_stage_label = ns.format_sub_stage(1);
                track.xp_to_next = ns.xp_for_sub_stage(1);
                track.check_modifier = ns.passive_modifier;
                for prop in &ns.properties {
                    if !track.active_properties.contains(prop) {
                        track.active_properties.push(prop.clone());
                    }
                }
                track.halt_conditions = ns.halt_conditions;
            } else {
                track.major_stage_name = target_label.clone();
                track.sub_stage = 1;
                track.sub_stage_label = if track.sub_stage_max > 1 {
                    format!("Layer 1/{}", track.sub_stage_max)
                } else {
                    String::new()
                };
                track.check_modifier += 1;
            }
        } else {
            track.at_bottleneck = true;
            if track.bottleneck_reason.is_empty() {
                track.bottleneck_reason = format!(
                    "Breakthrough into {target_label} failed ({})",
                    check.outcome
                );
            }
        }

        track.updated_at_world_time = self.db.get_campaign_meta()?.clock.format_short();
        self.db.upsert_character_progression(&track)?;
        let summary = if succeeded {
            format!(
                "BREAKTHROUGH SUCCEEDED ({}) — '{}' advanced from {} to {}",
                check.outcome,
                track.name,
                old_stage,
                track.format_stage()
            )
        } else {
            format!(
                "Breakthrough failed ({}) — '{}' remains at {} (bottleneck active)",
                check.outcome,
                track.name,
                track.format_stage()
            )
        };
        let causal = check.event_id.into_iter().collect();
        let sync_notice: Option<String> = if succeeded {
            self.db.get_character_profile(&cid).ok().flatten().and_then(|prof| {
                let traj = prof.avatar.transformation_trajectory.trim();
                let stg = prof.avatar.appearance_stage.trim();
                if !traj.is_empty() {
                    Some(format!(
                        "BREAKTHROUGH SUCCEEDED ({old_stage} -> {}) on a transforming character! Immediately update ALL axes via manage_player_character(action='update_avatar'), modify_character_stat, and update_character_condition. Active Trajectory: {traj}",
                        track.format_stage()
                    ))
                } else if !stg.is_empty() {
                    Some(format!(
                        "BREAKTHROUGH SUCCEEDED ({old_stage} -> {}) on a character with appearance_stage '{stg}'. Check whether avatar measurements, qualitative traits, clothing fit, stats, and conditions need to advance now.",
                        track.format_stage()
                    ))
                } else {
                    None
                }
            })
        } else {
            None
        };
        let ev = self.db.append_event_causal(
            check.location_id.clone(),
            vec![cid.clone(), track.track_id.clone()],
            summary.clone(),
            EventPayload::ProgressionResolved {
                actor_id: cid.clone(),
                progression_kind: format!("breakthrough:{}", track.track_id),
                outcome: if succeeded {
                    "breakthrough_success"
                } else {
                    "breakthrough_failed"
                }
                .to_string(),
                notes: summary.clone(),
            },
            EventCausalMeta {
                actor_id: Some(cid.clone()),
                causal_event_ids: causal,
                visibility: "public".to_string(),
            },
        )?;
        let mut applied_rules = Vec::new();
        if succeeded {
            // Clear any stale bottleneck signal on this track
            let _ = self.update_signal(
                &format!("prog_bottleneck:{cid}:{}", track.track_id),
                "resolved",
            );
            // Breakthrough aura/attention hook: notify GM that nearby elders/rivals may notice the surge
            let _ = self.emit_signal(EngineSignal {
                id: format!("prog-aura-{cid}-{}-{}", track.track_id, ev.seq),
                dedup_key: format!("prog_aura:{cid}:{}:{}", track.track_id, ev.seq),
                category: "progression".to_string(),
                severity: if check.outcome == "critical_success" {
                    "warning".to_string()
                } else {
                    "info".to_string()
                },
                code: "BREAKTHROUGH_AURA".to_string(),
                title: format!(
                    "Breakthrough Aura: {} advanced '{}' -> {}",
                    cid,
                    track.name,
                    track.format_stage()
                ),
                summary: format!(
                    "{summary}. Consider whether nearby observers, elders, or rivals sense the spiritual/physique surge."
                ),
                entity_ids: vec![cid.clone(), track.track_id.clone()],
                location_id: check.location_id.clone(),
                source_event_seq: Some(ev.seq),
                created_at_world_time: track.updated_at_world_time.clone(),
                updated_at_world_time: track.updated_at_world_time.clone(),
                status: "active".to_string(),
                visibility: "gm_secret".to_string(),
                suggested_actions: vec![],
            });
            if let Some(rule) = Self::lookup_stage_rule(
                &track,
                ladder.as_ref(),
                track.major_stage_index,
                track.sub_stage,
            ) {
                if let Ok(rep) = self.apply_stage_transition_rule(
                    &cid,
                    &track.name,
                    &track.format_stage(),
                    &rule,
                    Some(ev.seq),
                ) {
                    applied_rules.push(rep);
                }
            }
        } else {
            let is_crit_fail = check.outcome == "critical_failure";
            let _ = self.emit_signal(EngineSignal {
                id: format!("prog-backlash-{cid}-{}-{}", track.track_id, ev.seq),
                dedup_key: format!("prog_backlash:{cid}:{}:{}", track.track_id, ev.seq),
                category: "progression".to_string(),
                severity: if is_crit_fail {
                    "critical".to_string()
                } else {
                    "warning".to_string()
                },
                code: "BREAKTHROUGH_BACKLASH".to_string(),
                title: format!(
                    "Breakthrough {}: {} on '{}'",
                    if is_crit_fail { "Backlash (Critical)" } else { "Stalled" },
                    cid,
                    track.name
                ),
                summary: format!(
                    "{summary}. {}",
                    if is_crit_fail {
                        "Critical failure: consider meridian strain, Qi deviation condition, or lasting injury."
                    } else {
                        "Bottleneck remains active; consider temporary fatigue or required insight/resources."
                    }
                ),
                entity_ids: vec![cid.clone(), track.track_id.clone()],
                location_id: check.location_id.clone(),
                source_event_seq: Some(ev.seq),
                created_at_world_time: track.updated_at_world_time.clone(),
                updated_at_world_time: track.updated_at_world_time.clone(),
                status: "active".to_string(),
                visibility: "gm_secret".to_string(),
                suggested_actions: vec![],
            });
        }
        self.maybe_compile()?;
        let mut resp = serde_json::json!({
            "event_seq": ev.seq,
            "succeeded": succeeded,
            "summary": summary,
            "check": check,
            "track": track
        });
        let mut dirty_fields: Vec<String> = Vec::new();
        for rep in &applied_rules {
            if let Some(arr) = rep.get("dirty_fields").and_then(|v| v.as_array()) {
                for item in arr.iter().filter_map(|x| x.as_str()) {
                    if !dirty_fields.iter().any(|d| d == item) {
                        dirty_fields.push(item.to_string());
                    }
                }
            }
        }
        if succeeded && applied_rules.is_empty() {
            if let Ok(proj) = load_character_projection(&self.db, &cid, None) {
                let stg_lower = track.format_stage().to_ascii_lowercase();
                for tech in &proj.current.techniques {
                    if tech.progression_track_id.as_deref() == Some(track.track_id.as_str()) {
                        let combined = format!(
                            "{} {}",
                            tech.tier.to_ascii_lowercase(),
                            tech.mastery.to_ascii_lowercase()
                        );
                        if !stg_lower.is_empty() && !combined.contains(&stg_lower) {
                            dirty_fields.push(format!("technique:{}", tech.name));
                        }
                    }
                }
            }
            if let Ok(Some(prof)) = self.db.get_character_profile(&cid) {
                if !prof.body_constitution.trim().is_empty() {
                    dirty_fields.push("profile.body_constitution".to_string());
                }
            }
        }
        if !applied_rules.is_empty() {
            resp["stage_rules_applied"] = serde_json::json!(applied_rules);
        } else if let Some(notice) = sync_notice {
            resp["appearance_sync_required"] = serde_json::json!(true);
            resp["appearance_sync_notice"] = serde_json::json!(notice);
        }
        if !dirty_fields.is_empty() {
            resp["dirty_fields"] = serde_json::json!(dirty_fields);
        }
        Ok((resp, ev))
    }

    pub fn update_progression_track(
        &self,
        character_id: &str,
        track_id: &str,
        patch: &serde_json::Value,
        reason: &str,
    ) -> Result<(CharacterProgressionTrack, WorldEvent)> {
        let cid = resolve_character_id(&self.db, character_id)?;
        let tid = slugify(track_id);
        let mut track = self
            .db
            .get_character_progression(&cid, &tid)?
            .ok_or_else(|| anyhow!("Progression track '{tid}' not enrolled on '{cid}'"))?;

        if let Some(s) = patch.get("status").and_then(|v| v.as_str()) {
            track.status = s.to_string();
        }
        if let Some(b) = patch.get("at_bottleneck").and_then(|v| v.as_bool()) {
            track.at_bottleneck = b;
        }
        if let Some(s) = patch.get("bottleneck_reason").and_then(|v| v.as_str()) {
            track.bottleneck_reason = s.to_string();
        }
        if let Some(m) = patch.get("check_modifier").and_then(|v| v.as_i64()) {
            track.check_modifier = m;
        }
        if let Some(s) = patch.get("notes").and_then(|v| v.as_str()) {
            track.notes = s.to_string();
        }
        if let Some(s) = patch.get("gm_notes").and_then(|v| v.as_str()) {
            track.gm_notes = s.to_string();
        }
        if let Some(s) = patch.get("manual_notes").and_then(|v| v.as_str()) {
            track.manual_notes = s.to_string();
        }
        if let Some(s) = patch.get("manual_title").and_then(|v| v.as_str()) {
            track.manual_title = s.to_string();
        }
        let mut manual_link_changed = false;
        if let Some(v) = patch.get("source_text_id") {
            manual_link_changed = true;
            if v.is_null() {
                track.source_text_id = None;
                if patch.get("manual_title").is_none() {
                    track.manual_title.clear();
                }
            } else if let Some(s) = v.as_str() {
                if s.trim().is_empty() {
                    track.source_text_id = None;
                    if patch.get("manual_title").is_none() {
                        track.manual_title.clear();
                    }
                } else {
                    track.source_text_id = Some(s.to_string());
                    if patch.get("manual_title").is_none() {
                        track.manual_title.clear();
                    }
                }
            }
        }
        if let Some(v) = patch.get("source_item_id") {
            manual_link_changed = true;
            if v.is_null() {
                track.source_item_id = None;
            } else if let Some(s) = v.as_str() {
                track.source_item_id = if s.trim().is_empty() {
                    None
                } else {
                    Some(s.to_string())
                };
            }
        }
        if manual_link_changed {
            self.resolve_manual_link(
                &mut track.source_text_id,
                &mut track.source_item_id,
                &mut track.manual_title,
            );
        }
        if let Some(arr) = patch.get("active_properties").and_then(|v| v.as_array()) {
            track.active_properties = arr
                .iter()
                .filter_map(|v| v.as_str().map(|s| s.to_string()))
                .collect();
        }
        if let Some(arr) = patch.get("add_properties").and_then(|v| v.as_array()) {
            for p in arr.iter().filter_map(|v| v.as_str()) {
                if !track.active_properties.iter().any(|x| x == p) {
                    track.active_properties.push(p.to_string());
                }
            }
        }
        if let Some(arr) = patch.get("halt_conditions").and_then(|v| v.as_array()) {
            track.halt_conditions = arr
                .iter()
                .filter_map(|v| v.as_str().map(|s| s.to_string()))
                .collect();
        }
        if let Some(sr) = patch.get("stage_rules") {
            if let Ok(parsed) = serde_json::from_value::<
                std::collections::BTreeMap<String, crate::routines::StageTransitionRule>,
            >(sr.clone())
            {
                if patch
                    .get("replace_stage_rules")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false)
                {
                    track.stage_rules = parsed;
                } else {
                    for (k, v) in parsed {
                        track.stage_rules.insert(k, v);
                    }
                }
            }
        }
        if let Some(arr) = patch.get("check_tags").and_then(|v| v.as_array()) {
            track.check_tags = arr
                .iter()
                .filter_map(|v| v.as_str().map(|s| s.to_string()))
                .collect();
        }
        let mut stage_changed = false;
        if let Some(idx) = patch.get("major_stage_index").and_then(|v| v.as_u64()) {
            track.major_stage_index = idx as u32;
            stage_changed = true;
        }
        if let Some(sub) = patch.get("sub_stage").and_then(|v| v.as_u64()) {
            track.sub_stage = (sub as u32).max(1);
            stage_changed = true;
        }
        if stage_changed {
            if let Some(ref lid) = track.ladder_id {
                if let Some(ladder) = self.db.get_progression_ladder(lid)? {
                    if let Some(st) = ladder.stages.get(track.major_stage_index as usize) {
                        track.major_stage_name = st.name.clone();
                        track.sub_stage_max = st.sub_stages.max(1);
                        track.sub_stage = track.sub_stage.clamp(1, track.sub_stage_max);
                        track.sub_stage_label = st.format_sub_stage(track.sub_stage);
                        track.xp_to_next = st.xp_for_sub_stage(track.sub_stage);
                        if patch.get("check_modifier").is_none() {
                            track.check_modifier = st.passive_modifier;
                        }
                        if patch.get("halt_conditions").is_none() {
                            track.halt_conditions = st.halt_conditions.clone();
                        }
                    }
                }
            } else {
                track.sub_stage = track.sub_stage.clamp(1, track.sub_stage_max.max(1));
                track.sub_stage_label = if track.sub_stage_max > 1 {
                    format!("Layer {}/{}", track.sub_stage, track.sub_stage_max)
                } else {
                    String::new()
                };
            }
        }
        if let Some(s) = patch.get("major_stage_name").and_then(|v| v.as_str()) {
            track.major_stage_name = s.to_string();
        }
        if let Some(m) = patch.get("sub_stage_max").and_then(|v| v.as_u64()) {
            track.sub_stage_max = (m as u32).max(1);
            track.sub_stage = track.sub_stage.clamp(1, track.sub_stage_max);
        }
        if let Some(s) = patch.get("sub_stage_label").and_then(|v| v.as_str()) {
            track.sub_stage_label = s.to_string();
        }
        if let Some(v) = patch.get("current_xp").and_then(|v| v.as_u64()) {
            track.current_xp = v;
            if patch.get("at_bottleneck").is_none() && track.current_xp < track.xp_to_next {
                track.at_bottleneck = false;
                track.bottleneck_reason.clear();
            }
        }
        if let Some(v) = patch.get("cumulative_xp").and_then(|v| v.as_u64()) {
            track.cumulative_xp = v;
        }
        if let Some(v) = patch.get("xp_to_next").and_then(|v| v.as_u64()) {
            track.xp_to_next = v.max(1);
        }

        track.updated_at_world_time = self.db.get_campaign_meta()?.clock.format_short();
        self.db.upsert_character_progression(&track)?;
        let summary = format!(
            "Updated progression track '{}' on '{}' [status={}, stage={}]{}",
            track.name,
            cid,
            track.status,
            track.format_stage(),
            if reason.is_empty() {
                String::new()
            } else {
                format!(" — {reason}")
            }
        );
        let ev = self.db.append_event_causal(
            None,
            vec![cid.clone(), track.track_id.clone()],
            summary.clone(),
            EventPayload::ProgressionResolved {
                actor_id: cid.clone(),
                progression_kind: format!("update:{}", track.track_id),
                outcome: track.status.clone(),
                notes: summary,
            },
            EventCausalMeta {
                actor_id: Some(cid),
                causal_event_ids: vec![],
                visibility: if patch.get("gm_notes").is_some() {
                    "gm_secret".to_string()
                } else {
                    "public".to_string()
                },
            },
        )?;
        self.maybe_compile()?;
        Ok((track, ev))
    }

    /// Correct, revert (negative delta with optional automatic stage demotion), set, or reset XP
    /// on a CharacterProgressionTrack, logging an audited event to the hash-chained ledger.
    #[allow(clippy::too_many_arguments)]
    pub fn adjust_progression_xp(
        &self,
        character_id: &str,
        track_id: &str,
        delta_xp: Option<i64>,
        set_current_xp: Option<u64>,
        set_cumulative_xp: Option<u64>,
        reset_stage_xp: bool,
        reset_track: bool,
        allow_demote: bool,
        reason: &str,
    ) -> Result<(serde_json::Value, WorldEvent)> {
        if let Some(d) = delta_xp {
            if d > 0
                && set_current_xp.is_none()
                && set_cumulative_xp.is_none()
                && !reset_stage_xp
                && !reset_track
            {
                return self.advance_progression_xp(character_id, track_id, d as u64, reason);
            }
        }

        let cid = resolve_character_id(&self.db, character_id)?;
        let tid = slugify(track_id);
        let mut track = self
            .db
            .get_character_progression(&cid, &tid)?
            .ok_or_else(|| anyhow!("Progression track '{tid}' not enrolled on '{cid}'"))?;

        let ladder = match track.ladder_id.as_deref() {
            Some(lid) => self.db.get_progression_ladder(lid)?,
            None => None,
        };

        let old_stage_str = track.format_stage();
        let old_current_xp = track.current_xp;
        let old_cumulative_xp = track.cumulative_xp;
        let mut stages_demoted: u32 = 0;
        let mut major_demoted = false;
        let action_label: &str;

        if reset_track {
            action_label = "reset_track";
            track.major_stage_index = 0;
            track.sub_stage = 1;
            track.current_xp = 0;
            track.cumulative_xp = 0;
            track.at_bottleneck = false;
            track.bottleneck_reason.clear();
            track.status = "active".to_string();
            if let Some(ref lad) = ladder {
                if let Some(st0) = lad.stages.first() {
                    track.major_stage_name = st0.name.clone();
                    track.sub_stage_max = st0.sub_stages.max(1);
                    track.sub_stage_label = st0.format_sub_stage(1);
                    track.xp_to_next = st0.xp_for_sub_stage(1);
                    track.check_modifier = st0.passive_modifier;
                    track.active_properties = st0.properties.clone();
                    track.halt_conditions = st0.halt_conditions.clone();
                }
            } else {
                track.sub_stage_label = if track.sub_stage_max > 1 {
                    format!("Layer 1/{}", track.sub_stage_max)
                } else {
                    String::new()
                };
            }
        } else if reset_stage_xp {
            action_label = "reset_stage_xp";
            track.cumulative_xp = track.cumulative_xp.saturating_sub(track.current_xp);
            track.current_xp = 0;
            track.at_bottleneck = false;
            track.bottleneck_reason.clear();
            if track.status == "completed" {
                track.status = "active".to_string();
            }
        } else {
            action_label = "adjust_xp";
            if let Some(d) = delta_xp {
                if d < 0 {
                    let mut rem = d.unsigned_abs();
                    track.cumulative_xp = track.cumulative_xp.saturating_sub(rem);
                    if rem <= track.current_xp {
                        track.current_xp -= rem;
                        rem = 0;
                    } else if !allow_demote {
                        track.current_xp = 0;
                        rem = 0;
                    } else {
                        rem -= track.current_xp;
                        track.current_xp = 0;
                        while rem > 0 {
                            if track.sub_stage > 1 {
                                track.sub_stage -= 1;
                                let prev_need = ladder
                                    .as_ref()
                                    .and_then(|l| l.stages.get(track.major_stage_index as usize))
                                    .map(|s| {
                                        track.sub_stage_label = s.format_sub_stage(track.sub_stage);
                                        s.xp_for_sub_stage(track.sub_stage)
                                    })
                                    .unwrap_or_else(|| {
                                        track.sub_stage_label = if track.sub_stage_max > 1 {
                                            format!(
                                                "Layer {}/{}",
                                                track.sub_stage, track.sub_stage_max
                                            )
                                        } else {
                                            String::new()
                                        };
                                        track.xp_to_next.max(1)
                                    });
                                track.xp_to_next = prev_need;
                                stages_demoted += 1;
                                if rem < prev_need {
                                    track.current_xp = prev_need - rem;
                                    rem = 0;
                                } else {
                                    rem -= prev_need;
                                }
                            } else if track.major_stage_index > 0 {
                                track.major_stage_index -= 1;
                                major_demoted = true;
                                stages_demoted += 1;
                                if let Some(ref lad) = ladder {
                                    if let Some(prev_st) =
                                        lad.stages.get(track.major_stage_index as usize)
                                    {
                                        track.major_stage_name = prev_st.name.clone();
                                        track.sub_stage_max = prev_st.sub_stages.max(1);
                                        track.sub_stage = track.sub_stage_max;
                                        track.sub_stage_label =
                                            prev_st.format_sub_stage(track.sub_stage);
                                        track.xp_to_next =
                                            prev_st.xp_for_sub_stage(track.sub_stage);
                                        track.check_modifier = prev_st.passive_modifier;
                                        track.halt_conditions = prev_st.halt_conditions.clone();
                                        // Recompute cumulative properties up to this major stage
                                        let mut props = Vec::new();
                                        for st_i in
                                            &lad.stages[..=(track.major_stage_index as usize)]
                                        {
                                            for p in &st_i.properties {
                                                if !props.contains(p) {
                                                    props.push(p.clone());
                                                }
                                            }
                                        }
                                        track.active_properties = props;
                                    }
                                } else {
                                    track.sub_stage = track.sub_stage_max.max(1);
                                }
                                let prev_need = track.xp_to_next.max(1);
                                if rem < prev_need {
                                    track.current_xp = prev_need - rem;
                                    rem = 0;
                                } else {
                                    rem -= prev_need;
                                }
                            } else {
                                track.current_xp = 0;
                                rem = 0;
                            }
                        }
                    }
                    let _ = rem;
                }
            }
            if let Some(v) = set_current_xp {
                track.current_xp = v;
            }
            if let Some(v) = set_cumulative_xp {
                track.cumulative_xp = v;
            }
            if track.current_xp < track.xp_to_next {
                track.at_bottleneck = false;
                track.bottleneck_reason.clear();
                if track.status == "completed" {
                    track.status = "active".to_string();
                }
            }
        }

        track.updated_at_world_time = self.db.get_campaign_meta()?.clock.format_short();
        self.db.upsert_character_progression(&track)?;
        let proj = load_character_projection(&self.db, &cid, None)?;
        let new_stage_str = track.format_stage();
        let summary = format!(
            "{} '{}' [{}] {} ({} XP, total {}) -> {} ({} XP, total {}){}",
            proj.baseline.name,
            track.name,
            action_label,
            old_stage_str,
            old_current_xp,
            old_cumulative_xp,
            new_stage_str,
            track.current_xp,
            track.cumulative_xp,
            if reason.is_empty() {
                String::new()
            } else {
                format!(" — {reason}")
            }
        );
        let ev = self.db.append_event_causal(
            proj.current.current_location.clone(),
            vec![cid.clone(), track.track_id.clone()],
            summary.clone(),
            EventPayload::ProgressionResolved {
                actor_id: cid.clone(),
                progression_kind: format!("{action_label}:{}", track.track_id),
                outcome: new_stage_str.clone(),
                notes: summary.clone(),
            },
            EventCausalMeta {
                actor_id: Some(cid),
                causal_event_ids: vec![],
                visibility: "public".to_string(),
            },
        )?;
        self.maybe_compile()?;
        Ok((
            serde_json::json!({
                "event_seq": ev.seq,
                "action": action_label,
                "summary": summary,
                "old_current_xp": old_current_xp,
                "old_cumulative_xp": old_cumulative_xp,
                "stages_demoted": stages_demoted,
                "major_demoted": major_demoted,
                "track": track
            }),
            ev,
        ))
    }

    /// Removes a progression track from a character (e.g., mistakenly enrolled track) with full audit logging.
    pub fn remove_progression_track(
        &self,
        character_id: &str,
        track_id: &str,
        reason: &str,
    ) -> Result<WorldEvent> {
        let cid = resolve_character_id(&self.db, character_id)?;
        let tid = slugify(track_id);
        let existing = self
            .db
            .get_character_progression(&cid, &tid)?
            .ok_or_else(|| anyhow!("Progression track '{tid}' not enrolled on '{cid}'"))?;
        self.db.delete_character_progression(&cid, &tid)?;
        let summary = format!(
            "Removed progression track '{}' ({}) from '{}'{}",
            existing.name,
            existing.format_stage(),
            cid,
            if reason.is_empty() {
                String::new()
            } else {
                format!(" — {reason}")
            }
        );
        let ev = self.db.append_event_causal(
            None,
            vec![cid.clone(), tid.clone()],
            summary.clone(),
            EventPayload::ProgressionResolved {
                actor_id: cid.clone(),
                progression_kind: format!("remove:{tid}"),
                outcome: "removed".to_string(),
                notes: summary,
            },
            EventCausalMeta {
                actor_id: Some(cid),
                causal_event_ids: vec![],
                visibility: "public".to_string(),
            },
        )?;
        self.maybe_compile()?;
        Ok(ev)
    }
}
