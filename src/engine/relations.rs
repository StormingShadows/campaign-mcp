//! `engine::relations` — moved verbatim from the former `engine.rs` monolith.
use super::*;

impl CampaignEngine {
    pub fn upsert_relation(&self, mut rel: GraphRelation) -> Result<WorldEvent> {
        let (sid, skind) = resolve_social_entity_id(&self.db, &rel.source_id);
        let (tid, tkind) = resolve_social_entity_id(&self.db, &rel.target_id);
        rel.source_id = sid;
        rel.target_id = tid;
        if skind == "persona" || rel.source_kind.trim().is_empty() || rel.source_kind == "entity" {
            rel.source_kind = skind.to_string();
        }
        if tkind == "persona" || rel.target_kind.trim().is_empty() || rel.target_kind == "entity" {
            rel.target_kind = tkind.to_string();
        }
        let meta = self.db.get_campaign_meta()?;
        rel.updated_at_world_time = meta.clock.format_short();
        self.db.upsert_relation(&rel)?;

        let summary = format!(
            "Relation: {} --[{}]--> {}{}",
            rel.source_id,
            rel.relation_type,
            rel.target_id,
            if rel.notes.is_empty() {
                String::new()
            } else {
                format!(" ({})", rel.notes)
            }
        );
        let rel_vis = rel.visibility.clone();
        let ev = self.db.append_event_causal(
            None,
            vec![rel.source_id.clone(), rel.target_id.clone()],
            summary,
            EventPayload::RelationUpserted { relation: rel },
            EventCausalMeta {
                actor_id: None,
                causal_event_ids: vec![],
                visibility: rel_vis,
            },
        )?;
        self.maybe_compile()?;
        Ok(ev)
    }

    pub fn remove_relation(
        &self,
        source_id: &str,
        relation_type: &str,
        target_id: &str,
        reason: &str,
    ) -> Result<WorldEvent> {
        let s = slugify(source_id);
        let t = slugify(target_id);
        self.db.delete_relation(&s, relation_type, &t)?;
        let ev = self.db.append_event(
            None,
            vec![s.clone(), t.clone()],
            format!("Relation ended: {s} --[{relation_type}]--> {t} ({reason})"),
            EventPayload::RelationRemoved {
                source_id: s,
                relation_type: relation_type.to_string(),
                target_id: t,
                reason: reason.to_string(),
            },
        )?;
        self.maybe_compile()?;
        Ok(ev)
    }
}
