//! `engine::knowledge` — moved verbatim from the former `engine.rs` monolith.
use super::*;

impl CampaignEngine {
    /// Records a world/rumor knowledge claim and per-actor epistemic beliefs (supports partial observation,
    /// confidence scores, concealment, disbelief, and superseding outdated claims).
    pub fn record_knowledge(
        &self,
        mut claim: KnowledgeClaim,
        mut beliefs: Vec<ActorBelief>,
        supersedes_claim_id: Option<String>,
        causal_event_ids: Vec<i64>,
    ) -> Result<(KnowledgeRecordView, WorldEvent)> {
        if claim.claim.trim().is_empty() {
            bail!("Knowledge `claim` text cannot be empty");
        }
        let now = self.db.get_campaign_meta()?.clock.format_short();
        claim.id = if claim.id.trim().is_empty() {
            slugify(&format!(
                "{}-{}",
                claim.subject,
                &claim.claim[..claim.claim.len().min(48)]
            ))
        } else {
            slugify(&claim.id)
        };
        if let Some(existing) = self.db.get_knowledge_claim(&claim.id)? {
            claim.created_at_world_time = existing.created_at_world_time;
        } else {
            claim.created_at_world_time = now.clone();
        }
        claim.updated_at_world_time = now.clone();
        self.db.upsert_knowledge_claim(&claim)?;

        // Mark superseded claim so actors holding only the older claim automatically get flagged outdated!
        if let Some(old_id) = supersedes_claim_id.filter(|s| !s.trim().is_empty()) {
            let old_slug = slugify(&old_id);
            if let Some(mut old_claim) = self.db.get_knowledge_claim(&old_slug)? {
                old_claim.superseded_by_id = Some(claim.id.clone());
                old_claim.updated_at_world_time = now.clone();
                self.db.upsert_knowledge_claim(&old_claim)?;
            }
        }

        let mut actors_updated = Vec::new();
        for b in &mut beliefs {
            b.claim_id = claim.id.clone();
            b.actor_id = resolve_character_id(&self.db, &b.actor_id)
                .unwrap_or_else(|_| slugify(&b.actor_id));
            b.confidence = b.confidence.min(100);
            if b.learned_at_world_time.trim().is_empty() {
                b.learned_at_world_time = now.clone();
            }
            if b.stance.eq_ignore_ascii_case("concealing") {
                b.concealing = true;
            }
            self.db.upsert_actor_belief(b)?;
            actors_updated.push(b.actor_id.clone());
        }

        let mut affected = vec![claim.id.clone(), slugify(&claim.subject)];
        affected.extend(actors_updated.clone());
        let ev = self.db.append_event_causal(
            None,
            affected,
            format!(
                "Knowledge recorded [{} | {}]: '{}' (known/updated for: {})",
                claim.subject,
                claim.truth_status,
                claim.claim,
                if actors_updated.is_empty() {
                    "none yet".to_string()
                } else {
                    actors_updated.join(", ")
                }
            ),
            EventPayload::KnowledgeRecorded {
                claim_id: claim.id.clone(),
                subject: claim.subject.clone(),
                truth_status: claim.truth_status.clone(),
                actors_updated,
            },
            EventCausalMeta {
                actor_id: None,
                causal_event_ids,
                visibility: claim.visibility.clone(),
            },
        )?;

        let all_beliefs = self.db.list_beliefs_for_claim(&claim.id)?;
        self.maybe_compile()?;
        Ok((
            KnowledgeRecordView {
                claim,
                beliefs: all_beliefs,
            },
            ev,
        ))
    }

    /// Propagates a knowledge claim from a source actor (or rumor mill) to target actors with optional
    /// confidence decay, perceived distortion, and deception tracking. Enforces epistemic honesty!
    #[allow(clippy::too_many_arguments)]
    pub fn propagate_knowledge(
        &self,
        claim_id: &str,
        from_actor_id: Option<String>,
        to_actor_ids: Vec<String>,
        stance: Option<String>,
        confidence_decay: u8,
        distorted_claim: Option<String>,
        deceptive: bool,
        notes: &str,
    ) -> Result<(Vec<ActorBelief>, WorldEvent)> {
        let cid = slugify(claim_id);
        let claim = self
            .db
            .get_knowledge_claim(&cid)?
            .ok_or_else(|| anyhow!("Knowledge claim '{cid}' not found"))?;
        if to_actor_ids.is_empty() {
            bail!("'to_actor_ids' must contain at least one recipient");
        }
        let now = self.db.get_campaign_meta()?.clock.format_short();

        let (resolved_from, base_conf, base_text) = match from_actor_id
            .filter(|s| !s.trim().is_empty())
        {
            Some(raw_from) => {
                let fid = resolve_character_id(&self.db, &raw_from)
                    .unwrap_or_else(|_| slugify(&raw_from));
                if !deceptive {
                    let Some(src_belief) = self.db.get_actor_belief(&cid, &fid)? else {
                        bail!(
                            "Epistemic guard: actor '{fid}' does not hold claim '{cid}' and cannot truthfully propagate it (set deceptive=true if fabricating)."
                        );
                    };
                    let txt = if src_belief.perceived_claim.is_empty() {
                        claim.claim.clone()
                    } else {
                        src_belief.perceived_claim
                    };
                    (Some(fid), src_belief.confidence, txt)
                } else {
                    (Some(fid), 75u8, claim.claim.clone())
                }
            }
            None => (None, 65u8, claim.claim.clone()),
        };

        let new_conf = base_conf.saturating_sub(confidence_decay).max(5);
        let target_stance = stance.unwrap_or_else(|| {
            if deceptive {
                "misinformed".to_string()
            } else if resolved_from.is_some() {
                "testimony".to_string()
            } else {
                "rumor".to_string()
            }
        });
        let perceived = distorted_claim
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(base_text);

        let mut created = Vec::new();
        let mut resolved_targets = Vec::new();
        for raw_to in to_actor_ids {
            let tid = resolve_character_id(&self.db, &raw_to).unwrap_or_else(|_| slugify(&raw_to));
            let belief = ActorBelief {
                claim_id: cid.clone(),
                actor_id: tid.clone(),
                stance: target_stance.clone(),
                confidence: new_conf,
                perceived_claim: perceived.clone(),
                source: resolved_from
                    .clone()
                    .unwrap_or_else(|| "local-rumor".to_string()),
                source_trustworthy: Some(!deceptive),
                concealing: false,
                outdated: claim.superseded_by_id.is_some(),
                learned_at_world_time: now.clone(),
                notes: notes.to_string(),
            };
            self.db.upsert_actor_belief(&belief)?;
            resolved_targets.push(tid);
            created.push(belief);
        }

        let mut affected = vec![cid.clone()];
        if let Some(ref f) = resolved_from {
            affected.push(f.clone());
        }
        affected.extend(resolved_targets.clone());
        let ev = self.db.append_event_causal(
            None,
            affected,
            format!(
                "Knowledge '{}' propagated from {} -> {} [stance: {}, conf: {}%{}]",
                cid,
                resolved_from.as_deref().unwrap_or("rumor-mill"),
                resolved_targets.join(", "),
                target_stance,
                new_conf,
                if deceptive { ", DECEPTIVE" } else { "" }
            ),
            EventPayload::KnowledgePropagated {
                claim_id: cid,
                from_actor_id: resolved_from.clone(),
                to_actor_ids: resolved_targets,
                deceptive,
                notes: notes.to_string(),
            },
            EventCausalMeta {
                actor_id: resolved_from,
                causal_event_ids: claim.source_event_id.into_iter().collect(),
                visibility: claim.visibility,
            },
        )?;
        self.maybe_compile()?;
        Ok((created, ev))
    }

    pub fn search_knowledge(
        &self,
        filter: &KnowledgeSearchFilter,
    ) -> Result<Vec<KnowledgeRecordView>> {
        let base_claims = if let Some(q) = filter.query.as_deref().filter(|s| !s.trim().is_empty())
        {
            self.db
                .search_knowledge_claims_fts(q, filter.limit.unwrap_or(50))?
        } else {
            self.db.list_knowledge_claims()?
        };

        let actor_filter = filter
            .actor_id
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(|s| resolve_character_id(&self.db, s).unwrap_or_else(|_| slugify(s)));
        let not_known_filter = filter
            .not_known_by
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(|s| resolve_character_id(&self.db, s).unwrap_or_else(|_| slugify(s)));
        let include_outdated = filter.include_outdated.unwrap_or(true);

        let mut results = Vec::new();
        for claim in base_claims {
            if !include_outdated && claim.superseded_by_id.is_some() {
                continue;
            }
            if let Some(subj) = filter.subject.as_deref().filter(|s| !s.trim().is_empty()) {
                let sl = subj.to_lowercase();
                if !claim.subject.to_lowercase().contains(&sl)
                    && slugify(&claim.subject) != slugify(subj)
                {
                    continue;
                }
            }
            if let Some(ts) = filter
                .truth_status
                .as_deref()
                .filter(|s| !s.trim().is_empty())
            {
                if !claim.truth_status.eq_ignore_ascii_case(ts) {
                    continue;
                }
            }
            if let Some(vis) = filter
                .visibility
                .as_deref()
                .filter(|s| !s.trim().is_empty())
            {
                if !claim.visibility.eq_ignore_ascii_case(vis) {
                    continue;
                }
            }

            let mut beliefs = self.db.list_beliefs_for_claim(&claim.id)?;
            for b in &mut beliefs {
                if claim.superseded_by_id.is_some() {
                    b.outdated = true;
                }
            }

            if let Some(ref nkb) = not_known_filter {
                if beliefs.iter().any(|b| &b.actor_id == nkb) {
                    continue;
                }
            }
            if let Some(ref aid) = actor_filter {
                beliefs.retain(|b| &b.actor_id == aid);
                if beliefs.is_empty() {
                    continue;
                }
            }
            if let Some(st) = filter.stance.as_deref().filter(|s| !s.trim().is_empty()) {
                beliefs.retain(|b| b.stance.eq_ignore_ascii_case(st));
                if beliefs.is_empty() {
                    continue;
                }
            }
            if let Some(min_c) = filter.min_confidence {
                beliefs.retain(|b| b.confidence >= min_c);
                if beliefs.is_empty() {
                    continue;
                }
            }

            results.push(KnowledgeRecordView { claim, beliefs });
            if let Some(lim) = filter.limit {
                if results.len() >= lim {
                    break;
                }
            }
        }
        Ok(results)
    }

    pub fn upsert_faction(
        &self,
        faction: FactionRecord,
        notes: &str,
    ) -> Result<(FactionRecord, WorldEvent)> {
        if faction.name.trim().is_empty() {
            bail!("Faction name cannot be empty");
        }
        let mut f = faction.normalize();
        let now = self.db.get_campaign_meta()?.clock.format_short();
        let action = if let Some(existing) = self.db.get_faction(&f.id)? {
            f.created_at_world_time = existing.created_at_world_time;
            "updated"
        } else {
            f.created_at_world_time = now.clone();
            "created"
        };
        f.updated_at_world_time = now;
        self.db.upsert_faction(&f)?;

        let mut affected = vec![f.id.clone()];
        if let Some(ref l) = f.leader_id {
            affected.push(l.clone());
        }
        for m in &f.members {
            affected.push(m.character_id.clone());
        }
        let ev = self.db.append_event(
            f.territory.first().cloned(),
            affected,
            format!(
                "Faction '{}' [{} | {} members | tier: {}] {action}{}",
                f.name,
                f.faction_type,
                f.members.len(),
                f.capacity_tier,
                if notes.is_empty() {
                    String::new()
                } else {
                    format!(" — {notes}")
                }
            ),
            EventPayload::FactionRecorded {
                faction_id: f.id.clone(),
                name: f.name.clone(),
                action: action.to_string(),
                notes: notes.to_string(),
            },
        )?;
        self.maybe_compile()?;
        Ok((f, ev))
    }

    pub fn get_faction(&self, faction_id: &str) -> Result<FactionRecord> {
        let id = slugify(faction_id);
        self.db
            .get_faction(&id)?
            .ok_or_else(|| anyhow!("Faction '{id}' not found"))
    }

    pub fn list_factions(&self) -> Result<Vec<FactionRecord>> {
        self.db.list_factions()
    }

    pub fn add_faction_member(
        &self,
        faction_id: &str,
        mut member: FactionMember,
    ) -> Result<(FactionRecord, WorldEvent)> {
        let mut f = self.get_faction(faction_id)?;
        member.character_id = resolve_character_id(&self.db, &member.character_id)
            .unwrap_or_else(|_| slugify(&member.character_id));
        let cid = member.character_id.clone();
        if let Some(ex) = f.members.iter_mut().find(|m| m.character_id == cid) {
            *ex = member;
        } else {
            f.members.push(member);
        }
        self.upsert_faction(f, &format!("Added/updated member '{cid}'"))
    }

    pub fn remove_faction_member(
        &self,
        faction_id: &str,
        character_id: &str,
        reason: &str,
    ) -> Result<(FactionRecord, WorldEvent)> {
        let mut f = self.get_faction(faction_id)?;
        let cid =
            resolve_character_id(&self.db, character_id).unwrap_or_else(|_| slugify(character_id));
        let before = f.members.len();
        f.members.retain(|m| m.character_id != cid);
        if f.members.len() == before {
            bail!("Character '{cid}' is not a member of faction '{}'", f.id);
        }
        if f.leader_id.as_deref() == Some(cid.as_str()) {
            f.leader_id = None;
        }
        self.upsert_faction(
            f,
            &format!(
                "Removed member '{cid}'{}",
                if reason.is_empty() {
                    String::new()
                } else {
                    format!(" ({reason})")
                }
            ),
        )
    }

    pub fn modify_faction_resource(
        &self,
        faction_id: &str,
        resource: &str,
        delta: i64,
        allow_debt: bool,
        reason: &str,
    ) -> Result<(FactionRecord, WorldEvent)> {
        let mut f = self.get_faction(faction_id)?;
        let cur = f.resources.get(resource).copied().unwrap_or(0);
        let next = cur + delta;
        if next < 0 && !allow_debt {
            bail!(
                "Insufficient faction resource '{}' for '{}': has {cur}, attempted delta {delta} (set allow_debt=true to incur debt)",
                resource,
                f.name
            );
        }
        f.resources.insert(resource.to_string(), next);
        self.upsert_faction(
            f,
            &format!(
                "Resource '{resource}': {cur} -> {next} ({delta:+}){}",
                if reason.is_empty() {
                    String::new()
                } else {
                    format!(" — {reason}")
                }
            ),
        )
    }

    /// Promotes a faction currently stored as a `LoreEntry` into the dedicated `factions` register.
    pub fn promote_lore_to_faction(
        &self,
        lore_id: &str,
        faction_type: Option<String>,
        capacity_tier: Option<String>,
        remove_old_lore: bool,
    ) -> Result<(FactionRecord, WorldEvent)> {
        let lid = slugify(lore_id);
        let lore = self
            .db
            .get_lore(&lid)?
            .ok_or_else(|| anyhow!("Lore entry '{lid}' not found"))?;
        let f = FactionRecord {
            id: lore.id.clone(),
            name: lore.title.clone(),
            faction_type: faction_type.unwrap_or_else(|| "faction".to_string()),
            origins: lore.summary.clone(),
            leadership_model: String::new(),
            ideology: String::new(),
            established_territory: vec![],
            institutional_structure: String::new(),
            capacity_tier: capacity_tier.unwrap_or_else(|| "local".to_string()),
            leader_id: None,
            members: vec![],
            territory: vec![],
            resources: std::collections::BTreeMap::new(),
            reputation: std::collections::BTreeMap::new(),
            objectives: vec![],
            internal_conflicts: vec![],
            morale: 60,
            active_schemes: vec![],
            tags: lore.tags.clone(),
            notes: lore.body.clone(),
            created_at_world_time: lore.created_at_world_time,
            updated_at_world_time: String::new(),
        };
        let res = self.upsert_faction(f, &format!("Promoted from lore entry '{lid}'"))?;
        if remove_old_lore {
            let _ = self.db.delete_lore(&lid)?;
            self.maybe_compile()?;
            let _ = prune_orphaned_docs(&self.db, &self.docs_dir())?;
        }
        Ok(res)
    }
}
