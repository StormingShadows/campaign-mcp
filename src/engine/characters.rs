//! `engine::characters` — moved verbatim from the former `engine.rs` monolith.
use super::*;

impl CampaignEngine {
    pub fn create_character(&self, mut baseline: CharacterBaseline) -> Result<CharacterProjection> {
        if baseline.id.trim().is_empty() {
            baseline.id = slugify(&baseline.name);
        } else {
            baseline.id = slugify(&baseline.id);
        }
        if self.db.get_character_baseline(&baseline.id)?.is_some() {
            bail!("Character '{}' already exists.", baseline.id);
        }
        let meta = self.db.get_campaign_meta()?;
        if baseline.created_at_world_time.is_empty() {
            baseline.created_at_world_time = meta.clock.format_short();
        }
        if let Some(ref loc) = baseline.initial_location {
            baseline.initial_location = Some(slugify(loc));
        }

        let mut affected = vec![baseline.id.clone()];
        if let Some(ref loc) = baseline.initial_location {
            affected.push(loc.clone());
        }

        let ev = self.db.append_event(
            baseline.initial_location.clone(),
            affected,
            format!(
                "Character created: {} ({}, {})",
                baseline.name,
                baseline.kind,
                if baseline.archetype.is_empty() {
                    "unclassified"
                } else {
                    &baseline.archetype
                }
            ),
            EventPayload::CharacterCreated {
                character_id: baseline.id.clone(),
            },
        )?;
        self.db.insert_character_baseline(&baseline, ev.seq)?;
        self.maybe_compile()?;
        load_character_projection(&self.db, &baseline.id, None)
    }

    pub fn get_character(&self, id: &str, as_of_seq: Option<i64>) -> Result<CharacterProjection> {
        let cid = resolve_character_id(&self.db, id)?;
        load_character_projection(&self.db, &cid, as_of_seq)
    }

    pub fn move_character(
        &self,
        character_id: &str,
        to_place_id: &str,
        travel_notes: &str,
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

        let ev = self.db.append_event(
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

    /// Awards Skill XP to a character's skill (initializing it from the ruleset's skill_table if new),
    /// automatically promotes rank/proficiency when XP crosses a threshold in `profile.xp_curve`,
    /// and logs the update to the event ledger.
    pub fn grant_skill_xp(
        &self,
        character_id: &str,
        skill_name: &str,
        xp_delta: u64,
        profile_id: Option<&str>,
        reason: &str,
    ) -> Result<(SkillProgressionOutcome, WorldEvent)> {
        let cid = resolve_character_id(&self.db, character_id)?;
        let proj = load_character_projection(&self.db, &cid, None)?;
        let profile = self.get_ruleset_profile_or_default(profile_id)?;
        let target_l = skill_name.trim().to_lowercase();
        let table_def = lookup_skill_definition(&profile, skill_name);

        let existing = proj
            .current
            .skills
            .iter()
            .find(|s| s.name.to_lowercase() == target_l)
            .or_else(|| {
                proj.current.skills.iter().find(|s| {
                    let sn = s.name.to_lowercase();
                    sn.contains(&target_l) || target_l.contains(&sn)
                })
            })
            .cloned();

        let mut skill = if let Some(sk) = existing {
            sk
        } else if let Some(def) = table_def {
            Skill {
                name: def.name.clone(),
                rank: "Untrained".to_string(),
                category: def.category.clone(),
                modifier: Some("+0".to_string()),
                description: def.description.clone(),
                governing_stat: Some(def.governing_stat.clone()),
                xp: 0,
                proficiency_tier: Some("untrained".to_string()),
            }
        } else {
            Skill {
                name: skill_name.trim().to_string(),
                rank: "Untrained".to_string(),
                category: String::new(),
                modifier: Some("+0".to_string()),
                description: String::new(),
                governing_stat: None,
                xp: 0,
                proficiency_tier: Some("untrained".to_string()),
            }
        };

        if skill.governing_stat.is_none() {
            if let Some(def) = table_def {
                skill.governing_stat = Some(def.governing_stat.clone());
            }
        }

        let old_rank = skill.rank.clone();
        let old_bonus = skill
            .modifier
            .as_deref()
            .and_then(crate::mechanics::extract_signed_modifier)
            .or_else(|| {
                profile
                    .rank_bonuses
                    .get(&skill.rank.trim().to_lowercase())
                    .copied()
            })
            .unwrap_or(0);

        skill.xp = skill.xp.saturating_add(xp_delta);
        let (xp_tier, next_info) = evaluate_xp_rank(&profile.xp_curve, skill.xp);

        let mut leveled_up = false;
        let mut new_bonus = old_bonus;
        if xp_tier.bonus > old_bonus
            || (old_rank.eq_ignore_ascii_case("untrained")
                && !xp_tier.rank.eq_ignore_ascii_case("untrained"))
        {
            skill.rank = xp_tier.rank.clone();
            skill.modifier = Some(format!("{:+}", xp_tier.bonus));
            skill.proficiency_tier = Some(xp_tier.rank.to_lowercase());
            new_bonus = xp_tier.bonus;
            leveled_up = true;
        }

        let full_reason = if leveled_up {
            format!(
                "+{} XP ({} -> {}, {:+}){}",
                xp_delta,
                old_rank,
                skill.rank,
                new_bonus,
                if reason.is_empty() {
                    String::new()
                } else {
                    format!(" — {reason}")
                }
            )
        } else {
            format!(
                "+{} XP (total {} XP){}",
                xp_delta,
                skill.xp,
                if reason.is_empty() {
                    String::new()
                } else {
                    format!(" — {reason}")
                }
            )
        };

        let skill_name_final = skill.name.clone();
        let total_xp = skill.xp;
        let new_rank = skill.rank.clone();
        let (_, ev) = self.upsert_skill(&cid, skill, &full_reason)?;
        let (next_rank, xp_to_next_rank) = match next_info {
            Some((nr, rem)) => (Some(nr), Some(rem)),
            None => (None, None),
        };
        Ok((
            SkillProgressionOutcome {
                character_id: cid,
                skill_name: skill_name_final,
                xp_gained: xp_delta,
                total_xp,
                xp_to_next_rank,
                next_rank,
                old_rank,
                new_rank,
                new_bonus,
                leveled_up,
            },
            ev,
        ))
    }

    /// Correct, revert (negative delta), set, or reset a character's skill XP.
    /// When `recalc_rank` is true, recalculates rank/modifier/proficiency_tier BOTH upwards and downwards
    /// along the active RulesetProfile's XP curve (so reverting or resetting XP cleanly undoes mistaken promotions).
    #[allow(clippy::too_many_arguments)]
    pub fn adjust_skill_xp(
        &self,
        character_id: &str,
        skill_name: &str,
        delta_xp: Option<i64>,
        set_xp: Option<u64>,
        recalc_rank: bool,
        profile_id: Option<&str>,
        reason: &str,
    ) -> Result<(serde_json::Value, WorldEvent)> {
        let cid = resolve_character_id(&self.db, character_id)?;
        let proj = load_character_projection(&self.db, &cid, None)?;
        let profile = self.get_ruleset_profile_or_default(profile_id)?;
        let table_def = lookup_skill_definition(&profile, skill_name);

        let mut skill = if let Some(existing) = proj
            .current
            .skills
            .iter()
            .find(|s| s.name.eq_ignore_ascii_case(skill_name))
        {
            existing.clone()
        } else {
            Skill {
                name: table_def
                    .map(|d| d.name.clone())
                    .unwrap_or_else(|| skill_name.to_string()),
                rank: "Untrained".to_string(),
                category: String::new(),
                modifier: Some("+0".to_string()),
                description: String::new(),
                governing_stat: table_def.map(|d| d.governing_stat.clone()),
                xp: 0,
                proficiency_tier: Some("untrained".to_string()),
            }
        };

        let old_xp = skill.xp;
        let old_rank = skill.rank.clone();
        let old_mod = skill.modifier.clone().unwrap_or_else(|| "+0".to_string());

        let new_xp = if let Some(v) = set_xp {
            v
        } else if let Some(d) = delta_xp {
            if d >= 0 {
                old_xp.saturating_add(d as u64)
            } else {
                old_xp.saturating_sub(d.unsigned_abs())
            }
        } else {
            old_xp
        };

        skill.xp = new_xp;
        let (xp_tier, next_info) = evaluate_xp_rank(&profile.xp_curve, skill.xp);
        let mut rank_changed = false;
        if recalc_rank {
            let target_mod = format!("{:+}", xp_tier.bonus);
            if !skill.rank.eq_ignore_ascii_case(&xp_tier.rank)
                || skill.modifier.as_deref() != Some(target_mod.as_str())
            {
                rank_changed = true;
            }
            skill.rank = xp_tier.rank.clone();
            skill.modifier = Some(target_mod);
            skill.proficiency_tier = Some(xp_tier.rank.to_lowercase());
        }

        let effective_delta = new_xp as i64 - old_xp as i64;
        let full_reason = format!(
            "XP adjusted {} -> {} ({:+}){}{}",
            old_xp,
            new_xp,
            effective_delta,
            if rank_changed {
                format!(
                    ", rank {} ({}) -> {} ({})",
                    old_rank,
                    old_mod,
                    skill.rank,
                    skill.modifier.as_deref().unwrap_or("+0")
                )
            } else {
                String::new()
            },
            if reason.is_empty() {
                String::new()
            } else {
                format!(" — {reason}")
            }
        );

        let skill_name_final = skill.name.clone();
        let new_rank = skill.rank.clone();
        let new_mod = skill.modifier.clone();
        let (updated_proj, ev) = self.upsert_skill(&cid, skill, &full_reason)?;
        let (next_rank, xp_to_next_rank) = match next_info {
            Some((nr, rem)) => (Some(nr), Some(rem)),
            None => (None, None),
        };
        Ok((
            serde_json::json!({
                "event_seq": ev.seq,
                "summary": ev.summary,
                "character_id": cid,
                "skill_name": skill_name_final,
                "old_xp": old_xp,
                "new_xp": new_xp,
                "delta_xp": effective_delta,
                "old_rank": old_rank,
                "new_rank": new_rank,
                "new_modifier": new_mod,
                "rank_changed": rank_changed,
                "next_rank": next_rank,
                "xp_to_next_rank": xp_to_next_rank,
                "skills": updated_proj.current.skills
            }),
            ev,
        ))
    }

    #[allow(clippy::too_many_arguments)]
    #[allow(clippy::too_many_arguments)]
    pub fn modify_resource(
        &self,
        character_id: &str,
        resource: &str,
        delta: Option<i64>,
        set_current: Option<i64>,
        set_max: Option<i64>,
        unit: Option<String>,
        reason: &str,
    ) -> Result<(CharacterProjection, WorldEvent)> {
        self.modify_resource_with_recharge(
            character_id,
            resource,
            delta,
            set_current,
            set_max,
            unit,
            None,
            reason,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn modify_resource_with_recharge(
        &self,
        character_id: &str,
        resource: &str,
        delta: Option<i64>,
        set_current: Option<i64>,
        set_max: Option<i64>,
        unit: Option<String>,
        recharge: Option<String>,
        reason: &str,
    ) -> Result<(CharacterProjection, WorldEvent)> {
        let cid = resolve_character_id(&self.db, character_id)?;
        let proj = load_character_projection(&self.db, &cid, None)?;
        let old = proj.current.resources.get(resource).cloned();
        let change_desc = if let Some(v) = set_current {
            format!("set to {v}")
        } else if let Some(d) = delta {
            format!("{d:+}")
        } else if let Some(m) = set_max {
            format!("max set to {m}")
        } else if let Some(ref rc) = recharge {
            format!("recharge={rc}")
        } else {
            "updated".to_string()
        };
        let old_str = old
            .map(|r| format!(" (was {}/{})", r.current, r.max))
            .unwrap_or_default();
        let summary = format!(
            "{}: {} {}{}{}",
            proj.baseline.name,
            resource,
            change_desc,
            old_str,
            if reason.is_empty() {
                String::new()
            } else {
                format!(" — {reason}")
            }
        );

        let ev = self.db.append_event(
            proj.current.current_location.clone(),
            vec![cid.clone()],
            summary,
            EventPayload::ResourceChanged {
                character_id: cid.clone(),
                resource: resource.to_string(),
                delta,
                set_current,
                set_max,
                unit,
                recharge,
                remove: false,
                reason: reason.to_string(),
            },
        )?;
        self.maybe_compile()?;
        Ok((load_character_projection(&self.db, &cid, None)?, ev))
    }

    pub fn remove_resource(
        &self,
        character_id: &str,
        resource: &str,
        reason: &str,
    ) -> Result<(CharacterProjection, WorldEvent)> {
        let cid = resolve_character_id(&self.db, character_id)?;
        let proj = load_character_projection(&self.db, &cid, None)?;
        let summary = format!(
            "{}: removed resource '{}'{}",
            proj.baseline.name,
            resource,
            if reason.is_empty() {
                String::new()
            } else {
                format!(" — {reason}")
            }
        );
        let ev = self.db.append_event(
            proj.current.current_location.clone(),
            vec![cid.clone()],
            summary,
            EventPayload::ResourceChanged {
                character_id: cid.clone(),
                resource: resource.to_string(),
                delta: None,
                set_current: None,
                set_max: None,
                unit: None,
                recharge: None,
                remove: true,
                reason: reason.to_string(),
            },
        )?;
        self.maybe_compile()?;
        Ok((load_character_projection(&self.db, &cid, None)?, ev))
    }

    pub fn modify_stat(
        &self,
        character_id: &str,
        stat: &str,
        delta: Option<i64>,
        set_value: Option<i64>,
        reason: &str,
    ) -> Result<(CharacterProjection, WorldEvent)> {
        let cid = resolve_character_id(&self.db, character_id)?;
        let proj = load_character_projection(&self.db, &cid, None)?;
        let desc = if let Some(v) = set_value {
            format!("set to {v}")
        } else if let Some(d) = delta {
            format!("{d:+}")
        } else {
            "updated".to_string()
        };
        let summary = format!(
            "{}: stat {} {}{}",
            proj.baseline.name,
            stat,
            desc,
            if reason.is_empty() {
                String::new()
            } else {
                format!(" — {reason}")
            }
        );

        let ev = self.db.append_event(
            proj.current.current_location.clone(),
            vec![cid.clone()],
            summary,
            EventPayload::StatChanged {
                character_id: cid.clone(),
                stat: stat.to_string(),
                delta,
                set_value,
                reason: reason.to_string(),
            },
        )?;
        self.maybe_compile()?;
        Ok((load_character_projection(&self.db, &cid, None)?, ev))
    }

    pub fn set_character_status(
        &self,
        character_id: &str,
        alive_status: &str,
        reason: &str,
    ) -> Result<(CharacterProjection, WorldEvent)> {
        let cid = resolve_character_id(&self.db, character_id)?;
        let proj = load_character_projection(&self.db, &cid, None)?;
        let summary = format!(
            "{} status changed to '{}'{}",
            proj.baseline.name,
            alive_status,
            if reason.is_empty() {
                String::new()
            } else {
                format!(" — {reason}")
            }
        );
        let ev = self.db.append_event(
            proj.current.current_location.clone(),
            vec![cid.clone()],
            summary,
            EventPayload::CharacterStatusChanged {
                character_id: cid.clone(),
                alive_status: alive_status.to_string(),
                reason: reason.to_string(),
            },
        )?;
        self.maybe_compile()?;
        Ok((load_character_projection(&self.db, &cid, None)?, ev))
    }

    pub fn add_condition(
        &self,
        character_id: &str,
        condition: StatusCondition,
    ) -> Result<(CharacterProjection, WorldEvent)> {
        let cid = resolve_character_id(&self.db, character_id)?;
        let proj = load_character_projection(&self.db, &cid, None)?;
        let summary = format!(
            "{} gained {} '{}'{}",
            proj.baseline.name,
            condition.kind,
            condition.name,
            if condition.notes.is_empty() {
                String::new()
            } else {
                format!(" — {}", condition.notes)
            }
        );
        let ev = self.db.append_event(
            proj.current.current_location.clone(),
            vec![cid.clone()],
            summary,
            EventPayload::ConditionAdded {
                character_id: cid.clone(),
                condition,
            },
        )?;
        self.maybe_compile()?;
        Ok((load_character_projection(&self.db, &cid, None)?, ev))
    }

    pub fn remove_condition(
        &self,
        character_id: &str,
        condition_name: &str,
        reason: &str,
    ) -> Result<(CharacterProjection, WorldEvent)> {
        let cid = resolve_character_id(&self.db, character_id)?;
        let proj = load_character_projection(&self.db, &cid, None)?;
        let summary = format!(
            "{} cleared condition '{}'{}",
            proj.baseline.name,
            condition_name,
            if reason.is_empty() {
                String::new()
            } else {
                format!(" — {reason}")
            }
        );
        let ev = self.db.append_event(
            proj.current.current_location.clone(),
            vec![cid.clone()],
            summary,
            EventPayload::ConditionRemoved {
                character_id: cid.clone(),
                condition_name: condition_name.to_string(),
                reason: reason.to_string(),
            },
        )?;
        self.maybe_compile()?;
        Ok((load_character_projection(&self.db, &cid, None)?, ev))
    }

    pub fn upsert_skill(
        &self,
        character_id: &str,
        skill: Skill,
        reason: &str,
    ) -> Result<(CharacterProjection, WorldEvent)> {
        let cid = resolve_character_id(&self.db, character_id)?;
        let proj = load_character_projection(&self.db, &cid, None)?;
        let summary = format!(
            "{} skill '{}' updated to rank '{}'{}",
            proj.baseline.name,
            skill.name,
            skill.rank,
            if reason.is_empty() {
                String::new()
            } else {
                format!(" — {reason}")
            }
        );
        let ev = self.db.append_event(
            proj.current.current_location.clone(),
            vec![cid.clone()],
            summary,
            EventPayload::SkillUpdated {
                character_id: cid.clone(),
                skill,
            },
        )?;
        self.maybe_compile()?;
        Ok((load_character_projection(&self.db, &cid, None)?, ev))
    }

    pub fn remove_skill(
        &self,
        character_id: &str,
        skill_name: &str,
        reason: &str,
    ) -> Result<(CharacterProjection, WorldEvent)> {
        let cid = resolve_character_id(&self.db, character_id)?;
        let proj = load_character_projection(&self.db, &cid, None)?;
        let summary = format!(
            "{} removed skill '{}'{}",
            proj.baseline.name,
            skill_name,
            if reason.is_empty() {
                String::new()
            } else {
                format!(" — {reason}")
            }
        );
        let ev = self.db.append_event(
            proj.current.current_location.clone(),
            vec![cid.clone()],
            summary,
            EventPayload::SkillRemoved {
                character_id: cid.clone(),
                skill_name: skill_name.to_string(),
                reason: reason.to_string(),
            },
        )?;
        self.maybe_compile()?;
        Ok((load_character_projection(&self.db, &cid, None)?, ev))
    }

    pub fn upsert_technique(
        &self,
        character_id: &str,
        mut technique: Technique,
        reason: &str,
    ) -> Result<(CharacterProjection, WorldEvent)> {
        let cid = resolve_character_id(&self.db, character_id)?;
        let proj = load_character_projection(&self.db, &cid, None)?;
        self.resolve_manual_link(
            &mut technique.source_text_id,
            &mut technique.source_item_id,
            &mut technique.manual_title,
        );
        if let Some(ref tid) = technique.progression_track_id {
            let trimmed = tid.trim();
            technique.progression_track_id = if trimmed.is_empty() {
                None
            } else {
                Some(slugify(trimmed))
            };
        }
        let mut involved = vec![cid.clone()];
        if let Some(ref st) = technique.source_text_id {
            involved.push(st.clone());
        }
        if let Some(ref si) = technique.source_item_id {
            if !involved.contains(si) {
                involved.push(si.clone());
            }
        }
        if let Some(ref pt) = technique.progression_track_id {
            if !involved.contains(pt) {
                involved.push(pt.clone());
            }
        }
        let manual_tag = if !technique.manual_title.is_empty() {
            format!(" [Manual: {}]", technique.manual_title)
        } else if let Some(ref st) = technique.source_text_id {
            format!(" [Manual: {st}]")
        } else {
            String::new()
        };
        let summary = format!(
            "{} learned/updated technique '{}' ({}){}{}",
            proj.baseline.name,
            technique.name,
            if technique.mastery.is_empty() {
                &technique.tier
            } else {
                &technique.mastery
            },
            manual_tag,
            if reason.is_empty() {
                String::new()
            } else {
                format!(" — {reason}")
            }
        );
        let ev = self.db.append_event(
            proj.current.current_location.clone(),
            involved,
            summary,
            EventPayload::TechniqueUpdated {
                character_id: cid.clone(),
                technique,
            },
        )?;
        self.maybe_compile()?;
        Ok((load_character_projection(&self.db, &cid, None)?, ev))
    }

    pub fn remove_technique(
        &self,
        character_id: &str,
        technique_name: &str,
        reason: &str,
    ) -> Result<(CharacterProjection, WorldEvent)> {
        let cid = resolve_character_id(&self.db, character_id)?;
        let proj = load_character_projection(&self.db, &cid, None)?;
        let summary = format!(
            "{} removed technique '{}'{}",
            proj.baseline.name,
            technique_name,
            if reason.is_empty() {
                String::new()
            } else {
                format!(" — {reason}")
            }
        );
        let ev = self.db.append_event(
            proj.current.current_location.clone(),
            vec![cid.clone()],
            summary,
            EventPayload::TechniqueRemoved {
                character_id: cid.clone(),
                technique_name: technique_name.to_string(),
                reason: reason.to_string(),
            },
        )?;
        self.maybe_compile()?;
        Ok((load_character_projection(&self.db, &cid, None)?, ev))
    }

    pub fn update_goal(
        &self,
        character_id: &str,
        goal: &str,
        completed: bool,
    ) -> Result<(CharacterProjection, WorldEvent)> {
        let cid = resolve_character_id(&self.db, character_id)?;
        let proj = load_character_projection(&self.db, &cid, None)?;
        let status = if completed { "completed" } else { "added" };
        let summary = format!("{} {} goal: {}", proj.baseline.name, status, goal);
        let ev = self.db.append_event(
            proj.current.current_location.clone(),
            vec![cid.clone()],
            summary,
            EventPayload::GoalUpdated {
                character_id: cid.clone(),
                goal: goal.to_string(),
                completed,
            },
        )?;
        self.maybe_compile()?;
        Ok((load_character_projection(&self.db, &cid, None)?, ev))
    }

    /// Settles acute transient emotions (anger, anxiety, embarrassment, etc.) on character profiles
    /// and directed acute anger on interpersonal relations as time passes.
    pub fn settle_emotions_over_time(&self, elapsed_hours: i64, now_str: &str) -> Result<usize> {
        if elapsed_hours < 2 {
            return Ok(0);
        }
        let mut updated = 0usize;
        if let Ok(chars) = self.db.list_character_baselines() {
            for ch in chars {
                if let Ok(mut prof) = self.get_character_profile(&ch.id) {
                    if prof.emotional_state.settle_hours(elapsed_hours, now_str) {
                        prof.updated_at_world_time = now_str.to_string();
                        let _ = self.db.upsert_character_profile(&prof);
                        updated += 1;
                    }
                }
            }
        }
        if let Ok(rels) = self.db.list_all_relations() {
            for mut rel in rels {
                if rel.dimensions.settle_hours(elapsed_hours) {
                    rel.updated_at_world_time = now_str.to_string();
                    let _ = self.db.upsert_relation(&rel);
                    updated += 1;
                }
            }
        }
        Ok(updated)
    }

    /// Adjusts an NPC (or PC) character's live personal EmotionalState (mood, acute anger/warmth/anxiety/etc.).
    pub fn adjust_character_emotion(&self, args: &serde_json::Value) -> Result<serde_json::Value> {
        let raw_cid = args
            .get("character_id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("adjust_character_emotion requires 'character_id'"))?;
        let cid = resolve_character_id(&self.db, raw_cid)?;
        let proj = self.get_character(&cid, None)?;
        let mut prof = self
            .get_character_profile(&cid)
            .unwrap_or_else(|_| CharacterProfileExt {
                character_id: cid.clone(),
                ..Default::default()
            });
        let now_str = self.db.get_campaign_meta()?.clock.format_short();
        let reason = args
            .get("reason")
            .or_else(|| args.get("notes"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        let source_eid = args
            .get("source_entity_id")
            .or_else(|| args.get("target_id"))
            .and_then(|v| v.as_str())
            .map(slugify)
            .filter(|s| !s.is_empty());

        if let Some(m) = args.get("dominant_mood").and_then(|v| v.as_str()) {
            prof.emotional_state.dominant_mood = if m.trim().eq_ignore_ascii_case("auto") {
                String::new()
            } else {
                m.trim().to_string()
            };
        }
        if let Some(rate) = args.get("cool_rate_per_day").and_then(|v| v.as_i64()) {
            prof.emotional_state.cool_rate_per_day = rate.clamp(2, 50);
        }

        let prev_anger_p = prof.emotional_state.anger;
        let prev_anxiety_p = prof.emotional_state.anxiety;
        let prev_embarrassment_p = prof.emotional_state.embarrassment;
        let mut changes = serde_json::Map::new();
        // Optional single-emotion shorthand: emotion + delta
        if let (Some(em), Some(d)) = (
            args.get("emotion").and_then(|v| v.as_str()),
            args.get("delta").and_then(|v| v.as_i64()),
        ) {
            let (b, a) =
                prof.emotional_state
                    .apply_delta(em, d, &now_str, source_eid.clone(), &reason);
            changes.insert(
                em.to_lowercase(),
                serde_json::json!({ "before": b, "after": a, "delta": a - b }),
            );
        }
        // Batch deltas map: { "anger": +15, "warmth": -5, ... }
        if let Some(map) = args.get("deltas").and_then(|v| v.as_object()) {
            for (k, val) in map {
                if let Some(d) = val.as_i64() {
                    let (b, a) = prof.emotional_state.apply_delta(
                        k,
                        d,
                        &now_str,
                        source_eid.clone(),
                        &reason,
                    );
                    changes.insert(
                        k.to_lowercase(),
                        serde_json::json!({ "before": b, "after": a, "delta": a - b }),
                    );
                }
            }
        }
        // Exact set map: { "anger": 30, "warmth": 45, ... }
        if let Some(map) = args.get("set").and_then(|v| v.as_object()) {
            for (k, val) in map {
                if let Some(target_v) = val.as_i64() {
                    let cur = match k.trim().to_lowercase().replace('-', "_").as_str() {
                        "anger" | "irritation" | "annoyance" | "rage" => prof.emotional_state.anger,
                        "warmth" | "fondness" | "happiness" | "joy" => prof.emotional_state.warmth,
                        "anxiety" | "nervousness" | "fear" | "unease" => {
                            prof.emotional_state.anxiety
                        }
                        "embarrassment" | "fluster" | "shame" => prof.emotional_state.embarrassment,
                        "melancholy" | "sadness" | "grief" => prof.emotional_state.melancholy,
                        "pride" | "composure" => prof.emotional_state.pride,
                        other => *prof
                            .emotional_state
                            .custom_emotions
                            .get(other)
                            .unwrap_or(&0),
                    };
                    let (b, a) = prof.emotional_state.apply_delta(
                        k,
                        target_v.clamp(0, 100) - cur,
                        &now_str,
                        source_eid.clone(),
                        &reason,
                    );
                    changes.insert(
                        k.to_lowercase(),
                        serde_json::json!({ "before": b, "after": a, "delta": a - b }),
                    );
                }
            }
        }

        prof.updated_at_world_time = now_str.clone();
        self.db.upsert_character_profile(&prof)?;
        let mood = prof.emotional_state.derived_mood();
        let compact = prof.emotional_state.format_compact();

        let summary = format!(
            "Emotional shift for {}: {}{}",
            proj.baseline.name,
            compact,
            if reason.is_empty() {
                String::new()
            } else {
                format!(" — {reason}")
            }
        );
        let ev = self.db.append_event_causal(
            proj.current.current_location.clone(),
            vec![cid.clone()],
            summary.clone(),
            EventPayload::CharacterProfileUpdated {
                character_id: cid.clone(),
                fields_updated: vec!["emotional_state".to_string()],
            },
            EventCausalMeta {
                actor_id: Some(cid.clone()),
                causal_event_ids: vec![],
                visibility: "gm_secret".to_string(),
            },
        )?;
        self.maybe_compile()?;

        // Emit EMOTION_SPIKE signals when acute personal emotions cross high thresholds (70+)
        for (axis_name, prev_v, new_v) in [
            ("anger", prev_anger_p, prof.emotional_state.anger),
            ("anxiety", prev_anxiety_p, prof.emotional_state.anxiety),
            (
                "embarrassment",
                prev_embarrassment_p,
                prof.emotional_state.embarrassment,
            ),
        ] {
            if new_v >= 70 && prev_v < 70 {
                let _ = self.emit_signal(EngineSignal {
                    id: format!("emotion-personal-{axis_name}-{cid}-{}", ev.seq),
                    dedup_key: format!("emotion_spike:personal:{axis_name}:{cid}"),
                    category: "narrative".to_string(),
                    severity: "warning".to_string(),
                    code: "EMOTION_SPIKE".to_string(),
                    title: format!(
                        "Personal {axis_name} spike: {} ({new_v}/100)",
                        proj.baseline.name
                    ),
                    summary: format!(
                        "{}'s personal {axis_name} surged from {prev_v} to {new_v}/100 ({mood}).{}",
                        proj.baseline.name,
                        if reason.is_empty() {
                            String::new()
                        } else {
                            format!(" Trigger: {reason}")
                        }
                    ),
                    entity_ids: vec![cid.clone()],
                    location_id: proj.current.current_location.clone(),
                    source_event_seq: Some(ev.seq),
                    created_at_world_time: now_str.clone(),
                    updated_at_world_time: now_str.clone(),
                    status: "active".to_string(),
                    visibility: "gm_secret".to_string(),
                    suggested_actions: vec![],
                });
            }
        }

        Ok(serde_json::json!({
            "character_id": cid,
            "name": proj.baseline.name,
            "dominant_mood": mood,
            "compact": compact,
            "changes": changes,
            "emotional_state": prof.emotional_state,
            "event_seq": ev.seq,
            "summary": summary
        }))
    }

    /// Incrementally develops or shifts a directed (or mutual) interpersonal bond between two entities,
    /// applying optional high-tier inertia for gradual bond growth, tracking bond history, emitting
    /// milestone/emotion-spike signals, and cascading acute shifts into the NPC's personal EmotionalState.
    pub fn adjust_bond(&self, args: &serde_json::Value) -> Result<serde_json::Value> {
        let raw_src = args
            .get("source_id")
            .or_else(|| args.get("character_id"))
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("adjust_bond requires 'source_id' (or 'character_id')"))?;
        let raw_tgt = args
            .get("target_id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("adjust_bond requires 'target_id'"))?;
        let (src_id, src_kind_resolved) = resolve_social_entity_id(&self.db, raw_src);
        let (tgt_id, tgt_kind_resolved) = resolve_social_entity_id(&self.db, raw_tgt);
        let req_rel_type = args
            .get("relation_type")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty());

        // Find an existing directed relation source -> target (matching relation_type if given), or create one
        let existing_rels = self.db.list_relations_for_entity(&src_id)?;
        let mut rel = existing_rels
            .into_iter()
            .find(|r| {
                r.source_id == src_id
                    && r.target_id == tgt_id
                    && req_rel_type.map(|rt| r.relation_type == rt).unwrap_or(true)
            })
            .unwrap_or_else(|| GraphRelation {
                source_id: src_id.clone(),
                source_kind: args
                    .get("source_kind")
                    .and_then(|v| v.as_str())
                    .unwrap_or(src_kind_resolved)
                    .to_string(),
                relation_type: req_rel_type.unwrap_or("acquaintance").to_string(),
                target_id: tgt_id.clone(),
                target_kind: args
                    .get("target_kind")
                    .and_then(|v| v.as_str())
                    .unwrap_or(tgt_kind_resolved)
                    .to_string(),
                strength: None,
                notes: String::new(),
                updated_at_world_time: String::new(),
                dimensions: RelationshipDimensions::default(),
                direction: args
                    .get("direction")
                    .and_then(|v| v.as_str())
                    .unwrap_or("directed")
                    .to_string(),
                visibility: args
                    .get("visibility")
                    .and_then(|v| v.as_str())
                    .unwrap_or("gm_secret")
                    .to_string(),
                origin_event_id: None,
                obligations: vec![],
            });

        if let Some(st_val) = args.get("strength").and_then(|v| v.as_i64()) {
            rel.strength = Some(st_val.clamp(-100, 100));
        }
        if let Some(vis) = args.get("visibility").and_then(|v| v.as_str()) {
            if !vis.trim().is_empty() {
                rel.visibility = vis.trim().to_string();
            }
        }
        if let Some(notes) = args.get("notes").and_then(|v| v.as_str()) {
            if !notes.trim().is_empty() {
                rel.notes = notes.trim().to_string();
            }
        }
        if let Some(stage_ov) = args.get("bond_stage").and_then(|v| v.as_str()) {
            rel.dimensions.bond_stage =
                if stage_ov.trim().is_empty() || stage_ov.trim().eq_ignore_ascii_case("auto") {
                    None
                } else {
                    Some(stage_ov.trim().to_string())
                };
        }

        let prev_stage = rel.dimensions.compute_bond_stage();
        let prev_anger = rel.dimensions.anger.unwrap_or(0);
        let gradual = args
            .get("gradual")
            .and_then(|v| v.as_bool())
            .unwrap_or(true);
        let also_shift_mood = args
            .get("also_shift_mood")
            .and_then(|v| v.as_bool())
            .unwrap_or(true);
        let reason = args
            .get("reason")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();

        let prev_resentment = rel.dimensions.resentment.unwrap_or(0);
        let prev_jealousy = rel.dimensions.jealousy.unwrap_or(0);
        let prev_suspicion = rel.dimensions.suspicion.unwrap_or(0);
        let mut applied_deltas: std::collections::BTreeMap<String, i64> =
            std::collections::BTreeMap::new();
        let mut axis_report = serde_json::Map::new();

        // Support single-axis shorthand: axis + delta
        if let (Some(ax), Some(d)) = (
            args.get("axis").and_then(|v| v.as_str()),
            args.get("delta").and_then(|v| v.as_i64()),
        ) {
            if let Some((b, a)) = rel.dimensions.apply_axis_delta(ax, d, gradual) {
                applied_deltas.insert(ax.trim().to_lowercase(), a - b);
                axis_report.insert(
                    ax.trim().to_lowercase(),
                    serde_json::json!({ "before": b, "after": a, "requested_delta": d, "effective_delta": a - b }),
                );
            } else {
                return Err(anyhow!(
                    "Unknown emotional/bond axis '{ax}'. Accepted: trust, respect, affection, warmth, intimacy, gratitude, protectiveness, dependence, anger, resentment, suspicion, fear, jealousy, guilt"
                ));
            }
        }
        // Support batch deltas map
        if let Some(map) = args.get("deltas").and_then(|v| v.as_object()) {
            for (k, val) in map {
                if let Some(d) = val.as_i64() {
                    if let Some((b, a)) = rel.dimensions.apply_axis_delta(k, d, gradual) {
                        applied_deltas.insert(k.trim().to_lowercase(), a - b);
                        axis_report.insert(
                            k.trim().to_lowercase(),
                            serde_json::json!({ "before": b, "after": a, "requested_delta": d, "effective_delta": a - b }),
                        );
                    } else {
                        return Err(anyhow!(
                            "Unknown emotional/bond axis '{k}'. Accepted: trust, respect, affection, warmth, intimacy, gratitude, protectiveness, dependence, anger, resentment, suspicion, fear, jealousy, guilt"
                        ));
                    }
                }
            }
        }
        // Support exact set map
        if let Some(map) = args.get("set").and_then(|v| v.as_object()) {
            for (k, val) in map {
                if let Some(v) = val.as_i64() {
                    let before = rel.dimensions.get_axis(k).unwrap_or(0);
                    if rel.dimensions.set_axis(k, v) {
                        let after = rel.dimensions.get_axis(k).unwrap_or(0);
                        applied_deltas.insert(k.trim().to_lowercase(), after - before);
                        axis_report.insert(
                            k.trim().to_lowercase(),
                            serde_json::json!({ "before": before, "after": after, "effective_delta": after - before }),
                        );
                    } else {
                        return Err(anyhow!(
                            "Unknown emotional/bond axis '{k}'. Accepted: trust, respect, affection, warmth, intimacy, gratitude, protectiveness, dependence, anger, resentment, suspicion, fear, jealousy, guilt"
                        ));
                    }
                }
            }
        }

        let now_str = self.db.get_campaign_meta()?.clock.format_short();
        let new_stage = rel.dimensions.compute_bond_stage();
        let new_anger = rel.dimensions.anger.unwrap_or(0);

        // Append impression history
        if !applied_deltas.is_empty() || !reason.is_empty() {
            rel.dimensions.bond_history.push(BondImpression {
                world_time: now_str.clone(),
                deltas: applied_deltas.clone(),
                reason: reason.clone(),
                stage_after: new_stage.clone(),
            });
            if rel.dimensions.bond_history.len() > 12 {
                let drop_n = rel.dimensions.bond_history.len() - 12;
                rel.dimensions.bond_history.drain(0..drop_n);
            }
        }

        // Persist relation & event
        let ev = self.upsert_relation(rel.clone())?;

        // 1st-order cascade: ripple acute directed shifts into source character's personal EmotionalState
        let mut cascades: Vec<String> = Vec::new();
        if also_shift_mood && rel.source_kind == "character" {
            if let Ok(mut prof) = self.get_character_profile(&src_id) {
                let mut mood_changed = false;
                for (ax, eff) in &applied_deltas {
                    if *eff == 0 {
                        continue;
                    }
                    let ripple = match ax.as_str() {
                        "anger" => Some(("anger", *eff)),
                        "warmth" => Some(("warmth", (*eff as f64 * 0.7).round() as i64)),
                        "affection" if *eff > 0 => {
                            Some(("warmth", (*eff as f64 * 0.5).round() as i64))
                        }
                        "fear" | "suspicion" if *eff > 0 => {
                            Some(("anxiety", (*eff as f64 * 0.5).round() as i64))
                        }
                        "guilt" if *eff > 0 => {
                            Some(("melancholy", (*eff as f64 * 0.5).round() as i64))
                        }
                        "jealousy" if *eff > 0 => Some(("jealousy", *eff)),
                        _ => None,
                    };
                    if let Some((em, rd)) = ripple {
                        if rd != 0 {
                            prof.emotional_state.apply_delta(
                                em,
                                rd,
                                &now_str,
                                Some(tgt_id.clone()),
                                &reason,
                            );
                            mood_changed = true;
                        }
                    }
                }
                if mood_changed {
                    prof.updated_at_world_time = now_str.clone();
                    let _ = self.db.upsert_character_profile(&prof);
                    cascades.push(format!(
                        "Cascaded mood shift to {} -> {}",
                        src_id,
                        prof.emotional_state.format_compact()
                    ));
                }
            }
        }

        // Emit milestone or acute emotion-spike engine signals (gm_secret)
        let milestone_crossed = prev_stage != new_stage;
        if milestone_crossed {
            let _ = self.emit_signal(EngineSignal {
                id: format!("bond-milestone-{}-{}-{}", src_id, tgt_id, ev.seq),
                dedup_key: format!(
                    "bond_milestone:{}:{}:{}",
                    src_id,
                    tgt_id,
                    slugify(&new_stage)
                ),
                category: "narrative".to_string(),
                severity: "info".to_string(),
                code: "BOND_MILESTONE".to_string(),
                title: format!("Bond Shift: {} → {} ({})", src_id, tgt_id, new_stage),
                summary: format!(
                    "{}'s bond toward {} evolved from '{}' to '{}' ({}){}",
                    src_id,
                    tgt_id,
                    prev_stage,
                    new_stage,
                    rel.dimensions.format_compact(),
                    if reason.is_empty() {
                        String::new()
                    } else {
                        format!(" — {reason}")
                    }
                ),
                entity_ids: vec![src_id.clone(), tgt_id.clone()],
                location_id: None,
                source_event_seq: Some(ev.seq),
                created_at_world_time: now_str.clone(),
                updated_at_world_time: now_str.clone(),
                status: "active".to_string(),
                visibility: "gm_secret".to_string(),
                suggested_actions: vec![],
            });
            cascades.push(format!("Bond stage milestone: {prev_stage} -> {new_stage}"));
        }
        if new_anger >= 65 && prev_anger < 65 {
            let _ = self.emit_signal(EngineSignal {
                id: format!("emotion-spike-anger-{}-{}-{}", src_id, tgt_id, ev.seq),
                dedup_key: format!("emotion_spike:anger:{}:{}", src_id, tgt_id),
                category: "narrative".to_string(),
                severity: "warning".to_string(),
                code: "EMOTION_SPIKE".to_string(),
                title: format!("Acute Anger Spike: {} toward {} (anger: {})", src_id, tgt_id, new_anger),
                summary: format!(
                    "{}'s directed anger toward {} reached {}/100. If left unresolved over time, anger at this level will seep into lasting resentment.{}",
                    src_id,
                    tgt_id,
                    new_anger,
                    if reason.is_empty() {
                        String::new()
                    } else {
                        format!(" Trigger: {reason}")
                    }
                ),
                entity_ids: vec![src_id.clone(), tgt_id.clone()],
                location_id: None,
                source_event_seq: Some(ev.seq),
                created_at_world_time: now_str.clone(),
                updated_at_world_time: now_str.clone(),
                status: "active".to_string(),
                visibility: "gm_secret".to_string(),
                suggested_actions: vec![],
            });
            cascades.push(format!("Emitted EMOTION_SPIKE signal (anger: {new_anger})"));
        }
        // Social friction threshold signals (no bond decay — only event-driven friction alerts)
        for (ax_label, prev_v, new_v, thresh) in [
            (
                "resentment",
                prev_resentment,
                rel.dimensions.resentment.unwrap_or(0),
                60,
            ),
            (
                "jealousy",
                prev_jealousy,
                rel.dimensions.jealousy.unwrap_or(0),
                60,
            ),
            (
                "suspicion",
                prev_suspicion,
                rel.dimensions.suspicion.unwrap_or(0),
                65,
            ),
        ] {
            if new_v >= thresh && prev_v < thresh {
                let _ = self.emit_signal(EngineSignal {
                    id: format!("social-friction-{ax_label}-{src_id}-{tgt_id}-{}", ev.seq),
                    dedup_key: format!("social_friction:{ax_label}:{src_id}:{tgt_id}"),
                    category: "narrative".to_string(),
                    severity: "warning".to_string(),
                    code: "SOCIAL_FRICTION_SPIKE".to_string(),
                    title: format!(
                        "Social Friction ({ax_label}): {src_id} → {tgt_id} ({new_v}/100)"
                    ),
                    summary: format!(
                        "{src_id}'s {ax_label} toward {tgt_id} crossed {thresh}/100 (now {new_v}/100).{}",
                        if reason.is_empty() {
                            String::new()
                        } else {
                            format!(" Trigger: {reason}")
                        }
                    ),
                    entity_ids: vec![src_id.clone(), tgt_id.clone()],
                    location_id: None,
                    source_event_seq: Some(ev.seq),
                    created_at_world_time: now_str.clone(),
                    updated_at_world_time: now_str.clone(),
                    status: "active".to_string(),
                    visibility: "gm_secret".to_string(),
                    suggested_actions: vec![],
                });
                cascades.push(format!(
                    "Emitted SOCIAL_FRICTION_SPIKE signal ({ax_label}: {new_v})"
                ));
            }
        }

        Ok(serde_json::json!({
            "source_id": src_id,
            "target_id": tgt_id,
            "relation_type": rel.relation_type,
            "previous_stage": prev_stage,
            "bond_stage": new_stage,
            "milestone_crossed": milestone_crossed,
            "gradual_inertia": gradual,
            "changes": axis_report,
            "dimensions": rel.dimensions,
            "compact": rel.dimensions.format_compact(),
            "event_seq": ev.seq,
            "_cascades": cascades
        }))
    }

    /// Performs a Short Rest or Long Rest for one or more characters:
    /// optionally advances world time, restores resources (full or percentage), and clears named conditions.
    #[allow(clippy::too_many_arguments)]
    pub fn rest_characters(
        &self,
        character_ids: &[String],
        rest_type: &str,
        advance_minutes: Option<u64>,
        restore_percent: u8,
        resources_filter: &[String],
        clear_conditions: &[String],
        notes: &str,
    ) -> Result<Vec<String>> {
        let mut summaries = Vec::new();
        let minutes = advance_minutes.unwrap_or_else(|| {
            if rest_type.eq_ignore_ascii_case("short") {
                60
            } else {
                480
            }
        });

        if minutes > 0 {
            let reason = if notes.is_empty() {
                format!("{rest_type} rest")
            } else {
                format!("{rest_type} rest — {notes}")
            };
            let (_, _, ev) = self.advance_time(minutes, None, Some(reason))?;
            summaries.push(ev.summary);
        }

        let pct = restore_percent.min(100) as f64 / 100.0;
        for raw_cid in character_ids {
            let cid = resolve_character_id(&self.db, raw_cid)?;
            let proj = load_character_projection(&self.db, &cid, None)?;

            let is_short = rest_type.eq_ignore_ascii_case("short")
                || rest_type.eq_ignore_ascii_case("short_rest");
            let any_recharge_tagged = proj
                .current
                .resources
                .values()
                .any(|p| p.recharge.is_some());

            for (res_name, pool) in &proj.current.resources {
                if !resources_filter.is_empty() {
                    if !resources_filter
                        .iter()
                        .any(|rf| rf.eq_ignore_ascii_case(res_name))
                    {
                        continue;
                    }
                } else if let Some(ref rc) = pool.recharge {
                    let rc_l = rc.trim().to_ascii_lowercase();
                    if rc_l == "manual" {
                        continue;
                    }
                    if is_short && rc_l != "short_rest" && rc_l != "short" {
                        continue;
                    }
                } else if is_short && any_recharge_tagged {
                    // When a character explicitly tags pools with recharge cadences, untagged pools
                    // wait for a long rest rather than refilling on a short rest.
                    continue;
                }
                if pool.current < pool.max {
                    let target = if restore_percent >= 100 {
                        pool.max
                    } else {
                        let gain = ((pool.max as f64) * pct).ceil() as i64;
                        (pool.current + gain).min(pool.max)
                    };
                    if target > pool.current {
                        let (_, ev) = self.modify_resource(
                            &cid,
                            res_name,
                            None,
                            Some(target),
                            None,
                            None,
                            &format!("{rest_type} rest recovery"),
                        )?;
                        summaries.push(ev.summary);
                    }
                }
            }

            for cond_name in clear_conditions {
                if proj
                    .current
                    .conditions
                    .iter()
                    .any(|c| c.name.eq_ignore_ascii_case(cond_name))
                {
                    let (_, ev) = self.remove_condition(
                        &cid,
                        cond_name,
                        &format!("Cleared during {rest_type} rest"),
                    )?;
                    summaries.push(ev.summary);
                }
            }
            // Auto-clear lingering garment chafing during rest unless still sleeping in tight/outgrown clothes
            if proj.current.conditions.iter().any(|c| {
                c.name
                    .eq_ignore_ascii_case("Chafed & Sore (Prolonged Tight Garments)")
            }) {
                let still_tight = self
                    .db
                    .get_character_profile(&cid)
                    .ok()
                    .flatten()
                    .map(|prof| {
                        let tier = crate::autonomy::evaluate_equipped_apparel_fit(
                            &proj.current.equipment,
                            &prof.avatar,
                        )
                        .discomfort_tier;
                        tier == "binding_chafing" || tier == "painful_outgrown"
                    })
                    .unwrap_or(false);
                if !still_tight {
                    let (_, ev) = self.remove_condition(
                        &cid,
                        "Chafed & Sore (Prolonged Tight Garments)",
                        &format!("Skin chafing recovered during {rest_type} rest"),
                    )?;
                    summaries.push(ev.summary);
                }
            }
        }

        Ok(summaries)
    }

    pub fn get_character_profile(&self, character_id: &str) -> Result<CharacterProfileExt> {
        let cid = resolve_character_id(&self.db, character_id)?;
        Ok(self
            .db
            .get_character_profile(&cid)?
            .unwrap_or_else(|| CharacterProfileExt {
                character_id: cid,
                ..Default::default()
            }))
    }

    pub fn update_character_profile(
        &self,
        character_id: &str,
        mut patch: serde_json::Value,
    ) -> Result<(CharacterProfileExt, WorldEvent)> {
        let cid = resolve_character_id(&self.db, character_id)?;
        let char_proj = load_character_projection(&self.db, &cid, None)?;
        let existing = self.get_character_profile(&cid)?;
        let mut merged_val = serde_json::to_value(&existing)?;
        let mut fields_updated = Vec::new();

        // Special handling for upserting individual structured_goals without wiping existing ones
        let upsert_goal_val = patch.as_object_mut().and_then(|m| m.remove("upsert_goal"));

        // Deep-merge nested `avatar` object AND support flat avatar/measurement convenience keys
        const AVATAR_FLAT_KEYS: &[&str] = &[
            "avatar_summary",
            "appearance_stage",
            "height",
            "weight",
            "baseline_height",
            "baseline_weight",
            "chronological_age",
            "apparent_age",
            "lifespan_years",
            "body_type_or_build",
            "silhouette",
            "posture_and_gait",
            "proportions_summary",
            "clothing_fit",
            "perceived_change_note",
            "transformation_trajectory",
            "face_shape_and_features",
            "eyes",
            "skin_tone_and_texture",
            "hair",
            "facial_hair",
            "voice_and_speech",
            "scent_or_aura",
            "gender",
            "species",
            "portrait_attachment_id",
            "visual_prompt_anchor",
            "active_outfit",
        ];
        let replace_measurements = patch
            .get("replace_measurements")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let replace_baseline_measurements = patch
            .get("replace_baseline_measurements")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let record_checkpoint_val = patch
            .as_object_mut()
            .and_then(|m| m.remove("record_checkpoint"));

        let merge_meas_map = |avatar_obj: &mut serde_json::Map<String, serde_json::Value>,
                              field_name: &str,
                              incoming: &serde_json::Map<String, serde_json::Value>,
                              replace: bool| {
            let mut cur_m = if replace {
                serde_json::Map::new()
            } else {
                avatar_obj
                    .get(field_name)
                    .and_then(|x| x.as_object())
                    .cloned()
                    .unwrap_or_default()
            };
            for (mk, mv) in incoming {
                let norm_k = crate::autonomy::normalize_measurement_key(mk);
                if norm_k.is_empty() {
                    continue;
                }
                let s = mv.as_str().map(str::trim).unwrap_or("");
                if s.is_empty() && mv.is_string() {
                    cur_m.remove(mk);
                    cur_m.remove(&norm_k);
                } else {
                    if mk != &norm_k {
                        cur_m.remove(mk);
                    }
                    let val = if let Some(st) = mv.as_str() {
                        serde_json::Value::String(st.trim().to_string())
                    } else {
                        mv.clone()
                    };
                    cur_m.insert(norm_k, val);
                }
            }
            avatar_obj.insert(field_name.to_string(), serde_json::Value::Object(cur_m));
        };

        if let (Some(dst), Some(src)) = (merged_val.as_object_mut(), patch.as_object()) {
            let mut avatar_obj = dst
                .get("avatar")
                .and_then(|v| v.as_object())
                .cloned()
                .unwrap_or_default();
            let mut avatar_touched = false;

            if let Some(nested_av) = src.get("avatar").and_then(|v| v.as_object()) {
                for (ak, av) in nested_av {
                    if av.is_null() {
                        continue;
                    }
                    if ak == "measurements" {
                        if let Some(new_m) = av.as_object() {
                            merge_meas_map(
                                &mut avatar_obj,
                                "measurements",
                                new_m,
                                replace_measurements,
                            );
                            avatar_touched = true;
                            fields_updated.push("avatar.measurements".to_string());
                        }
                    } else if ak == "baseline_measurements" {
                        if let Some(new_m) = av.as_object() {
                            merge_meas_map(
                                &mut avatar_obj,
                                "baseline_measurements",
                                new_m,
                                replace_baseline_measurements,
                            );
                            avatar_touched = true;
                            fields_updated.push("avatar.baseline_measurements".to_string());
                        }
                    } else {
                        avatar_obj.insert(ak.clone(), av.clone());
                        avatar_touched = true;
                        fields_updated.push(format!("avatar.{ak}"));
                    }
                }
            }

            if let Some(top_m) = src.get("measurements").and_then(|v| v.as_object()) {
                merge_meas_map(&mut avatar_obj, "measurements", top_m, replace_measurements);
                avatar_touched = true;
                fields_updated.push("avatar.measurements".to_string());
            }
            if let Some(top_bm) = src.get("baseline_measurements").and_then(|v| v.as_object()) {
                merge_meas_map(
                    &mut avatar_obj,
                    "baseline_measurements",
                    top_bm,
                    replace_baseline_measurements,
                );
                avatar_touched = true;
                fields_updated.push("avatar.baseline_measurements".to_string());
            }

            for (k, v) in src {
                if k == "character_id"
                    || k == "avatar"
                    || k == "measurements"
                    || k == "replace_measurements"
                    || k == "baseline_measurements"
                    || k == "replace_baseline_measurements"
                    || v.is_null()
                {
                    continue;
                }
                if AVATAR_FLAT_KEYS.contains(&k.as_str()) {
                    avatar_obj.insert(k.clone(), v.clone());
                    avatar_touched = true;
                    fields_updated.push(format!("avatar.{k}"));
                } else {
                    dst.insert(k.clone(), v.clone());
                    fields_updated.push(k.clone());
                }
            }

            if avatar_touched {
                dst.insert("avatar".to_string(), serde_json::Value::Object(avatar_obj));
            }
        }

        let mut profile: CharacterProfileExt = serde_json::from_value(merged_val)?;
        profile.character_id = cid.clone();
        if let Some(cp_val) = record_checkpoint_val {
            let now_str = self.db.get_campaign_meta()?.clock.format_short();
            let stage = cp_val
                .get("stage")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| {
                    if !profile.avatar.appearance_stage.is_empty() {
                        profile.avatar.appearance_stage.clone()
                    } else {
                        "Checkpoint".to_string()
                    }
                });
            let world_time = cp_val
                .get("world_time")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .unwrap_or(now_str);
            let summary = cp_val
                .get("summary")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .unwrap_or("")
                .to_string();
            let height = cp_val
                .get("height")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| profile.avatar.height.clone());
            let weight = cp_val
                .get("weight")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| profile.avatar.weight.clone());
            let meas = if let Some(obj) = cp_val.get("measurements").and_then(|v| v.as_object()) {
                obj.iter()
                    .filter_map(|(k, v)| {
                        let nk = crate::autonomy::normalize_measurement_key(k);
                        let vs = v.as_str().map(str::trim).unwrap_or("").to_string();
                        if nk.is_empty() || vs.is_empty() {
                            None
                        } else {
                            Some((nk, vs))
                        }
                    })
                    .collect()
            } else {
                profile.avatar.measurements.clone()
            };
            let cp = crate::autonomy::AppearanceCheckpoint {
                stage: stage.clone(),
                world_time,
                summary,
                height,
                weight,
                measurements: meas,
            };
            if let Some(ex) = profile
                .avatar
                .transformation_log
                .iter_mut()
                .find(|x| x.stage.eq_ignore_ascii_case(&stage))
            {
                *ex = cp;
            } else {
                profile.avatar.transformation_log.push(cp);
            }
            fields_updated.push("avatar.transformation_log".to_string());
        }

        if let Some(gv) = upsert_goal_val {
            let mut g: StructuredGoal = serde_json::from_value(gv)?;
            if g.goal_id.trim().is_empty() {
                g.goal_id = slugify(&g.description);
            } else {
                g.goal_id = slugify(&g.goal_id);
            }
            if let Some(ex) = profile
                .structured_goals
                .iter_mut()
                .find(|x| x.goal_id == g.goal_id)
            {
                *ex = g;
            } else {
                profile.structured_goals.push(g);
            }
            fields_updated.push("structured_goals".to_string());
        }

        profile.updated_at_world_time = self.db.get_campaign_meta()?.clock.format_short();
        self.db.upsert_character_profile(&profile)?;

        let ev = self.db.append_event(
            char_proj.current.current_location,
            vec![cid.clone()],
            format!(
                "Updated structured profile for {} ({})",
                char_proj.baseline.name,
                if fields_updated.is_empty() {
                    "profile".to_string()
                } else {
                    fields_updated.join(", ")
                }
            ),
            EventPayload::CharacterProfileUpdated {
                character_id: cid.clone(),
                fields_updated,
            },
        )?;
        let _ = self.sync_apparel_discomfort(&cid, 0);
        self.maybe_compile()?;
        Ok((profile, ev))
    }

    pub fn resolve_primary_pc_id(&self, character_id: Option<&str>) -> Result<String> {
        if let Some(raw) = character_id.map(str::trim).filter(|s| !s.is_empty()) {
            return resolve_character_id(&self.db, raw);
        }
        let all = self.db.list_character_baselines()?;
        if let Some(pc) = all.iter().find(|c| c.kind.eq_ignore_ascii_case("pc")) {
            return Ok(pc.id.clone());
        }
        if let Some(first) = all.first() {
            return Ok(first.id.clone());
        }
        bail!("No characters exist in this campaign yet. Create a PC first.")
    }

    pub fn get_player_character_sheet(
        &self,
        character_id: Option<&str>,
    ) -> Result<serde_json::Value> {
        let cid = self.resolve_primary_pc_id(character_id)?;
        let mut proj = load_character_projection(&self.db, &cid, None)?;
        let event_log_total_count = proj.event_log.len();
        if proj.event_log.len() > 20 {
            let keep_from = proj.event_log.len() - 20;
            proj.event_log.drain(0..keep_from);
        }
        let profile = self.get_character_profile(&cid)?;
        let visual_prompt = profile
            .avatar
            .synthesize_visual_prompt(&proj.baseline.name, &proj.baseline.archetype);
        let progression_tracks = self.db.list_character_progressions(&cid)?;
        let progression_ladders = self.db.list_progression_ladders()?;
        let rels = self.db.list_relations_for_entity(&cid)?;
        let injuries = self.db.list_injuries(Some(&cid), false)?;
        let currency_balances = self.db.list_currency_balances(&cid)?;
        let catalog_items: Vec<CatalogItem> = self
            .db
            .list_catalog_items()?
            .into_iter()
            .filter(|i| {
                i.current_holder_id
                    .as_deref()
                    .map(|h| h.eq_ignore_ascii_case(&cid))
                    .unwrap_or(false)
            })
            .collect();
        let manuals: Vec<serde_json::Value> = self
            .db
            .list_texts()?
            .into_iter()
            .map(|t| {
                serde_json::json!({
                    "id": t.id,
                    "title": t.title,
                    "medium": t.medium,
                    "subject": t.subject,
                    "read_status": t.read_status
                })
            })
            .collect();
        let images: Vec<serde_json::Value> = self
            .db
            .list_attachments()?
            .into_iter()
            .filter(|a| a.mime_type.starts_with("image/"))
            .map(|a| {
                serde_json::json!({
                    "id": a.id,
                    "title": a.title,
                    "mime_type": a.mime_type,
                    "relative_path": a.relative_path
                })
            })
            .collect();
        let all_baselines = self.db.list_character_baselines()?;
        let all_pcs: Vec<serde_json::Value> = all_baselines
            .iter()
            .filter(|b| b.kind.eq_ignore_ascii_case("pc"))
            .map(|b| {
                serde_json::json!({
                    "id": b.id,
                    "name": b.name,
                    "title": b.title,
                    "archetype": b.archetype,
                    "kind": b.kind
                })
            })
            .collect();
        let all_characters: Vec<serde_json::Value> = all_baselines
            .iter()
            .map(|b| {
                serde_json::json!({
                    "id": b.id,
                    "name": b.name,
                    "title": b.title,
                    "archetype": b.archetype,
                    "kind": b.kind
                })
            })
            .collect();

        let mut equipment_fit: std::collections::BTreeMap<
            String,
            crate::autonomy::GarmentFitReport,
        > = std::collections::BTreeMap::new();
        for it in &proj.current.equipment {
            if let Some(rep) = crate::autonomy::evaluate_garment_fit(it, &profile.avatar) {
                equipment_fit.insert(it.name.clone(), rep);
            }
        }
        let apparel_summary = crate::autonomy::evaluate_equipped_apparel_fit(
            &proj.current.equipment,
            &profile.avatar,
        );

        let routines = self.db.list_routines(Some(&cid)).unwrap_or_default();
        let active_signals = self
            .list_active_signals(
                Some("gm"),
                proj.current.current_location.as_deref(),
                std::slice::from_ref(&cid),
                true,
            )
            .unwrap_or_default();

        let personas = self.db.list_personas(Some(&cid)).unwrap_or_default();
        let all_personas = self.db.list_personas(None).unwrap_or_default();
        let active_persona = personas.iter().find(|p| p.active).cloned();
        let mut merged_rels = rels;
        for p in &personas {
            if let Ok(prels) = self.db.list_relations_for_entity(&p.id) {
                for r in prels {
                    if !merged_rels.iter().any(|x| {
                        x.source_id == r.source_id
                            && x.relation_type == r.relation_type
                            && x.target_id == r.target_id
                    }) {
                        merged_rels.push(r);
                    }
                }
            }
        }
        let bond_stages: Vec<String> = merged_rels
            .iter()
            .map(|r| r.dimensions.compute_bond_stage())
            .collect();
        let mut reputations = self
            .db
            .list_reputations(Some(&cid), None)
            .unwrap_or_default();
        let mut obligations = self
            .db
            .list_obligations(Some(&cid), None, None, None, true)
            .unwrap_or_default();
        for p in &personas {
            if let Ok(preps) = self.db.list_reputations(Some(&p.id), None) {
                reputations.extend(preps);
            }
            if let Ok(pobs) = self
                .db
                .list_obligations(Some(&p.id), None, None, None, true)
            {
                for ob in pobs {
                    if !obligations.iter().any(|x| x.id == ob.id) {
                        obligations.push(ob);
                    }
                }
            }
        }

        Ok(serde_json::json!({
            "character_id": cid,
            "character": proj,
            "event_log_total_count": event_log_total_count,
            "profile": profile,
            "personas": personas,
            "all_personas": all_personas,
            "active_persona": active_persona,
            "reputations": reputations,
            "obligations": obligations,
            "bond_stages": bond_stages,
            "derived_mood": profile.emotional_state.derived_mood(),
            "equipment_fit": equipment_fit,
            "apparel_summary": apparel_summary,
            "visual_prompt": visual_prompt,
            "progression_tracks": progression_tracks,
            "progression_ladders": progression_ladders,
            "routines": routines,
            "active_signals": active_signals,
            "manuals": manuals,
            "images": images,
            "catalog_items": catalog_items,
            "currency_balances": currency_balances,
            "injuries": injuries,
            "relations": merged_rels,
            "all_pcs": all_pcs,
            "all_characters": all_characters
        }))
    }

    pub fn manage_player_character_action(
        &self,
        character_id: Option<&str>,
        action: &str,
        args: &serde_json::Value,
    ) -> Result<serde_json::Value> {
        let act = action.trim().to_lowercase();
        if act == "get_sheet" || act == "get" {
            let mut sheet = self.get_player_character_sheet(character_id)?;
            let include_stage_rules = args
                .get("include_stage_rules")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            if !include_stage_rules {
                if let Some(tracks) = sheet
                    .get_mut("progression_tracks")
                    .and_then(|v| v.as_array_mut())
                {
                    for tr in tracks {
                        if let Some(obj) = tr.as_object_mut() {
                            if let Some(sr) = obj.remove("stage_rules") {
                                let cnt = sr.as_object().map(|m| m.len()).unwrap_or(0);
                                obj.insert("stage_rules_count".to_string(), serde_json::json!(cnt));
                            }
                        }
                    }
                }
            }
            return Ok(sheet);
        }
        match act.as_str() {
            "upsert_persona" => return self.upsert_persona_action(character_id, args),
            "set_active_persona" => return self.set_active_persona_action(character_id, args),
            "reveal_persona" => return self.reveal_persona_action(args),
            "list_personas" => return self.list_personas_action(character_id, args),
            "remove_persona" => return self.remove_persona_action(args),
            _ => {}
        }

        let cid = self.resolve_primary_pc_id(character_id)?;
        let proj = load_character_projection(&self.db, &cid, None)?;
        let mut profile = self.get_character_profile(&cid)?;
        let reason = args
            .get("reason")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        let now = self.db.get_campaign_meta()?.clock.format_short();

        let (summary, fields_updated, extra_payload) = match act.as_str() {
            "update_avatar" => {
                let mut updated = Vec::new();
                macro_rules! set_av_str {
                    ($key:expr, $field:expr) => {
                        if let Some(s) = args.get($key).and_then(|v| v.as_str()) {
                            $field = s.to_string();
                            updated.push($key.to_string());
                        }
                    };
                }
                set_av_str!("avatar_summary", profile.avatar.avatar_summary);
                set_av_str!("appearance_stage", profile.avatar.appearance_stage);
                set_av_str!("height", profile.avatar.height);
                set_av_str!("weight", profile.avatar.weight);
                set_av_str!("baseline_height", profile.avatar.baseline_height);
                set_av_str!("baseline_weight", profile.avatar.baseline_weight);
                set_av_str!("chronological_age", profile.avatar.chronological_age);
                set_av_str!("apparent_age", profile.avatar.apparent_age);
                set_av_str!("body_type_or_build", profile.avatar.body_type_or_build);
                set_av_str!("silhouette", profile.avatar.silhouette);
                set_av_str!("posture_and_gait", profile.avatar.posture_and_gait);
                set_av_str!("proportions_summary", profile.avatar.proportions_summary);
                set_av_str!("clothing_fit", profile.avatar.clothing_fit);
                set_av_str!("perceived_change_note", profile.avatar.perceived_change_note);
                set_av_str!("transformation_trajectory", profile.avatar.transformation_trajectory);
                set_av_str!("face_shape_and_features", profile.avatar.face_shape_and_features);
                set_av_str!("eyes", profile.avatar.eyes);
                set_av_str!("skin_tone_and_texture", profile.avatar.skin_tone_and_texture);
                set_av_str!("hair", profile.avatar.hair);
                set_av_str!("facial_hair", profile.avatar.facial_hair);
                set_av_str!("voice_and_speech", profile.avatar.voice_and_speech);
                set_av_str!("scent_or_aura", profile.avatar.scent_or_aura);
                set_av_str!("visual_prompt_anchor", profile.avatar.visual_prompt_anchor);
                set_av_str!("active_outfit", profile.avatar.active_outfit);
                // Also allow syncing common identity/body fields cleanly in the same call
                set_av_str!("gender", profile.gender);
                set_av_str!("species", profile.species);
                set_av_str!("age_or_birthdate", profile.age_or_birthdate);
                set_av_str!("body_constitution", profile.body_constitution);
                set_av_str!("body_tempering", profile.body_tempering);

                if let Some(v) = args.get("lifespan_years") {
                    if v.is_null() {
                        profile.avatar.lifespan_years = None;
                    } else if let Some(n) = v.as_u64() {
                        profile.avatar.lifespan_years = if n == 0 { None } else { Some(n as u32) };
                    }
                    updated.push("lifespan_years".to_string());
                }
                if let Some(v) = args.get("portrait_attachment_id") {
                    if v.is_null() {
                        profile.avatar.portrait_attachment_id = None;
                    } else if let Some(s) = v.as_str() {
                        profile.avatar.portrait_attachment_id = if s.trim().is_empty() {
                            None
                        } else {
                            Some(s.trim().to_string())
                        };
                    }
                    updated.push("portrait_attachment_id".to_string());
                }
                if let Some(obj) = args.get("measurements").and_then(|v| v.as_object()) {
                    let replace = args
                        .get("replace_measurements")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false);
                    if replace {
                        profile.avatar.measurements.clear();
                    }
                    for (mk, mv) in obj {
                        let norm_k = crate::autonomy::normalize_measurement_key(mk);
                        if norm_k.is_empty() {
                            continue;
                        }
                        let val_s = mv
                            .as_str()
                            .map(|s| s.trim().to_string())
                            .unwrap_or_else(|| mv.to_string());
                        if val_s.is_empty() {
                            profile.avatar.measurements.remove(mk.trim());
                            profile.avatar.measurements.remove(&norm_k);
                        } else {
                            if mk.trim() != norm_k {
                                profile.avatar.measurements.remove(mk.trim());
                            }
                            profile.avatar.measurements.insert(norm_k, val_s);
                        }
                    }
                    updated.push("measurements".to_string());
                }
                if let Some(obj) = args.get("baseline_measurements").and_then(|v| v.as_object()) {
                    let replace = args
                        .get("replace_baseline_measurements")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false);
                    if replace {
                        profile.avatar.baseline_measurements.clear();
                    }
                    for (mk, mv) in obj {
                        let norm_k = crate::autonomy::normalize_measurement_key(mk);
                        if norm_k.is_empty() {
                            continue;
                        }
                        let val_s = mv
                            .as_str()
                            .map(|s| s.trim().to_string())
                            .unwrap_or_else(|| mv.to_string());
                        if val_s.is_empty() {
                            profile.avatar.baseline_measurements.remove(mk.trim());
                            profile.avatar.baseline_measurements.remove(&norm_k);
                        } else {
                            if mk.trim() != norm_k {
                                profile.avatar.baseline_measurements.remove(mk.trim());
                            }
                            profile.avatar.baseline_measurements.insert(norm_k, val_s);
                        }
                    }
                    updated.push("baseline_measurements".to_string());
                }
                if let Some(sm) = args.get("set_measurement").and_then(|v| v.as_object()) {
                    if let (Some(k), Some(v)) = (
                        sm.get("key").and_then(|x| x.as_str()),
                        sm.get("value").and_then(|x| x.as_str()),
                    ) {
                        let norm_k = crate::autonomy::normalize_measurement_key(k);
                        if !norm_k.is_empty() {
                            if v.trim().is_empty() {
                                profile.avatar.measurements.remove(k.trim());
                                profile.avatar.measurements.remove(&norm_k);
                            } else {
                                if k.trim() != norm_k {
                                    profile.avatar.measurements.remove(k.trim());
                                }
                                profile
                                    .avatar
                                    .measurements
                                    .insert(norm_k, v.trim().to_string());
                            }
                            updated.push("measurements".to_string());
                        }
                    }
                }
                if let Some(sm) = args
                    .get("set_baseline_measurement")
                    .and_then(|v| v.as_object())
                {
                    if let (Some(k), Some(v)) = (
                        sm.get("key").and_then(|x| x.as_str()),
                        sm.get("value").and_then(|x| x.as_str()),
                    ) {
                        let norm_k = crate::autonomy::normalize_measurement_key(k);
                        if !norm_k.is_empty() {
                            if v.trim().is_empty() {
                                profile.avatar.baseline_measurements.remove(k.trim());
                                profile.avatar.baseline_measurements.remove(&norm_k);
                            } else {
                                if k.trim() != norm_k {
                                    profile.avatar.baseline_measurements.remove(k.trim());
                                }
                                profile
                                    .avatar
                                    .baseline_measurements
                                    .insert(norm_k, v.trim().to_string());
                            }
                            updated.push("baseline_measurements".to_string());
                        }
                    }
                }
                if let Some(rm) = args.get("remove_measurement").and_then(|v| v.as_str()) {
                    let norm_k = crate::autonomy::normalize_measurement_key(rm);
                    profile.avatar.measurements.remove(rm.trim());
                    profile.avatar.measurements.remove(&norm_k);
                    updated.push("measurements".to_string());
                }
                if let Some(rm) = args
                    .get("remove_baseline_measurement")
                    .and_then(|v| v.as_str())
                {
                    let norm_k = crate::autonomy::normalize_measurement_key(rm);
                    profile.avatar.baseline_measurements.remove(rm.trim());
                    profile.avatar.baseline_measurements.remove(&norm_k);
                    updated.push("baseline_measurements".to_string());
                }
                if args
                    .get("clear_checkpoints")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false)
                {
                    profile.avatar.transformation_log.clear();
                    updated.push("transformation_log".to_string());
                }
                if let Some(arr) = args.get("transformation_log").and_then(|v| v.as_array()) {
                    let mut parsed = Vec::new();
                    for item in arr {
                        if let Ok(mut cp) =
                            serde_json::from_value::<crate::autonomy::AppearanceCheckpoint>(
                                item.clone(),
                            )
                        {
                            let mut norm_m = std::collections::BTreeMap::new();
                            for (k, v) in cp.measurements {
                                let nk = crate::autonomy::normalize_measurement_key(&k);
                                if !nk.is_empty() && !v.trim().is_empty() {
                                    norm_m.insert(nk, v.trim().to_string());
                                }
                            }
                            cp.measurements = norm_m;
                            parsed.push(cp);
                        }
                    }
                    profile.avatar.transformation_log = parsed;
                    updated.push("transformation_log".to_string());
                }
                if let Some(cp_val) = args.get("record_checkpoint").and_then(|v| v.as_object()) {
                    let stage = cp_val
                        .get("stage")
                        .and_then(|v| v.as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                        .unwrap_or_else(|| {
                            if !profile.avatar.appearance_stage.is_empty() {
                                profile.avatar.appearance_stage.clone()
                            } else {
                                "Checkpoint".to_string()
                            }
                        });
                    let world_time = cp_val
                        .get("world_time")
                        .and_then(|v| v.as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                        .unwrap_or_else(|| now.clone());
                    let summary = cp_val
                        .get("summary")
                        .and_then(|v| v.as_str())
                        .map(str::trim)
                        .unwrap_or("")
                        .to_string();
                    let height = cp_val
                        .get("height")
                        .and_then(|v| v.as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                        .unwrap_or_else(|| profile.avatar.height.clone());
                    let weight = cp_val
                        .get("weight")
                        .and_then(|v| v.as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                        .unwrap_or_else(|| profile.avatar.weight.clone());
                    let meas = if let Some(obj) =
                        cp_val.get("measurements").and_then(|v| v.as_object())
                    {
                        obj.iter()
                            .filter_map(|(k, v)| {
                                let nk = crate::autonomy::normalize_measurement_key(k);
                                let vs = v.as_str().map(str::trim).unwrap_or("").to_string();
                                if nk.is_empty() || vs.is_empty() {
                                    None
                                } else {
                                    Some((nk, vs))
                                }
                            })
                            .collect()
                    } else {
                        profile.avatar.measurements.clone()
                    };
                    let cp = crate::autonomy::AppearanceCheckpoint {
                        stage: stage.clone(),
                        world_time,
                        summary,
                        height,
                        weight,
                        measurements: meas,
                    };
                    if let Some(ex) = profile
                        .avatar
                        .transformation_log
                        .iter_mut()
                        .find(|x| x.stage.eq_ignore_ascii_case(&stage))
                    {
                        *ex = cp;
                    } else {
                        profile.avatar.transformation_log.push(cp);
                    }
                    updated.push("transformation_log".to_string());
                }
                // Keep legacy height_and_build synced for backward compatibility
                if !profile.avatar.height.is_empty() || !profile.avatar.body_type_or_build.is_empty() {
                    profile.height_and_build = [
                        profile.avatar.height.as_str(),
                        profile.avatar.weight.as_str(),
                        profile.avatar.body_type_or_build.as_str(),
                    ]
                    .iter()
                    .filter(|s| !s.is_empty())
                    .copied()
                    .collect::<Vec<_>>()
                    .join(" • ");
                }

                let vp = profile
                    .avatar
                    .synthesize_visual_prompt(&proj.baseline.name, &proj.baseline.archetype);
                (
                    format!(
                        "Updated avatar & physical profile for {} ({})",
                        proj.baseline.name,
                        if updated.is_empty() {
                            "avatar".to_string()
                        } else {
                            updated.join(", ")
                        }
                    ),
                    updated,
                    serde_json::json!({ "avatar": profile.avatar, "visual_prompt": vp }),
                )
            }

            "upsert_marker" => {
                let location = args
                    .get("location")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim()
                    .to_string();
                let description = args
                    .get("description")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim()
                    .to_string();
                if location.is_empty() && description.is_empty() {
                    bail!("upsert_marker requires 'location' or 'description'");
                }
                let kind = args
                    .get("kind")
                    .and_then(|v| v.as_str())
                    .unwrap_or("scar")
                    .trim()
                    .to_string();
                let id = args
                    .get("id")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.trim().is_empty())
                    .map(slugify)
                    .unwrap_or_else(|| slugify(&format!("{kind}-{location}-{description}")));
                let marker = PhysicalMarker {
                    id: id.clone(),
                    kind: kind.clone(),
                    location: location.clone(),
                    description: description.clone(),
                    origin_or_story: args
                        .get("origin_or_story")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string(),
                    visible_when_clothed: args
                        .get("visible_when_clothed")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(true),
                };
                if let Some(ex) = profile
                    .avatar
                    .permanent_markers
                    .iter_mut()
                    .find(|m| m.id == id)
                {
                    *ex = marker.clone();
                } else {
                    profile.avatar.permanent_markers.push(marker.clone());
                }
                (
                    format!(
                        "Recorded permanent marker ({kind} on {location}) for {}",
                        proj.baseline.name
                    ),
                    vec!["avatar.permanent_markers".to_string()],
                    serde_json::json!({ "marker": marker, "permanent_markers": profile.avatar.permanent_markers }),
                )
            }

            "remove_marker" => {
                let id = args
                    .get("id")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| anyhow!("remove_marker requires 'id'"))?;
                let slug = slugify(id);
                let before = profile.avatar.permanent_markers.len();
                profile
                    .avatar
                    .permanent_markers
                    .retain(|m| m.id != id && m.id != slug);
                if profile.avatar.permanent_markers.len() == before {
                    bail!("Permanent marker '{id}' not found on '{cid}'");
                }
                (
                    format!("Removed permanent marker '{id}' from {}", proj.baseline.name),
                    vec!["avatar.permanent_markers".to_string()],
                    serde_json::json!({ "removed": true, "permanent_markers": profile.avatar.permanent_markers }),
                )
            }

            "upsert_outfit" => {
                let name = args
                    .get("name")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| anyhow!("upsert_outfit requires 'name'"))?
                    .to_string();
                let id = args
                    .get("id")
                    .or_else(|| args.get("outfit_id"))
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.trim().is_empty())
                    .map(slugify)
                    .unwrap_or_else(|| slugify(&name));
                let existing = profile
                    .avatar
                    .outfits
                    .iter()
                    .find(|o| o.id == id || o.name.eq_ignore_ascii_case(&name))
                    .cloned();
                let outfit = CharacterOutfit {
                    id: id.clone(),
                    name: name.clone(),
                    occasion: args
                        .get("occasion")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string())
                        .or_else(|| existing.as_ref().map(|o| o.occasion.clone()))
                        .unwrap_or_default(),
                    description: args
                        .get("description")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string())
                        .or_else(|| existing.as_ref().map(|o| o.description.clone()))
                        .unwrap_or_default(),
                    headwear: args
                        .get("headwear")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string())
                        .or_else(|| existing.as_ref().map(|o| o.headwear.clone()))
                        .unwrap_or_default(),
                    outer_layer: args
                        .get("outer_layer")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string())
                        .or_else(|| existing.as_ref().map(|o| o.outer_layer.clone()))
                        .unwrap_or_default(),
                    top_layer: args
                        .get("top_layer")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string())
                        .or_else(|| existing.as_ref().map(|o| o.top_layer.clone()))
                        .unwrap_or_default(),
                    bottoms: args
                        .get("bottoms")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string())
                        .or_else(|| existing.as_ref().map(|o| o.bottoms.clone()))
                        .unwrap_or_default(),
                    footwear: args
                        .get("footwear")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string())
                        .or_else(|| existing.as_ref().map(|o| o.footwear.clone()))
                        .unwrap_or_default(),
                    accessories: args
                        .get("accessories")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string())
                        .or_else(|| existing.as_ref().map(|o| o.accessories.clone()))
                        .unwrap_or_default(),
                    color_palette: args
                        .get("color_palette")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string())
                        .or_else(|| existing.as_ref().map(|o| o.color_palette.clone()))
                        .unwrap_or_default(),
                    notes: args
                        .get("notes")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string())
                        .or_else(|| existing.as_ref().map(|o| o.notes.clone()))
                        .unwrap_or_default(),
                };
                if let Some(ex) = profile
                    .avatar
                    .outfits
                    .iter_mut()
                    .find(|o| o.id == id || o.name.eq_ignore_ascii_case(&name))
                {
                    *ex = outfit.clone();
                } else {
                    profile.avatar.outfits.push(outfit.clone());
                }
                if args.get("set_active").and_then(|v| v.as_bool()).unwrap_or(false)
                    || profile.avatar.active_outfit.is_empty()
                {
                    profile.avatar.active_outfit = outfit.id.clone();
                }
                (
                    format!("Saved outfit '{}' for {}", outfit.name, proj.baseline.name),
                    vec!["avatar.outfits".to_string()],
                    serde_json::json!({ "outfit": outfit, "active_outfit": profile.avatar.active_outfit, "outfits": profile.avatar.outfits }),
                )
            }

            "set_active_outfit" => {
                let target = args
                    .get("id")
                    .or_else(|| args.get("outfit_id"))
                    .or_else(|| args.get("name"))
                    .or_else(|| args.get("active_outfit"))
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| anyhow!("set_active_outfit requires 'id', 'outfit_id', or 'name'"))?
                    .trim();
                let resolved = if target.is_empty() {
                    String::new()
                } else {
                    let target_slug = slugify(target);
                    match profile.avatar.outfits.iter().find(|o| {
                        o.id.eq_ignore_ascii_case(target)
                            || o.id == target_slug
                            || o.name.eq_ignore_ascii_case(target)
                    }) {
                        Some(o) => o.id.clone(),
                        None => {
                            let avail: Vec<String> = profile
                                .avatar
                                .outfits
                                .iter()
                                .map(|o| format!("'{}' ({})", o.id, o.name))
                                .collect();
                            bail!(
                                "Outfit '{}' not found on '{}'. Available outfits: [{}]. Create it first via upsert_outfit or pass an existing outfit id/name.",
                                target,
                                cid,
                                avail.join(", ")
                            );
                        }
                    }
                };
                profile.avatar.active_outfit = resolved.clone();
                (
                    format!("Changed active outfit for {} to '{}'", proj.baseline.name, resolved),
                    vec!["avatar.active_outfit".to_string()],
                    serde_json::json!({ "active_outfit": resolved }),
                )
            }

            "remove_outfit" => {
                let id = args
                    .get("id")
                    .or_else(|| args.get("outfit_id"))
                    .or_else(|| args.get("name"))
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| anyhow!("remove_outfit requires 'id', 'outfit_id', or 'name'"))?;
                let slug = slugify(id);
                let before = profile.avatar.outfits.len();
                profile
                    .avatar
                    .outfits
                    .retain(|o| o.id != id && o.id != slug && !o.name.eq_ignore_ascii_case(id));
                if profile.avatar.outfits.len() == before {
                    bail!("Outfit '{id}' not found on '{cid}'");
                }
                if profile.avatar.active_outfit == id || profile.avatar.active_outfit == slug {
                    profile.avatar.active_outfit = profile
                        .avatar
                        .outfits
                        .first()
                        .map(|o| o.id.clone())
                        .unwrap_or_default();
                }
                (
                    format!("Removed outfit '{id}' from {}", proj.baseline.name),
                    vec!["avatar.outfits".to_string()],
                    serde_json::json!({ "removed": true, "outfits": profile.avatar.outfits }),
                )
            }

            "upsert_title" => {
                let name = args
                    .get("name")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| anyhow!("upsert_title requires 'name'"))?
                    .to_string();
                let id = args
                    .get("id")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.trim().is_empty())
                    .map(slugify)
                    .unwrap_or_else(|| slugify(&name));
                let existing = profile
                    .titles
                    .iter()
                    .find(|t| t.id == id || t.name.eq_ignore_ascii_case(&name))
                    .cloned();
                let stat_modifiers = if let Some(obj) =
                    args.get("stat_modifiers").and_then(|v| v.as_object())
                {
                    let mut m = std::collections::BTreeMap::new();
                    for (k, v) in obj {
                        if let Some(n) = v.as_i64() {
                            m.insert(k.clone(), n);
                        }
                    }
                    m
                } else {
                    existing
                        .as_ref()
                        .map(|t| t.stat_modifiers.clone())
                        .unwrap_or_default()
                };
                let title = CharacterTitle {
                    id: id.clone(),
                    name: name.clone(),
                    kind: args
                        .get("kind")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string())
                        .or_else(|| existing.as_ref().map(|t| t.kind.clone()))
                        .unwrap_or_else(|| "title".to_string()),
                    equipped: args
                        .get("equipped")
                        .and_then(|v| v.as_bool())
                        .or_else(|| existing.as_ref().map(|t| t.equipped))
                        .unwrap_or(true),
                    source: args
                        .get("source")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string())
                        .or_else(|| existing.as_ref().map(|t| t.source.clone()))
                        .unwrap_or_default(),
                    mechanical_effect: args
                        .get("mechanical_effect")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string())
                        .or_else(|| existing.as_ref().map(|t| t.mechanical_effect.clone()))
                        .unwrap_or_default(),
                    stat_modifiers,
                    visibility: args
                        .get("visibility")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string())
                        .or_else(|| existing.as_ref().map(|t| t.visibility.clone()))
                        .unwrap_or_else(|| "public".to_string()),
                    notes: args
                        .get("notes")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string())
                        .or_else(|| existing.as_ref().map(|t| t.notes.clone()))
                        .unwrap_or_default(),
                };
                if let Some(ex) = profile
                    .titles
                    .iter_mut()
                    .find(|t| t.id == id || t.name.eq_ignore_ascii_case(&name))
                {
                    *ex = title.clone();
                } else {
                    profile.titles.push(title.clone());
                }
                (
                    format!(
                        "Saved title '{}' [{}] on {}",
                        title.name,
                        if title.equipped { "equipped" } else { "stored" },
                        proj.baseline.name
                    ),
                    vec!["titles".to_string()],
                    serde_json::json!({ "title": title, "titles": profile.titles }),
                )
            }

            "toggle_title" => {
                let id = args
                    .get("id")
                    .or_else(|| args.get("name"))
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| anyhow!("toggle_title requires 'id' or 'name'"))?;
                let slug = slugify(id);
                let t = profile
                    .titles
                    .iter_mut()
                    .find(|t| t.id == id || t.id == slug || t.name.eq_ignore_ascii_case(id))
                    .ok_or_else(|| anyhow!("Title '{id}' not found on '{cid}'"))?;
                t.equipped = args
                    .get("equipped")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(!t.equipped);
                let out_t = t.clone();
                (
                    format!(
                        "{} title '{}' on {}",
                        if out_t.equipped { "Equipped" } else { "Unequipped" },
                        out_t.name,
                        proj.baseline.name
                    ),
                    vec!["titles".to_string()],
                    serde_json::json!({ "title": out_t, "titles": profile.titles }),
                )
            }

            "remove_title" => {
                let id = args
                    .get("id")
                    .or_else(|| args.get("name"))
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| anyhow!("remove_title requires 'id' or 'name'"))?;
                let slug = slugify(id);
                let before = profile.titles.len();
                profile
                    .titles
                    .retain(|t| t.id != id && t.id != slug && !t.name.eq_ignore_ascii_case(id));
                if profile.titles.len() == before {
                    bail!("Title '{id}' not found on '{cid}'");
                }
                (
                    format!("Removed title '{id}' from {}", proj.baseline.name),
                    vec!["titles".to_string()],
                    serde_json::json!({ "removed": true, "titles": profile.titles }),
                )
            }

            "adjust_stat_xp" => {
                // Optional free stat point pool adjustments
                if let Some(sp) = args.get("set_unspent_stat_points").and_then(|v| v.as_i64()) {
                    profile.unspent_stat_points = sp.max(0);
                }
                if let Some(d) = args.get("unspent_stat_points_delta").and_then(|v| v.as_i64()) {
                    profile.unspent_stat_points = (profile.unspent_stat_points + d).max(0);
                }

                let stat_opt = args
                    .get("stat")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(|s| s.to_string());

                if let Some(stat_name) = stat_opt {
                    let spend_point = args
                        .get("spend_stat_point")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false);
                    if spend_point {
                        if profile.unspent_stat_points <= 0 {
                            bail!("No unspent stat points available to spend on '{stat_name}'");
                        }
                        profile.unspent_stat_points -= 1;
                        self.modify_stat(
                            &cid,
                            &stat_name,
                            Some(1),
                            None,
                            if reason.is_empty() {
                                "Spent 1 unspent stat point"
                            } else {
                                &reason
                            },
                        )?;
                        let summary = format!(
                            "{} spent 1 free stat point -> +1 {} (remaining free points: {})",
                            proj.baseline.name, stat_name, profile.unspent_stat_points
                        );
                        (
                            summary,
                            vec!["unspent_stat_points".to_string(), format!("stat:{stat_name}")],
                            serde_json::json!({
                                "unspent_stat_points": profile.unspent_stat_points,
                                "stat_training": profile.stat_training
                            }),
                        )
                    } else {
                        let entry = profile
                            .stat_training
                            .entry(stat_name.clone())
                            .or_insert_with(|| StatTrainingEntry {
                                stat: stat_name.clone(),
                                current_xp: 0,
                                xp_to_next: 100,
                                cumulative_xp: 0,
                                points_gained_from_training: 0,
                                training_notes: String::new(),
                            });
                        if let Some(n) = args.get("xp_to_next").and_then(|v| v.as_u64()) {
                            entry.xp_to_next = n.max(1);
                        }
                        if let Some(tn) = args.get("training_notes").and_then(|v| v.as_str()) {
                            entry.training_notes = tn.to_string();
                        }

                        let old_xp = entry.current_xp;
                        let mut points_promoted: i64 = 0;
                        let auto_promote = args
                            .get("auto_promote")
                            .and_then(|v| v.as_bool())
                            .unwrap_or(true);

                        if args.get("reset_xp").and_then(|v| v.as_bool()).unwrap_or(false) {
                            entry.cumulative_xp = entry.cumulative_xp.saturating_sub(entry.current_xp);
                            entry.current_xp = 0;
                        } else if let Some(v) = args.get("set_xp").and_then(|v| v.as_u64()) {
                            entry.current_xp = v;
                            if let Some(c) = args.get("set_cumulative_xp").and_then(|v| v.as_u64()) {
                                entry.cumulative_xp = c;
                            }
                        } else if let Some(d) = args
                            .get("delta_xp")
                            .or_else(|| args.get("xp"))
                            .and_then(|v| v.as_i64())
                        {
                            if d >= 0 {
                                let add = d as u64;
                                entry.current_xp = entry.current_xp.saturating_add(add);
                                entry.cumulative_xp = entry.cumulative_xp.saturating_add(add);
                                if auto_promote {
                                    while entry.current_xp >= entry.xp_to_next.max(1) {
                                        let need = entry.xp_to_next.max(1);
                                        entry.current_xp -= need;
                                        entry.points_gained_from_training += 1;
                                        points_promoted += 1;
                                        entry.xp_to_next = (need as f64 * 1.25).round() as u64;
                                    }
                                }
                            } else {
                                let sub = d.unsigned_abs();
                                entry.current_xp = entry.current_xp.saturating_sub(sub);
                                entry.cumulative_xp = entry.cumulative_xp.saturating_sub(sub);
                            }
                        }

                        let entry_snapshot = entry.clone();
                        if points_promoted > 0 {
                            self.modify_stat(
                                &cid,
                                &stat_name,
                                Some(points_promoted),
                                None,
                                if reason.is_empty() {
                                    "Stat Training XP threshold reached"
                                } else {
                                    &reason
                                },
                            )?;
                        }
                        let summary = format!(
                            "{} Stat Training XP [{}]: {} -> {} / {} XP (total {}){}",
                            proj.baseline.name,
                            stat_name,
                            old_xp,
                            entry_snapshot.current_xp,
                            entry_snapshot.xp_to_next,
                            entry_snapshot.cumulative_xp,
                            if points_promoted > 0 {
                                format!(" (+{points_promoted} {stat_name}!)")
                            } else {
                                String::new()
                            }
                        );
                        (
                            summary,
                            vec![format!("stat_training.{stat_name}")],
                            serde_json::json!({
                                "entry": entry_snapshot,
                                "points_promoted": points_promoted,
                                "unspent_stat_points": profile.unspent_stat_points,
                                "stat_training": profile.stat_training
                            }),
                        )
                    }
                } else {
                    (
                        format!(
                            "Updated unspent stat points for {} -> {}",
                            proj.baseline.name, profile.unspent_stat_points
                        ),
                        vec!["unspent_stat_points".to_string()],
                        serde_json::json!({ "unspent_stat_points": profile.unspent_stat_points }),
                    )
                }
            }

            "upsert_job" => {
                let name = args
                    .get("name")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| anyhow!("upsert_job requires 'name'"))?
                    .to_string();
                let job_id = args
                    .get("job_id")
                    .or_else(|| args.get("id"))
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.trim().is_empty())
                    .map(slugify)
                    .unwrap_or_else(|| slugify(&name));
                let existing = profile
                    .jobs
                    .iter()
                    .find(|j| j.job_id == job_id || j.name.eq_ignore_ascii_case(&name))
                    .cloned();
                let job = CharacterJob {
                    job_id: job_id.clone(),
                    name: name.clone(),
                    role: args
                        .get("role")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string())
                        .or_else(|| existing.as_ref().map(|j| j.role.clone()))
                        .unwrap_or_else(|| "primary".to_string()),
                    tier_or_rank: args
                        .get("tier_or_rank")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string())
                        .or_else(|| existing.as_ref().map(|j| j.tier_or_rank.clone()))
                        .unwrap_or_default(),
                    level: args
                        .get("level")
                        .and_then(|v| v.as_u64())
                        .map(|n| (n as u32).max(1))
                        .or_else(|| existing.as_ref().map(|j| j.level))
                        .unwrap_or(1),
                    current_xp: args
                        .get("current_xp")
                        .and_then(|v| v.as_u64())
                        .or_else(|| existing.as_ref().map(|j| j.current_xp))
                        .unwrap_or(0),
                    xp_to_next: args
                        .get("xp_to_next")
                        .and_then(|v| v.as_u64())
                        .map(|n| n.max(1))
                        .or_else(|| existing.as_ref().map(|j| j.xp_to_next))
                        .unwrap_or(250),
                    cumulative_xp: args
                        .get("cumulative_xp")
                        .and_then(|v| v.as_u64())
                        .or_else(|| existing.as_ref().map(|j| j.cumulative_xp))
                        .unwrap_or(0),
                    active: args
                        .get("active")
                        .and_then(|v| v.as_bool())
                        .or_else(|| existing.as_ref().map(|j| j.active))
                        .unwrap_or(true),
                    governing_stats: args
                        .get("governing_stats")
                        .and_then(|v| v.as_array())
                        .map(|a| {
                            a.iter()
                                .filter_map(|x| x.as_str().map(|s| s.to_string()))
                                .collect()
                        })
                        .or_else(|| existing.as_ref().map(|j| j.governing_stats.clone()))
                        .unwrap_or_default(),
                    perks_and_features: args
                        .get("perks_and_features")
                        .and_then(|v| v.as_array())
                        .map(|a| {
                            a.iter()
                                .filter_map(|x| x.as_str().map(|s| s.to_string()))
                                .collect()
                        })
                        .or_else(|| existing.as_ref().map(|j| j.perks_and_features.clone()))
                        .unwrap_or_default(),
                    notes: args
                        .get("notes")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string())
                        .or_else(|| existing.as_ref().map(|j| j.notes.clone()))
                        .unwrap_or_default(),
                };
                if let Some(ex) = profile
                    .jobs
                    .iter_mut()
                    .find(|j| j.job_id == job_id || j.name.eq_ignore_ascii_case(&name))
                {
                    *ex = job.clone();
                } else {
                    profile.jobs.push(job.clone());
                }
                (
                    format!(
                        "Saved job '{}' [{} Lv {}] on {}",
                        job.name, job.role, job.level, proj.baseline.name
                    ),
                    vec!["jobs".to_string()],
                    serde_json::json!({ "job": job, "jobs": profile.jobs }),
                )
            }

            "adjust_job_xp" => {
                let target = args
                    .get("job_id")
                    .or_else(|| args.get("id"))
                    .or_else(|| args.get("name"))
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| anyhow!("adjust_job_xp requires 'job_id' (or 'name')"))?;
                let slug = slugify(target);
                let job = profile
                    .jobs
                    .iter_mut()
                    .find(|j| j.job_id == target || j.job_id == slug || j.name.eq_ignore_ascii_case(target))
                    .ok_or_else(|| anyhow!("Job '{target}' not found on '{cid}'"))?;

                let old_lvl = job.level;
                let old_xp = job.current_xp;
                let allow_demote = args
                    .get("allow_demote")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(true);
                let mut levels_changed: i64 = 0;

                if args.get("reset_job").and_then(|v| v.as_bool()).unwrap_or(false) {
                    job.level = 1;
                    job.current_xp = 0;
                    job.cumulative_xp = 0;
                    job.xp_to_next = 250;
                    levels_changed = 1 - (old_lvl as i64);
                } else if args
                    .get("reset_stage_xp")
                    .or_else(|| args.get("reset_xp"))
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false)
                {
                    job.cumulative_xp = job.cumulative_xp.saturating_sub(job.current_xp);
                    job.current_xp = 0;
                } else {
                    if let Some(lvl) = args.get("set_level").and_then(|v| v.as_u64()) {
                        job.level = (lvl as u32).max(1);
                        levels_changed = (job.level as i64) - (old_lvl as i64);
                    }
                    if let Some(v) = args.get("set_xp").and_then(|v| v.as_u64()) {
                        job.current_xp = v;
                    }
                    if let Some(c) = args.get("set_cumulative_xp").and_then(|v| v.as_u64()) {
                        job.cumulative_xp = c;
                    }
                    if let Some(d) = args
                        .get("delta_xp")
                        .or_else(|| args.get("xp"))
                        .and_then(|v| v.as_i64())
                    {
                        if d >= 0 {
                            let add = d as u64;
                            job.current_xp = job.current_xp.saturating_add(add);
                            job.cumulative_xp = job.cumulative_xp.saturating_add(add);
                            while job.current_xp >= job.xp_to_next.max(1) {
                                let need = job.xp_to_next.max(1);
                                job.current_xp -= need;
                                job.level += 1;
                                levels_changed += 1;
                                job.xp_to_next = ((need as f64) * 1.35).round() as u64;
                            }
                        } else {
                            let mut rem = d.unsigned_abs();
                            job.cumulative_xp = job.cumulative_xp.saturating_sub(rem);
                            if rem <= job.current_xp {
                                job.current_xp -= rem;
                            } else if !allow_demote {
                                job.current_xp = 0;
                            } else {
                                rem -= job.current_xp;
                                job.current_xp = 0;
                                while rem > 0 && job.level > 1 {
                                    job.level -= 1;
                                    levels_changed -= 1;
                                    let prev_need =
                                        ((job.xp_to_next as f64) / 1.35).round().max(100.0) as u64;
                                    job.xp_to_next = prev_need;
                                    if rem < prev_need {
                                        job.current_xp = prev_need - rem;
                                        rem = 0;
                                    } else {
                                        rem -= prev_need;
                                    }
                                }
                            }
                        }
                    }
                }
                let out_job = job.clone();
                (
                    format!(
                        "{} Job XP [{}]: Lv {} ({} XP) -> Lv {} ({}/{} XP, total {})",
                        proj.baseline.name,
                        out_job.name,
                        old_lvl,
                        old_xp,
                        out_job.level,
                        out_job.current_xp,
                        out_job.xp_to_next,
                        out_job.cumulative_xp
                    ),
                    vec!["jobs".to_string()],
                    serde_json::json!({ "job": out_job, "levels_changed": levels_changed, "jobs": profile.jobs }),
                )
            }

            "remove_job" => {
                let id = args
                    .get("job_id")
                    .or_else(|| args.get("id"))
                    .or_else(|| args.get("name"))
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| anyhow!("remove_job requires 'job_id' (or 'name')"))?;
                let slug = slugify(id);
                let before = profile.jobs.len();
                profile
                    .jobs
                    .retain(|j| j.job_id != id && j.job_id != slug && !j.name.eq_ignore_ascii_case(id));
                if profile.jobs.len() == before {
                    bail!("Job '{id}' not found on '{cid}'");
                }
                (
                    format!("Removed job '{id}' from {}", proj.baseline.name),
                    vec!["jobs".to_string()],
                    serde_json::json!({ "removed": true, "jobs": profile.jobs }),
                )
            }

            "upsert_proficiency" => {
                let name = args
                    .get("name")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| anyhow!("upsert_proficiency requires 'name'"))?
                    .to_string();
                let id = args
                    .get("id")
                    .or_else(|| args.get("proficiency_id"))
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.trim().is_empty())
                    .map(slugify)
                    .unwrap_or_else(|| slugify(&name));
                let existing = profile
                    .proficiencies
                    .iter()
                    .find(|p| p.id == id || p.name.eq_ignore_ascii_case(&name))
                    .cloned();
                let prof = CharacterProficiency {
                    id: id.clone(),
                    name: name.clone(),
                    category: args
                        .get("category")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string())
                        .or_else(|| existing.as_ref().map(|p| p.category.clone()))
                        .unwrap_or_else(|| "tool".to_string()),
                    rank: args
                        .get("rank")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string())
                        .or_else(|| existing.as_ref().map(|p| p.rank.clone()))
                        .unwrap_or_else(|| "Proficient".to_string()),
                    xp: args
                        .get("xp")
                        .and_then(|v| v.as_u64())
                        .or_else(|| existing.as_ref().map(|p| p.xp))
                        .unwrap_or(0),
                    xp_to_next: args
                        .get("xp_to_next")
                        .and_then(|v| v.as_u64())
                        .map(|n| n.max(1))
                        .or_else(|| existing.as_ref().map(|p| p.xp_to_next))
                        .unwrap_or(100),
                    bonus: args
                        .get("bonus")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string())
                        .or_else(|| existing.as_ref().map(|p| p.bonus.clone()))
                        .unwrap_or_default(),
                    notes: args
                        .get("notes")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string())
                        .or_else(|| existing.as_ref().map(|p| p.notes.clone()))
                        .unwrap_or_default(),
                };
                if let Some(ex) = profile
                    .proficiencies
                    .iter_mut()
                    .find(|p| p.id == id || p.name.eq_ignore_ascii_case(&name))
                {
                    *ex = prof.clone();
                } else {
                    profile.proficiencies.push(prof.clone());
                }
                (
                    format!(
                        "Saved proficiency '{}' [{} • {}] on {}",
                        prof.name, prof.category, prof.rank, proj.baseline.name
                    ),
                    vec!["proficiencies".to_string()],
                    serde_json::json!({ "proficiency": prof, "proficiencies": profile.proficiencies }),
                )
            }

            "adjust_proficiency_xp" => {
                let target = args
                    .get("id")
                    .or_else(|| args.get("proficiency_id"))
                    .or_else(|| args.get("name"))
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| anyhow!("adjust_proficiency_xp requires 'id', 'proficiency_id', or 'name'"))?;
                let slug = slugify(target);
                let prof = profile
                    .proficiencies
                    .iter_mut()
                    .find(|p| p.id == target || p.id == slug || p.name.eq_ignore_ascii_case(target))
                    .ok_or_else(|| anyhow!("Proficiency '{target}' not found on '{cid}'"))?;
                let old_xp = prof.xp;
                let old_rank = prof.rank.clone();
                let recalc = args
                    .get("recalc_rank")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(true);
                if args.get("reset_xp").and_then(|v| v.as_bool()).unwrap_or(false) {
                    prof.xp = 0;
                } else if let Some(v) = args.get("set_xp").and_then(|v| v.as_u64()) {
                    prof.xp = v;
                } else if let Some(d) = args
                    .get("delta_xp")
                    .or_else(|| args.get("xp"))
                    .and_then(|v| v.as_i64())
                {
                    prof.xp = if d >= 0 {
                        prof.xp.saturating_add(d as u64)
                    } else {
                        prof.xp.saturating_sub(d.unsigned_abs())
                    };
                }
                if recalc {
                    let (new_rank, next_xp, bonus) = match prof.xp {
                        0..=24 => ("Untrained", 25, "+0"),
                        25..=99 => ("Familiar", 100, "+1"),
                        100..=249 => ("Proficient", 250, "+2"),
                        250..=499 => ("Expertise", 500, "+4"),
                        500..=999 => ("Master", 1000, "+6"),
                        _ => ("Grandmaster", 1000, "+8"),
                    };
                    prof.rank = new_rank.to_string();
                    prof.xp_to_next = next_xp;
                    prof.bonus = bonus.to_string();
                }
                let out_p = prof.clone();
                (
                    format!(
                        "{} Proficiency XP [{}]: {} ({}) -> {} ({})",
                        proj.baseline.name, out_p.name, old_xp, old_rank, out_p.xp, out_p.rank
                    ),
                    vec!["proficiencies".to_string()],
                    serde_json::json!({ "proficiency": out_p, "proficiencies": profile.proficiencies }),
                )
            }

            "remove_proficiency" => {
                let id = args
                    .get("id")
                    .or_else(|| args.get("proficiency_id"))
                    .or_else(|| args.get("name"))
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| anyhow!("remove_proficiency requires 'id', 'proficiency_id', or 'name'"))?;
                let slug = slugify(id);
                let before = profile.proficiencies.len();
                profile
                    .proficiencies
                    .retain(|p| p.id != id && p.id != slug && !p.name.eq_ignore_ascii_case(id));
                if profile.proficiencies.len() == before {
                    bail!("Proficiency '{id}' not found on '{cid}'");
                }
                (
                    format!("Removed proficiency '{id}' from {}", proj.baseline.name),
                    vec!["proficiencies".to_string()],
                    serde_json::json!({ "removed": true, "proficiencies": profile.proficiencies }),
                )
            }

            "upsert_trait" => {
                let name = args
                    .get("name")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| anyhow!("upsert_trait requires 'name'"))?
                    .to_string();
                let id = args
                    .get("id")
                    .or_else(|| args.get("trait_id"))
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.trim().is_empty())
                    .map(slugify)
                    .unwrap_or_else(|| slugify(&name));
                let existing = profile
                    .traits_and_perks
                    .iter()
                    .find(|t| t.id == id || t.name.eq_ignore_ascii_case(&name))
                    .cloned();
                let tr = CharacterTrait {
                    id: id.clone(),
                    name: name.clone(),
                    category: args
                        .get("category")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string())
                        .or_else(|| existing.as_ref().map(|t| t.category.clone()))
                        .unwrap_or_else(|| "physique".to_string()),
                    rank_or_grade: args
                        .get("rank_or_grade")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string())
                        .or_else(|| existing.as_ref().map(|t| t.rank_or_grade.clone()))
                        .unwrap_or_default(),
                    active: args
                        .get("active")
                        .and_then(|v| v.as_bool())
                        .or_else(|| existing.as_ref().map(|t| t.active))
                        .unwrap_or(true),
                    effect: args
                        .get("effect")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string())
                        .or_else(|| existing.as_ref().map(|t| t.effect.clone()))
                        .unwrap_or_default(),
                    notes: args
                        .get("notes")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string())
                        .or_else(|| existing.as_ref().map(|t| t.notes.clone()))
                        .unwrap_or_default(),
                };
                if let Some(ex) = profile
                    .traits_and_perks
                    .iter_mut()
                    .find(|t| t.id == id || t.name.eq_ignore_ascii_case(&name))
                {
                    *ex = tr.clone();
                } else {
                    profile.traits_and_perks.push(tr.clone());
                }
                (
                    format!(
                        "Saved trait '{}' [{}] on {}",
                        tr.name, tr.category, proj.baseline.name
                    ),
                    vec!["traits_and_perks".to_string()],
                    serde_json::json!({ "trait": tr, "traits_and_perks": profile.traits_and_perks }),
                )
            }

            "remove_trait" => {
                let id = args
                    .get("id")
                    .or_else(|| args.get("trait_id"))
                    .or_else(|| args.get("name"))
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| anyhow!("remove_trait requires 'id', 'trait_id', or 'name'"))?;
                let slug = slugify(id);
                let before = profile.traits_and_perks.len();
                profile
                    .traits_and_perks
                    .retain(|t| t.id != id && t.id != slug && !t.name.eq_ignore_ascii_case(id));
                if profile.traits_and_perks.len() == before {
                    bail!("Trait '{id}' not found on '{cid}'");
                }
                (
                    format!("Removed trait '{id}' from {}", proj.baseline.name),
                    vec!["traits_and_perks".to_string()],
                    serde_json::json!({ "removed": true, "traits_and_perks": profile.traits_and_perks }),
                )
            }

            other => bail!(
                "Unknown manage_player_character action '{other}'. Expected: get_sheet, update_avatar, upsert_marker, remove_marker, upsert_outfit, set_active_outfit, remove_outfit, upsert_title, toggle_title, remove_title, adjust_stat_xp, upsert_job, adjust_job_xp, remove_job, upsert_proficiency, adjust_proficiency_xp, remove_proficiency, upsert_trait, remove_trait, upsert_persona, set_active_persona, reveal_persona, list_personas, remove_persona."
            ),
        };

        profile.updated_at_world_time = now;
        self.db.upsert_character_profile(&profile)?;
        let full_summary = if reason.is_empty() {
            summary
        } else {
            format!("{summary} — {reason}")
        };
        let ev = self.db.append_event(
            proj.current.current_location,
            vec![cid.clone()],
            full_summary.clone(),
            EventPayload::CharacterProfileUpdated {
                character_id: cid.clone(),
                fields_updated,
            },
        )?;
        if act == "update_avatar" {
            let _ = self.sync_apparel_discomfort(&cid, 0);
        }
        self.maybe_compile()?;
        let mut out = extra_payload;
        if let Some(obj) = out.as_object_mut() {
            obj.insert("event_seq".to_string(), serde_json::json!(ev.seq));
            obj.insert("summary".to_string(), serde_json::json!(full_summary));
            obj.insert("character_id".to_string(), serde_json::json!(cid));
        }
        Ok(out)
    }

    #[allow(clippy::type_complexity)]
    pub(crate) fn award_coupled_activity_xp(
        &self,
        cid: &str,
        skill_name: &str,
        explicit_stat: Option<&str>,
        skill_xp_gained: u64,
        ruleset: &RulesetProfile,
        source_event_seq: Option<i64>,
    ) -> Result<(Option<(String, u64)>, Vec<(String, u64)>)> {
        let proj = load_character_projection(&self.db, cid, None)?;
        let mut prof = self.get_character_profile(cid)?;
        let now_str = self.db.get_campaign_meta()?.clock.format_short();
        let mut changed = false;

        // 1. Governing Stat Training XP trickle (35% of skill XP)
        let gov_stat: Option<String> = explicit_stat
            .filter(|s| !s.trim().is_empty())
            .map(str::to_string)
            .or_else(|| {
                proj.current
                    .skills
                    .iter()
                    .find(|s| s.name.eq_ignore_ascii_case(skill_name))
                    .and_then(|s| s.governing_stat.clone())
                    .filter(|s| !s.trim().is_empty())
            })
            .or_else(|| {
                lookup_skill_definition(ruleset, skill_name).map(|d| d.governing_stat.clone())
            })
            .map(|raw_s| {
                crate::mechanics::find_character_stat(&proj.current.stats, &raw_s)
                    .map(|(k, _)| k.clone())
                    .unwrap_or(raw_s)
            });

        let mut stat_xp_out: Option<(String, u64)> = None;
        if let Some(ref st_name) = gov_stat {
            let st_xp = ((skill_xp_gained as f64) * 0.35).ceil().max(1.0) as u64;
            let entry = prof
                .stat_training
                .entry(st_name.clone())
                .or_insert_with(|| StatTrainingEntry {
                    stat: st_name.clone(),
                    current_xp: 0,
                    xp_to_next: crate::routines::stat_training_threshold_for_points(0),
                    cumulative_xp: 0,
                    points_gained_from_training: 0,
                    training_notes: String::new(),
                });
            entry.current_xp = entry.current_xp.saturating_add(st_xp);
            entry.cumulative_xp = entry.cumulative_xp.saturating_add(st_xp);
            let mut earned_pts: i64 = 0;
            while entry.current_xp >= entry.xp_to_next.max(1) {
                let need = entry.xp_to_next.max(1);
                entry.current_xp -= need;
                entry.points_gained_from_training += 1;
                earned_pts += 1;
                entry.xp_to_next = crate::routines::stat_training_threshold_for_points(
                    entry.points_gained_from_training,
                );
            }
            if earned_pts > 0 {
                if ruleset.auto_apply_stat_points {
                    let _ = self.modify_stat(
                        cid,
                        st_name,
                        Some(earned_pts),
                        None,
                        "Earned from sustained activity Stat Training XP",
                    );
                } else {
                    prof.unspent_stat_points += earned_pts;
                }
                let _ = self.emit_signal(crate::signals::EngineSignal {
                    id: String::new(),
                    dedup_key: format!("stat_pt_earned:{cid}:{st_name}:{}", entry.points_gained_from_training),
                    code: "STAT_POINT_EARNED".to_string(),
                    severity: "info".to_string(),
                    category: "progression".to_string(),
                    title: format!("{} — Earned +{earned_pts} Stat Point ({st_name} Training)", proj.baseline.name),
                    summary: if ruleset.auto_apply_stat_points {
                        format!("{}'s {st_name} increased by +{earned_pts} from sustained practice.", proj.baseline.name)
                    } else {
                        format!(
                            "{} completed {st_name} training threshold (+{earned_pts} unspent stat point(s), total {}).",
                            proj.baseline.name, prof.unspent_stat_points
                        )
                    },
                    entity_ids: vec![cid.to_string()],
                    location_id: proj.current.current_location.clone(),
                    suggested_actions: vec![],
                    visibility: "player".to_string(),
                    status: "active".to_string(),
                    source_event_seq,
                    created_at_world_time: now_str.clone(),
                    updated_at_world_time: now_str.clone(),
                });
            }
            stat_xp_out = Some((st_name.clone(), st_xp));
            changed = true;
        }

        // 2. Matching Active CharacterJob XP trickle (50% of skill XP)
        let mut job_xp_out: Vec<(String, u64)> = Vec::new();
        let sk_lower = skill_name.trim().to_lowercase();
        let gov_lower = gov_stat.as_deref().unwrap_or("").to_lowercase();
        let job_xp = ((skill_xp_gained as f64) * 0.50).ceil().max(1.0) as u64;
        for job in prof.jobs.iter_mut().filter(|j| j.active) {
            let matches_stat = !gov_lower.is_empty()
                && job
                    .governing_stats
                    .iter()
                    .any(|gs| gs.eq_ignore_ascii_case(&gov_lower));
            let matches_text = job.name.to_lowercase().contains(&sk_lower)
                || sk_lower.contains(&job.name.to_lowercase())
                || job.notes.to_lowercase().contains(&sk_lower)
                || job
                    .perks_and_features
                    .iter()
                    .any(|p| p.to_lowercase().contains(&sk_lower));
            if matches_stat || matches_text {
                let old_lvl = job.level;
                job.current_xp = job.current_xp.saturating_add(job_xp);
                job.cumulative_xp = job.cumulative_xp.saturating_add(job_xp);
                while job.current_xp >= job.xp_to_next.max(1) {
                    let need = job.xp_to_next.max(1);
                    job.current_xp -= need;
                    job.level += 1;
                    job.xp_to_next = ((need as f64) * 1.35).round().max(100.0) as u64;
                }
                if job.level > old_lvl {
                    let _ = self.emit_signal(crate::signals::EngineSignal {
                        id: String::new(),
                        dedup_key: format!("job_lvl_up:{cid}:{}:{}", job.job_id, job.level),
                        code: "JOB_LEVEL_UP".to_string(),
                        severity: "warning".to_string(),
                        category: "progression".to_string(),
                        title: format!(
                            "{} — Job '{}' Reached Level {}!",
                            proj.baseline.name, job.name, job.level
                        ),
                        summary: format!(
                            "{}'s '{}' advanced from Lv {} to Lv {}.",
                            proj.baseline.name, job.name, old_lvl, job.level
                        ),
                        entity_ids: vec![cid.to_string()],
                        location_id: proj.current.current_location.clone(),
                        suggested_actions: vec![],
                        visibility: "player".to_string(),
                        status: "active".to_string(),
                        source_event_seq,
                        created_at_world_time: now_str.clone(),
                        updated_at_world_time: now_str.clone(),
                    });
                }
                job_xp_out.push((job.name.clone(), job_xp));
                changed = true;
            }
        }

        if changed {
            prof.updated_at_world_time = now_str;
            self.db.upsert_character_profile(&prof)?;
        }
        Ok((stat_xp_out, job_xp_out))
    }

    pub fn upsert_persona_action(
        &self,
        character_id: Option<&str>,
        args: &serde_json::Value,
    ) -> Result<serde_json::Value> {
        let owner_id = self.resolve_primary_pc_id(character_id)?;
        let proj = load_character_projection(&self.db, &owner_id, None)?;
        let now = self.db.get_campaign_meta()?.clock.format_short();

        let raw_pid = args
            .get("persona_id")
            .or_else(|| args.get("id"))
            .or_else(|| args.get("display_name"))
            .or_else(|| args.get("name"))
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("upsert_persona requires 'persona_id' (or 'display_name')"))?;
        let pid = slugify(raw_pid);
        if pid == owner_id {
            bail!("persona_id '{pid}' cannot equal owner character_id '{owner_id}'");
        }
        if self.db.get_character_baseline(&pid)?.is_some() {
            bail!("persona_id '{pid}' collides with an existing physical character ID");
        }

        let mut persona = self
            .db
            .get_persona(&pid)?
            .unwrap_or_else(|| CharacterPersona {
                id: pid.clone(),
                owner_character_id: owner_id.clone(),
                display_name: args
                    .get("display_name")
                    .or_else(|| args.get("name"))
                    .and_then(|v| v.as_str())
                    .unwrap_or(raw_pid)
                    .trim()
                    .to_string(),
                cover_role: String::new(),
                active: false,
                status: "active".to_string(),
                known_linked_by: Vec::new(),
                outfit_id: None,
                cover_clock_id: None,
                public_summary: String::new(),
                gm_notes: String::new(),
                visibility: "gm_secret".to_string(),
                updated_at_world_time: now.clone(),
            });
        persona.owner_character_id = owner_id.clone();

        if let Some(s) = args
            .get("display_name")
            .or_else(|| args.get("name"))
            .and_then(|v| v.as_str())
        {
            if !s.trim().is_empty() {
                persona.display_name = s.trim().to_string();
            }
        }
        if let Some(s) = args
            .get("cover_role")
            .or_else(|| args.get("role"))
            .and_then(|v| v.as_str())
        {
            persona.cover_role = s.trim().to_string();
        }
        if let Some(s) = args.get("status").and_then(|v| v.as_str()) {
            if !s.trim().is_empty() {
                persona.status = s.trim().to_lowercase();
            }
        }
        if let Some(s) = args
            .get("public_summary")
            .or_else(|| args.get("description"))
            .and_then(|v| v.as_str())
        {
            persona.public_summary = s.trim().to_string();
        }
        if let Some(s) = args.get("gm_notes").and_then(|v| v.as_str()) {
            persona.gm_notes = s.trim().to_string();
        }
        if let Some(s) = args.get("visibility").and_then(|v| v.as_str()) {
            if !s.trim().is_empty() {
                persona.visibility = s.trim().to_lowercase();
            }
        }
        if let Some(v) = args.get("outfit_id") {
            persona.outfit_id = v
                .as_str()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
        }
        if let Some(v) = args.get("cover_clock_id") {
            persona.cover_clock_id = v.as_str().map(slugify).filter(|s| !s.is_empty());
        }
        if let Some(arr) = args.get("known_linked_by").and_then(|v| v.as_array()) {
            let mut linked = Vec::new();
            for item in arr {
                if let Some(s) = item.as_str() {
                    let obs = resolve_character_id(&self.db, s).unwrap_or_else(|_| slugify(s));
                    if !linked.contains(&obs) {
                        linked.push(obs);
                    }
                }
            }
            persona.known_linked_by = linked;
        }
        let want_active = args
            .get("active")
            .or_else(|| args.get("set_active"))
            .and_then(|v| v.as_bool());
        if let Some(a) = want_active {
            persona.active = a;
        }
        persona.updated_at_world_time = now.clone();
        self.db.upsert_persona(&persona)?;
        if want_active == Some(true) {
            self.db
                .set_active_persona(&owner_id, Some(&persona.id), &now)?;
            persona.active = true;
        }

        let summary = format!(
            "Upserted persona '{}' ({}) for {} [active={}, known_linked_by={}]",
            persona.display_name,
            persona.id,
            proj.baseline.name,
            persona.active,
            persona.known_linked_by.len()
        );
        let ev = self.db.append_event_causal(
            proj.current.current_location.clone(),
            vec![owner_id.clone(), persona.id.clone()],
            summary.clone(),
            EventPayload::CharacterProfileUpdated {
                character_id: owner_id.clone(),
                fields_updated: vec!["personas".to_string()],
            },
            EventCausalMeta {
                actor_id: Some(owner_id.clone()),
                causal_event_ids: vec![],
                visibility: persona.visibility.clone(),
            },
        )?;
        self.maybe_compile()?;
        Ok(serde_json::json!({
            "event_seq": ev.seq,
            "summary": summary,
            "character_id": owner_id,
            "persona": persona
        }))
    }

    pub fn set_active_persona_action(
        &self,
        character_id: Option<&str>,
        args: &serde_json::Value,
    ) -> Result<serde_json::Value> {
        let owner_id = self.resolve_primary_pc_id(character_id)?;
        let proj = load_character_projection(&self.db, &owner_id, None)?;
        let now = self.db.get_campaign_meta()?.clock.format_short();
        let raw_pid = args
            .get("persona_id")
            .or_else(|| args.get("id"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| {
                !s.is_empty()
                    && !s.eq_ignore_ascii_case("none")
                    && !s.eq_ignore_ascii_case("true_identity")
            });
        let chosen_pid = if let Some(raw) = raw_pid {
            let pid = slugify(raw);
            let p = self
                .db
                .get_persona(&pid)?
                .ok_or_else(|| anyhow!("Persona '{pid}' not found for '{owner_id}'"))?;
            if p.owner_character_id != owner_id {
                bail!(
                    "Persona '{pid}' belongs to '{}', not '{owner_id}'",
                    p.owner_character_id
                );
            }
            Some(pid)
        } else {
            None
        };

        let active = self
            .db
            .set_active_persona(&owner_id, chosen_pid.as_deref(), &now)?;
        let mut cascades = Vec::new();
        if args
            .get("switch_outfit")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
        {
            if let Some(ref p) = active {
                if let Some(ref oid) = p.outfit_id {
                    if self
                        .manage_player_character_action(
                            Some(&owner_id),
                            "set_active_outfit",
                            &serde_json::json!({ "id": oid }),
                        )
                        .is_ok()
                    {
                        cascades.push(format!("Switched active outfit to '{oid}'"));
                    }
                }
            }
        }
        let summary = match &active {
            Some(p) => format!(
                "{} is now presenting under persona '{}' ({})",
                proj.baseline.name, p.display_name, p.id
            ),
            None => format!(
                "{} returned to presenting as their true identity",
                proj.baseline.name
            ),
        };
        let ev = self.db.append_event_causal(
            proj.current.current_location.clone(),
            vec![owner_id.clone()],
            summary.clone(),
            EventPayload::CharacterProfileUpdated {
                character_id: owner_id.clone(),
                fields_updated: vec!["active_persona".to_string()],
            },
            EventCausalMeta {
                actor_id: Some(owner_id.clone()),
                causal_event_ids: vec![],
                visibility: "gm_secret".to_string(),
            },
        )?;
        self.maybe_compile()?;
        Ok(serde_json::json!({
            "event_seq": ev.seq,
            "summary": summary,
            "character_id": owner_id,
            "active_persona": active,
            "_cascades": cascades
        }))
    }

    pub fn reveal_persona_action(&self, args: &serde_json::Value) -> Result<serde_json::Value> {
        let raw_pid = args
            .get("persona_id")
            .or_else(|| args.get("id"))
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("reveal_persona requires 'persona_id'"))?;
        let raw_obs = args
            .get("observer_id")
            .or_else(|| args.get("target_id"))
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("reveal_persona requires 'observer_id'"))?;
        let pid = slugify(raw_pid);
        let mut persona = self
            .db
            .get_persona(&pid)?
            .ok_or_else(|| anyhow!("Persona '{pid}' not found"))?;
        let owner_id = persona.owner_character_id.clone();
        let obs_id = resolve_character_id(&self.db, raw_obs)?;
        let owner_proj = load_character_projection(&self.db, &owner_id, None)?;
        let obs_proj = load_character_projection(&self.db, &obs_id, None)?;
        let now = self.db.get_campaign_meta()?.clock.format_short();
        let reason = args
            .get("reason")
            .or_else(|| args.get("notes"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();

        let newly_revealed = !persona.known_linked_by.contains(&obs_id);
        if newly_revealed {
            persona.known_linked_by.push(obs_id.clone());
        }
        if args
            .get("mark_compromised")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
        {
            persona.status = "compromised".to_string();
        }
        persona.updated_at_world_time = now.clone();
        self.db.upsert_persona(&persona)?;

        // Gather both sets of directed bonds from observer so GM sees the exact dual-identity collision!
        let obs_rels = self.db.list_relations_for_entity(&obs_id)?;
        let persona_bonds: Vec<serde_json::Value> = obs_rels
            .iter()
            .filter(|r| r.source_id == obs_id && r.target_id == persona.id)
            .map(|r| {
                serde_json::json!({
                    "relation_type": r.relation_type,
                    "strength": r.strength,
                    "bond_stage": if r.dimensions.is_empty() { String::new() } else { r.dimensions.compute_bond_stage() },
                    "dimensions": r.dimensions.format_compact(),
                    "notes": r.notes
                })
            })
            .collect();
        let true_id_bonds: Vec<serde_json::Value> = obs_rels
            .iter()
            .filter(|r| r.source_id == obs_id && r.target_id == owner_id)
            .map(|r| {
                serde_json::json!({
                    "relation_type": r.relation_type,
                    "strength": r.strength,
                    "bond_stage": if r.dimensions.is_empty() { String::new() } else { r.dimensions.compute_bond_stage() },
                    "dimensions": r.dimensions.format_compact(),
                    "notes": r.notes
                })
            })
            .collect();
        let dual_collision = !persona_bonds.is_empty() && !true_id_bonds.is_empty();

        // Sync epistemic knowledge claim
        let claim_id = format!("persona-link-{}-to-{}", persona.id, owner_id);
        let stance = args
            .get("stance")
            .and_then(|v| v.as_str())
            .unwrap_or("observed")
            .to_string();
        let claim = crate::autonomy::KnowledgeClaim {
            id: claim_id.clone(),
            subject: owner_id.clone(),
            claim: format!(
                "'{}' ({}) is a cover persona of {} ({}).",
                persona.display_name, persona.id, owner_proj.baseline.name, owner_id
            ),
            truth_status: "true".to_string(),
            visibility: "gm_secret".to_string(),
            origin_source: if reason.is_empty() {
                "direct_revelation".to_string()
            } else {
                reason.clone()
            },
            source_event_id: None,
            superseded_by_id: None,
            tags: vec!["persona".to_string(), "identity_reveal".to_string()],
            related_ids: vec![owner_id.clone(), persona.id.clone(), obs_id.clone()],
            created_at_world_time: now.clone(),
            updated_at_world_time: now.clone(),
        };
        let belief = crate::autonomy::ActorBelief {
            claim_id: claim_id.clone(),
            actor_id: obs_id.clone(),
            stance,
            confidence: args
                .get("confidence")
                .and_then(|v| v.as_u64())
                .unwrap_or(95)
                .min(100) as u8,
            perceived_claim: String::new(),
            source: if reason.is_empty() {
                "direct_revelation".to_string()
            } else {
                reason.clone()
            },
            source_trustworthy: Some(true),
            concealing: false,
            outdated: false,
            learned_at_world_time: now.clone(),
            notes: reason.clone(),
        };
        let _ = self.record_knowledge(claim, vec![belief], None, vec![]);

        let summary = format!(
            "Persona revealed: {} learned that '{}' ({}) is {} ({}){}{}",
            obs_proj.baseline.name,
            persona.display_name,
            persona.id,
            owner_proj.baseline.name,
            owner_id,
            if dual_collision {
                " [DUAL-ATTACHMENT COLLISION]"
            } else {
                ""
            },
            if reason.is_empty() {
                String::new()
            } else {
                format!(" — {reason}")
            }
        );
        let ev = self.db.append_event_causal(
            obs_proj.current.current_location.clone(),
            vec![owner_id.clone(), persona.id.clone(), obs_id.clone()],
            summary.clone(),
            EventPayload::NarrativeEvent {
                title: format!("Persona Exposed to {}", obs_proj.baseline.name),
                details: summary.clone(),
                tags: vec!["persona_exposed".to_string(), persona.id.clone()],
            },
            EventCausalMeta {
                actor_id: Some(obs_id.clone()),
                causal_event_ids: vec![],
                visibility: "gm_secret".to_string(),
            },
        )?;

        if newly_revealed {
            let _ = self.emit_signal(crate::signals::EngineSignal {
                id: format!("persona-exposed-{}-{}-{}", persona.id, obs_id, ev.seq),
                dedup_key: format!("persona_exposed:{}:{}", persona.id, obs_id),
                category: "narrative".to_string(),
                severity: "warning".to_string(),
                code: "PERSONA_EXPOSED".to_string(),
                title: format!(
                    "Persona Revealed: {} knows '{}' == {}",
                    obs_proj.baseline.name, persona.display_name, owner_proj.baseline.name
                ),
                summary: format!(
                    "{} now knows '{}' ({}) and {} ({}) are the same person. {} Persona bonds: {} | True-identity bonds: {}. Reconcile emotional shock via adjust_bond / adjust_character_emotion.",
                    obs_proj.baseline.name,
                    persona.display_name,
                    persona.id,
                    owner_proj.baseline.name,
                    owner_id,
                    if dual_collision {
                        "DUAL-ATTACHMENT COLLISION — they held separate feelings for BOTH identities!"
                    } else {
                        "Single-side revelation."
                    },
                    persona_bonds.len(),
                    true_id_bonds.len()
                ),
                entity_ids: vec![owner_id.clone(), obs_id.clone(), persona.id.clone()],
                location_id: obs_proj.current.current_location.clone(),
                source_event_seq: Some(ev.seq),
                created_at_world_time: now.clone(),
                updated_at_world_time: now,
                status: "active".to_string(),
                visibility: "gm_secret".to_string(),
                suggested_actions: vec![],
            });
        }
        self.maybe_compile()?;
        Ok(serde_json::json!({
            "event_seq": ev.seq,
            "summary": summary,
            "newly_revealed": newly_revealed,
            "dual_attachment_collision": dual_collision,
            "persona": persona,
            "observer_id": obs_id,
            "observer_persona_bonds": persona_bonds,
            "observer_true_identity_bonds": true_id_bonds,
            "knowledge_claim_id": claim_id
        }))
    }

    pub fn list_personas_action(
        &self,
        character_id: Option<&str>,
        args: &serde_json::Value,
    ) -> Result<serde_json::Value> {
        let list_all = args.get("all").and_then(|v| v.as_bool()).unwrap_or(false);
        let owner_opt = if list_all {
            None
        } else {
            Some(self.resolve_primary_pc_id(character_id)?)
        };
        let personas = self.db.list_personas(owner_opt.as_deref())?;
        Ok(serde_json::json!({
            "count": personas.len(),
            "owner_character_id": owner_opt,
            "personas": personas
        }))
    }

    pub fn remove_persona_action(&self, args: &serde_json::Value) -> Result<serde_json::Value> {
        let raw_pid = args
            .get("persona_id")
            .or_else(|| args.get("id"))
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("remove_persona requires 'persona_id'"))?;
        let pid = slugify(raw_pid);
        let deleted = self.db.delete_persona(&pid)?;
        self.maybe_compile()?;
        Ok(serde_json::json!({
            "persona_id": pid,
            "deleted": deleted
        }))
    }
}
