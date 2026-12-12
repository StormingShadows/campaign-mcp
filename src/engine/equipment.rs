//! `engine::equipment` — moved verbatim from the former `engine.rs` monolith.
use super::*;

impl CampaignEngine {
    pub fn add_item(
        &self,
        character_id: &str,
        mut item: Item,
        reason: &str,
    ) -> Result<(CharacterProjection, WorldEvent)> {
        let cid = resolve_character_id(&self.db, character_id)?;
        let proj = load_character_projection(&self.db, &cid, None)?;
        // Canonicalize any garment measurement keys
        if !item.garment_measurements.is_empty() {
            let mut norm = std::collections::BTreeMap::new();
            for (k, v) in item.garment_measurements {
                let nk = crate::autonomy::normalize_measurement_key(&k);
                if !nk.is_empty() && !v.trim().is_empty() {
                    norm.insert(nk, v.trim().to_string());
                }
            }
            item.garment_measurements = norm;
        }
        // Normalize explicit tags and auto-infer primary category tags when acquiring a new item
        item.tags = crate::models::normalize_item_tags(&item.tags);
        if item.quantity > 0 && !crate::models::has_primary_item_category_tag(&item.tags) {
            let inferred = crate::models::infer_item_tags(
                &item.name,
                item.slot.as_deref(),
                None,
                &item.description,
                !item.garment_measurements.is_empty(),
            );
            for t in inferred {
                if !item.tags.iter().any(|e| e == &t) {
                    item.tags.push(t);
                }
            }
        }
        // Hard guard: refuse equipping a garment whose dimensions are too small for the character's current body
        if item.equipped && !item.garment_measurements.is_empty() {
            if let Ok(Some(prof)) = self.db.get_character_profile(&cid) {
                if let Some(rep) = crate::autonomy::evaluate_garment_fit(&item, &prof.avatar) {
                    if !rep.can_equip {
                        bail!(
                            "Cannot equip '{}' on {} — garment is too small to fit: {}. Acquire it unequipped (`equipped: false`) or tailor its dimensions first.",
                            item.name,
                            proj.baseline.name,
                            rep.blocking_reasons.join("; ")
                        );
                    }
                }
            }
        }
        let summary = format!(
            "{} {} {} x{}{}",
            proj.baseline.name,
            if item.quantity == 0 {
                "updated/tailored"
            } else {
                "acquired"
            },
            item.name,
            if item.quantity == 0 { 1 } else { item.quantity },
            if reason.is_empty() {
                String::new()
            } else {
                format!(" — {reason}")
            }
        );
        let sync_item = item.clone();
        let ev = self.db.append_event(
            proj.current.current_location.clone(),
            vec![cid.clone()],
            summary,
            EventPayload::ItemAcquired {
                character_id: cid.clone(),
                item,
            },
        )?;
        // Mirror garment sizing/cut/taper/tags onto any matching CatalogItem held by this character
        if !sync_item.garment_measurements.is_empty()
            || !sync_item.garment_cut.is_empty()
            || !sync_item.garment_taper.is_empty()
            || !sync_item.tags.is_empty()
        {
            if let Ok(cat_items) = self.db.list_catalog_items() {
                for mut ci in cat_items {
                    if ci.current_holder_id.as_deref() == Some(cid.as_str())
                        && ci.name.eq_ignore_ascii_case(&sync_item.name)
                    {
                        if !sync_item.garment_measurements.is_empty() {
                            ci.garment_measurements = sync_item.garment_measurements.clone();
                        }
                        if !sync_item.garment_cut.is_empty() {
                            ci.garment_cut = sync_item.garment_cut.clone();
                        }
                        if !sync_item.garment_taper.is_empty() {
                            ci.garment_taper = sync_item.garment_taper.clone();
                        }
                        if sync_item.slot.is_some() {
                            ci.slot = sync_item.slot.clone();
                        }
                        if !sync_item.tags.is_empty() {
                            for t in &sync_item.tags {
                                if !ci.tags.iter().any(|e| e.eq_ignore_ascii_case(t)) {
                                    ci.tags.push(t.clone());
                                }
                            }
                            ci.tags = crate::models::normalize_item_tags(&ci.tags);
                        }
                        let _ = self.db.upsert_catalog_item(&ci);
                    }
                }
            }
        }
        let _ = self.sync_apparel_discomfort(&cid, 0);
        self.maybe_compile()?;
        Ok((load_character_projection(&self.db, &cid, None)?, ev))
    }

    pub fn remove_item(
        &self,
        character_id: &str,
        item_name: &str,
        quantity: i64,
        reason: &str,
    ) -> Result<(CharacterProjection, WorldEvent)> {
        if quantity < 1 {
            bail!(
                "Remove quantity must be a positive integer (got {quantity}); \
                 negative or zero quantities would duplicate items"
            );
        }
        let cid = resolve_character_id(&self.db, character_id)?;
        let proj = load_character_projection(&self.db, &cid, None)?;
        let summary = format!(
            "{} lost/used {} x{}{}",
            proj.baseline.name,
            item_name,
            quantity,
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
            EventPayload::ItemRemoved {
                character_id: cid.clone(),
                item_name: item_name.to_string(),
                quantity,
                reason: reason.to_string(),
            },
        )?;
        self.maybe_compile()?;
        Ok((load_character_projection(&self.db, &cid, None)?, ev))
    }

    pub fn equip_item(
        &self,
        character_id: &str,
        item_name: &str,
        slot: Option<String>,
        equipped: bool,
    ) -> Result<(CharacterProjection, WorldEvent)> {
        let cid = resolve_character_id(&self.db, character_id)?;
        let proj = load_character_projection(&self.db, &cid, None)?;
        if equipped {
            if let Some(existing) = proj
                .current
                .equipment
                .iter()
                .find(|i| i.name.eq_ignore_ascii_case(item_name))
            {
                if !existing.garment_measurements.is_empty() {
                    if let Ok(Some(prof)) = self.db.get_character_profile(&cid) {
                        if let Some(rep) =
                            crate::autonomy::evaluate_garment_fit(existing, &prof.avatar)
                        {
                            if !rep.can_equip {
                                bail!(
                                    "Cannot equip '{}' on {} — garment is too small to fit: {}. It must be tailored/altered or replaced before it can be worn.",
                                    existing.name,
                                    proj.baseline.name,
                                    rep.blocking_reasons.join("; ")
                                );
                            }
                        }
                    }
                }
            }
        }
        let verb = if equipped { "equipped" } else { "unequipped" };
        let summary = format!("{} {} '{}'", proj.baseline.name, verb, item_name);
        let ev = self.db.append_event(
            proj.current.current_location.clone(),
            vec![cid.clone()],
            summary,
            EventPayload::ItemEquipped {
                character_id: cid.clone(),
                item_name: item_name.to_string(),
                slot,
                equipped,
            },
        )?;
        let _ = self.sync_apparel_discomfort(&cid, 0);
        self.maybe_compile()?;
        Ok((load_character_projection(&self.db, &cid, None)?, ev))
    }

    /// Adds, removes, or replaces tags on an existing item in a character's inventory and mirrors to any matching held CatalogItem.
    pub fn update_item_tags(
        &self,
        character_id: &str,
        item_name: &str,
        add_tags: Vec<String>,
        remove_tags: Vec<String>,
        replace_tags: Option<Vec<String>>,
        reason: &str,
    ) -> Result<(CharacterProjection, WorldEvent)> {
        let cid = resolve_character_id(&self.db, character_id)?;
        let proj = load_character_projection(&self.db, &cid, None)?;
        let matched = proj
            .current
            .equipment
            .iter()
            .find(|i| i.name.eq_ignore_ascii_case(item_name))
            .ok_or_else(|| {
                anyhow!(
                    "Item '{}' not found in {}'s inventory.",
                    item_name,
                    proj.baseline.name
                )
            })?;
        let canonical_name = matched.name.clone();
        let add_norm = crate::models::normalize_item_tags(&add_tags);
        let rem_norm = crate::models::normalize_item_tags(&remove_tags);
        let rep_norm = replace_tags.map(|v| crate::models::normalize_item_tags(&v));

        let mut detail_parts = Vec::new();
        if let Some(ref rep) = rep_norm {
            detail_parts.push(format!("set=[{}]", rep.join(", ")));
        }
        if !add_norm.is_empty() {
            detail_parts.push(format!("+{}", add_norm.join(", +")));
        }
        if !rem_norm.is_empty() {
            detail_parts.push(format!("-{}", rem_norm.join(", -")));
        }
        let summary = format!(
            "{} updated tags on '{}' ({}){}",
            proj.baseline.name,
            canonical_name,
            detail_parts.join(" "),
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
            EventPayload::ItemTagsUpdated {
                character_id: cid.clone(),
                item_name: canonical_name.clone(),
                add_tags: add_norm,
                remove_tags: rem_norm,
                replace_tags: rep_norm,
                reason: reason.to_string(),
            },
        )?;
        let updated_proj = load_character_projection(&self.db, &cid, None)?;
        if let Some(updated_item) = updated_proj
            .current
            .equipment
            .iter()
            .find(|i| i.name.eq_ignore_ascii_case(&canonical_name))
        {
            if let Ok(cat_items) = self.db.list_catalog_items() {
                for mut ci in cat_items {
                    if ci.current_holder_id.as_deref() == Some(cid.as_str())
                        && ci.name.eq_ignore_ascii_case(&canonical_name)
                    {
                        ci.tags = updated_item.tags.clone();
                        let _ = self.db.upsert_catalog_item(&ci);
                    }
                }
            }
        }
        self.maybe_compile()?;
        Ok((updated_proj, ev))
    }

    /// Deterministically normalizes existing tags and infers missing primary category tags across a character's inventory.
    pub fn auto_tag_character_inventory(
        &self,
        character_id: &str,
        reason: &str,
    ) -> Result<serde_json::Value> {
        let cid = resolve_character_id(&self.db, character_id)?;
        let proj = load_character_projection(&self.db, &cid, None)?;
        let mut updates: Vec<(String, Vec<String>)> = Vec::new();
        for item in &proj.current.equipment {
            let mut desired = crate::models::normalize_item_tags(&item.tags);
            if !crate::models::has_primary_item_category_tag(&desired) {
                let inferred = crate::models::infer_item_tags(
                    &item.name,
                    item.slot.as_deref(),
                    None,
                    &item.description,
                    !item.garment_measurements.is_empty(),
                );
                for t in inferred {
                    if !desired.iter().any(|e| e == &t) {
                        desired.push(t);
                    }
                }
            }
            if desired != item.tags {
                updates.push((item.name.clone(), desired));
            }
        }
        let reason_txt = if reason.is_empty() {
            "Auto-classified inventory tags"
        } else {
            reason
        };
        let updated_count = updates.len();
        let mut tagged_items = Vec::new();
        if !updates.is_empty() {
            self.with_deferred_compile(|eng| -> Result<()> {
                for (iname, new_tags) in updates {
                    let _ = eng.update_item_tags(
                        &cid,
                        &iname,
                        vec![],
                        vec![],
                        Some(new_tags.clone()),
                        reason_txt,
                    )?;
                    tagged_items.push(serde_json::json!({ "name": iname, "tags": new_tags }));
                }
                Ok(())
            })?;
        }
        let inv = self.search_inventory(&crate::search::InventorySearchFilter {
            character_id: Some(cid.clone()),
            ..Default::default()
        })?;
        Ok(serde_json::json!({
            "character_id": cid,
            "updated_count": updated_count,
            "tagged_items": tagged_items,
            "tag_facets": inv.tag_facets,
            "total_items": inv.total_inventory_count
        }))
    }

    /// Updates tags directly on a CatalogItem and mirrors the change into the holder's character inventory if held by a character.
    pub fn update_catalog_item_tags(
        &self,
        item_id: &str,
        add_tags: Vec<String>,
        remove_tags: Vec<String>,
        replace_tags: Option<Vec<String>>,
        reason: &str,
    ) -> Result<(CatalogItem, WorldEvent)> {
        let mut item = self.get_catalog_item(item_id)?;
        let meta = self.db.get_campaign_meta()?;
        item.updated_at_world_time = meta.clock.format_short();
        if let Some(rep) = replace_tags {
            item.tags = crate::models::normalize_item_tags(&rep);
        } else {
            item.tags = crate::models::normalize_item_tags(&item.tags);
        }
        let rem_norm = crate::models::normalize_item_tags(&remove_tags);
        if !rem_norm.is_empty() {
            item.tags.retain(|t| !rem_norm.iter().any(|r| r == t));
        }
        for t in crate::models::normalize_item_tags(&add_tags) {
            if !item.tags.iter().any(|e| e == &t) {
                item.tags.push(t);
            }
        }
        self.db.upsert_catalog_item(&item)?;
        if let Some(ref holder) = item.current_holder_id {
            if self.db.get_character_baseline(holder)?.is_some() {
                let _ = self.update_item_tags(
                    holder,
                    &item.name,
                    vec![],
                    vec![],
                    Some(item.tags.clone()),
                    if reason.is_empty() {
                        "Synced tags from catalog item"
                    } else {
                        reason
                    },
                );
            }
        }
        let ev = self.db.append_event(
            item.current_holder_id.clone(),
            vec![item.id.clone()],
            format!(
                "Updated tags on catalog item '{}': [{}]{}",
                item.name,
                item.tags.join(", "),
                if reason.is_empty() {
                    String::new()
                } else {
                    format!(" — {reason}")
                }
            ),
            EventPayload::ItemCataloged {
                item_id: item.id.clone(),
                action: "tagged".to_string(),
                holder_id: item.current_holder_id.clone(),
                notes: reason.to_string(),
            },
        )?;
        self.maybe_compile()?;
        Ok((item, ev))
    }

    pub fn search_inventory(
        &self,
        filter: &crate::search::InventorySearchFilter,
    ) -> Result<crate::search::InventorySearchResult> {
        crate::search::search_character_inventory(&self.db, filter)
    }

    /// Idempotently synchronizes persistent apparel discomfort status conditions from a character's
    /// live equipped garment fit (`odd_taper`/`baggy` -> awkward drape condition; `tight_restrictive`/
    /// `cannot_fit_too_small` -> binding & chafing debuff; 4+ hours of tight/outgrown wear -> lingering
    /// `Chafed & Sore` recovery condition until rested). Automatically clears active garment discomfort
    /// once well-fitted clothes are worn.
    pub fn sync_apparel_discomfort(&self, character_id: &str, prolonged_hours: u64) -> Result<()> {
        const COND_AWKWARD: &str = "Apparel Discomfort: Awkward Drape & Hitching";
        const COND_BINDING: &str = "Apparel Discomfort: Binding & Chafing";
        const COND_CHAFED: &str = "Chafed & Sore (Prolonged Tight Garments)";

        let cid = resolve_character_id(&self.db, character_id)?;
        let proj = load_character_projection(&self.db, &cid, None)?;
        let has_sized_equipped = proj
            .current
            .equipment
            .iter()
            .any(|i| i.equipped && !i.garment_measurements.is_empty());
        let has_active_apparel_cond = proj.current.conditions.iter().any(|c| {
            c.name.eq_ignore_ascii_case(COND_AWKWARD) || c.name.eq_ignore_ascii_case(COND_BINDING)
        });
        if !has_sized_equipped && !has_active_apparel_cond {
            return Ok(());
        }

        let Some(prof) = self.db.get_character_profile(&cid)? else {
            return Ok(());
        };
        let app =
            crate::autonomy::evaluate_equipped_apparel_fit(&proj.current.equipment, &prof.avatar);

        let existing_awk = proj
            .current
            .conditions
            .iter()
            .find(|c| c.name.eq_ignore_ascii_case(COND_AWKWARD));
        let existing_bind = proj
            .current
            .conditions
            .iter()
            .find(|c| c.name.eq_ignore_ascii_case(COND_BINDING));
        let existing_chafed = proj
            .current
            .conditions
            .iter()
            .any(|c| c.name.eq_ignore_ascii_case(COND_CHAFED));

        match app.discomfort_tier.as_str() {
            "awkward_drape" => {
                if existing_bind.is_some() {
                    let _ = self.remove_condition(
                        &cid,
                        COND_BINDING,
                        "Switched out of tight/outgrown garments",
                    );
                }
                let ill_names: Vec<String> = app
                    .reports
                    .iter()
                    .filter(|r| {
                        matches!(
                            r.fit_status.as_str(),
                            "odd_taper" | "baggy" | "baggy_odd_taper"
                        )
                    })
                    .map(|r| format!("{} ({})", r.item_name, r.fit_status))
                    .collect();
                let desired_notes = format!(
                    "Nagging tugging, bunching, and constant adjustment from ill-cut or baggy garments ({}). Live appearance/movement penalties are auto-applied by apparel fit.",
                    ill_names.join(", ")
                );
                let needs_upsert = existing_awk
                    .map(|c| c.notes != desired_notes)
                    .unwrap_or(true);
                if needs_upsert {
                    let _ = self.add_condition(
                        &cid,
                        StatusCondition {
                            name: COND_AWKWARD.to_string(),
                            kind: "condition".to_string(),
                            severity: "ongoing".to_string(),
                            duration: "While wearing ill-fitting clothes".to_string(),
                            source: "Equipped Apparel Fit".to_string(),
                            notes: desired_notes,
                            ..Default::default()
                        },
                    );
                }
            }
            "binding_chafing" | "painful_outgrown" => {
                if existing_awk.is_some() {
                    let _ = self.remove_condition(
                        &cid,
                        COND_AWKWARD,
                        "Escalated to tight/binding garment discomfort",
                    );
                }
                let is_outgrown = app.discomfort_tier == "painful_outgrown";
                let pen = if is_outgrown { -2 } else { -1 };
                let sev = if is_outgrown { "moderate" } else { "minor" };
                let desired_notes = format!(
                    "{pen} [scope: concentration, meditation, wisdom, stealth, sleep, rest] Pinching seams and tight binding irritate skin, distract focus, and disturb breathing/rest: {}",
                    app.brief
                );
                let needs_upsert = existing_bind
                    .map(|c| c.notes != desired_notes || c.severity != sev)
                    .unwrap_or(true);
                if needs_upsert {
                    let _ = self.add_condition(
                        &cid,
                        StatusCondition {
                            name: COND_BINDING.to_string(),
                            kind: "debuff".to_string(),
                            severity: sev.to_string(),
                            duration: "While wearing tight/outgrown clothes".to_string(),
                            source: "Equipped Apparel Fit".to_string(),
                            notes: desired_notes,
                            modifier: Some(pen),
                            modifier_scopes: vec![
                                "concentration".to_string(),
                                "meditation".to_string(),
                                "wisdom".to_string(),
                                "stealth".to_string(),
                                "sleep".to_string(),
                                "rest".to_string(),
                            ],
                        },
                    );
                }
                if prolonged_hours >= 4 && !existing_chafed {
                    let _ = self.add_condition(
                        &cid,
                        StatusCondition {
                            name: COND_CHAFED.to_string(),
                            kind: "condition".to_string(),
                            severity: "minor".to_string(),
                            duration: "Until rested".to_string(),
                            source: "Prolonged Tight Garment Wear".to_string(),
                            notes: "-1 [scope: concentration, meditation, wisdom, stealth, sleep, rest] Lingering red welt lines and chafed soreness from hours spent in tight or outgrown clothes; persists after unequipping until rested.".to_string(),
                            modifier: Some(-1),
                            modifier_scopes: vec![
                                "concentration".to_string(),
                                "meditation".to_string(),
                                "wisdom".to_string(),
                                "stealth".to_string(),
                                "sleep".to_string(),
                                "rest".to_string(),
                            ],
                        },
                    );
                }
            }
            _ => {
                if existing_awk.is_some() {
                    let _ = self.remove_condition(
                        &cid,
                        COND_AWKWARD,
                        "Apparel now fits cleanly or was unequipped",
                    );
                }
                if existing_bind.is_some() {
                    let _ = self.remove_condition(
                        &cid,
                        COND_BINDING,
                        "Tight/outgrown garments removed or tailored",
                    );
                }
            }
        }
        Ok(())
    }

    pub fn upsert_catalog_item(
        &self,
        mut item: CatalogItem,
        notes: &str,
    ) -> Result<(CatalogItem, WorldEvent)> {
        if item.name.trim().is_empty() {
            bail!("Item name cannot be empty");
        }
        if item.id.trim().is_empty() {
            item.id = slugify(&item.name);
        } else {
            item.id = slugify(&item.id);
        }
        if item.item_type.trim().is_empty() {
            item.item_type = "gear".to_string();
        }
        if item.condition_or_durability.trim().is_empty() {
            item.condition_or_durability = "Intact".to_string();
        }
        if item.quantity <= 0 {
            item.quantity = 1;
        }
        if let Some(ref h) = item.current_holder_id {
            if !h.trim().is_empty() {
                let resolved = resolve_character_id(&self.db, h)
                    .or_else(|_| resolve_place_id(&self.db, h))
                    .unwrap_or_else(|_| slugify(h));
                item.current_holder_id = Some(resolved);
            } else {
                item.current_holder_id = None;
            }
        }
        if let Some(ref tid) = item.linked_text_id {
            if !tid.trim().is_empty() {
                item.linked_text_id = Some(slugify(tid));
            } else {
                item.linked_text_id = None;
            }
        }
        item.related_ids = item.related_ids.into_iter().map(|s| slugify(&s)).collect();
        item.tags = crate::models::normalize_item_tags(&item.tags);
        if !crate::models::has_primary_item_category_tag(&item.tags) {
            let inferred = crate::models::infer_item_tags(
                &item.name,
                item.slot.as_deref(),
                Some(&item.item_type),
                &item.description,
                !item.garment_measurements.is_empty(),
            );
            for t in inferred {
                if !item.tags.iter().any(|e| e == &t) {
                    item.tags.push(t);
                }
            }
        }

        let meta = self.db.get_campaign_meta()?;
        let now_world = meta.clock.format_short();
        let existing = self.db.get_catalog_item(&item.id)?;
        // M2: before-image for rollback restore (updates only).
        let old_snapshot = existing.as_ref().map(serde_json::to_string).transpose()?;
        let prev_holder = existing.as_ref().and_then(|e| e.current_holder_id.clone());
        let action = if let Some(ex) = existing {
            item.created_at_world_time = ex.created_at_world_time;
            item.updated_at_world_time = now_world;
            if item.previous_owners.is_empty() {
                item.previous_owners = ex.previous_owners;
            }
            "updated"
        } else {
            item.created_at_world_time = now_world.clone();
            item.updated_at_world_time = now_world;
            "cataloged"
        };

        self.db.upsert_catalog_item(&item)?;

        // Sync carryable item into character's live equipment/inventory if held by a character
        self.sync_catalog_item_to_character_inventories(&item, prev_holder.as_deref())?;

        let mut affected = vec![item.id.clone()];
        if let Some(ref h) = item.current_holder_id {
            affected.push(h.clone());
        }
        if let Some(ref tid) = item.linked_text_id {
            affected.push(tid.clone());
        }
        affected.extend(item.related_ids.clone());

        let summary = format!(
            "Item '{}' [{}] {}{}",
            item.name,
            item.item_type,
            action,
            if notes.is_empty() {
                String::new()
            } else {
                format!(" — {notes}")
            }
        );
        let ev = self.db.append_event(
            item.current_holder_id.clone(),
            affected,
            summary,
            EventPayload::ItemCataloged {
                item_id: item.id.clone(),
                action: action.to_string(),
                holder_id: item.current_holder_id.clone(),
                notes: notes.to_string(),
            },
        )?;
        if let Some(json) = old_snapshot {
            self.db
                .save_entity_snapshot(ev.seq, "item", &item.id, &json)?;
        }
        self.maybe_compile()?;
        Ok((item, ev))
    }

    pub fn get_catalog_item(&self, id: &str) -> Result<CatalogItem> {
        let slug = slugify(id);
        self.db
            .get_catalog_item(&slug)?
            .ok_or_else(|| anyhow!("Catalog item '{slug}' not found"))
    }

    pub fn transfer_catalog_item(
        &self,
        item_id: &str,
        to_holder_id: Option<String>,
        equipped: Option<bool>,
        condition_or_durability: Option<String>,
        notes: &str,
    ) -> Result<(CatalogItem, WorldEvent)> {
        let mut item = self.get_catalog_item(item_id)?;
        let meta = self.db.get_campaign_meta()?;
        item.updated_at_world_time = meta.clock.format_short();

        let from_holder = item.current_holder_id.clone();
        let resolved_to = match to_holder_id {
            Some(ref h) if !h.trim().is_empty() => {
                let hid = resolve_character_id(&self.db, h)
                    .or_else(|_| resolve_place_id(&self.db, h))
                    .unwrap_or_else(|_| slugify(h));
                Some(hid)
            }
            _ => None,
        };

        // Record previous owner cleanly when holder changes
        if let Some(ref old_h) = from_holder {
            if resolved_to.as_deref() != Some(old_h.as_str())
                && !item.previous_owners.iter().any(|p| p == old_h)
            {
                item.previous_owners.push(old_h.clone());
            }
        }
        item.current_holder_id = resolved_to.clone();
        if let Some(eq) = equipped {
            item.equipped = eq;
        }
        if let Some(ref cond) = condition_or_durability {
            if !cond.trim().is_empty() {
                item.condition_or_durability = cond.clone();
            }
        }

        self.db.upsert_catalog_item(&item)?;
        self.sync_catalog_item_to_character_inventories(&item, from_holder.as_deref())?;

        // Keep linked StoryText holder in sync if this carryable item is a book/manual/scroll/record
        if let Some(ref tid) = item.linked_text_id {
            if let Some(mut txt) = self.db.get_text(tid)? {
                txt.holder_or_location_id = resolved_to.clone();
                if let Some(ref cond) = condition_or_durability {
                    if !cond.trim().is_empty() {
                        txt.condition = cond.clone();
                    }
                }
                txt.updated_at_world_time = item.updated_at_world_time.clone();
                self.db.upsert_text(&txt)?;
            }
        }

        let mut affected = vec![item.id.clone()];
        if let Some(ref fh) = from_holder {
            affected.push(fh.clone());
        }
        if let Some(ref th) = resolved_to {
            affected.push(th.clone());
        }
        if let Some(ref tid) = item.linked_text_id {
            affected.push(tid.clone());
        }

        let summary = format!(
            "Item '{}' transferred from {} to {}{}",
            item.name,
            from_holder.as_deref().unwrap_or("unclaimed"),
            resolved_to.as_deref().unwrap_or("unclaimed"),
            if notes.is_empty() {
                String::new()
            } else {
                format!(" — {notes}")
            }
        );

        let ev = self.db.append_event(
            resolved_to.clone(),
            affected,
            summary,
            EventPayload::CatalogItemTransferred {
                item_id: item.id.clone(),
                from_holder_id: from_holder,
                to_holder_id: resolved_to,
                condition_or_durability,
                notes: notes.to_string(),
            },
        )?;
        self.maybe_compile()?;
        Ok((item, ev))
    }

    pub fn search_items_by(&self, filter: &ItemSearchFilter) -> Result<Vec<CatalogItem>> {
        search_items_filtered(&self.db, filter)
    }

    pub(crate) fn sync_catalog_item_to_character_inventories(
        &self,
        item: &CatalogItem,
        prev_holder: Option<&str>,
    ) -> Result<()> {
        // Remove from previous character holder if changed
        if let Some(old_h) = prev_holder {
            if item.current_holder_id.as_deref() != Some(old_h)
                && self.db.get_character_baseline(old_h)?.is_some()
            {
                let proj = load_character_projection(&self.db, old_h, None)?;
                if proj
                    .current
                    .equipment
                    .iter()
                    .any(|i| i.name.eq_ignore_ascii_case(&item.name))
                {
                    let _ = self.db.append_event(
                        proj.current.current_location.clone(),
                        vec![old_h.to_string(), item.id.clone()],
                        format!("{} no longer carries '{}'", proj.baseline.name, item.name),
                        EventPayload::ItemRemoved {
                            character_id: old_h.to_string(),
                            item_name: item.name.clone(),
                            quantity: item.quantity,
                            reason: "Catalog item transferred".to_string(),
                        },
                    )?;
                }
            }
        }

        // Ensure current character holder has it in their carried/equipped inventory
        if let Some(ref cur_h) = item.current_holder_id {
            if self.db.get_character_baseline(cur_h)?.is_some() {
                let proj = load_character_projection(&self.db, cur_h, None)?;
                let already_has = proj
                    .current
                    .equipment
                    .iter()
                    .any(|i| i.name.eq_ignore_ascii_case(&item.name));
                if !already_has
                    || !item.garment_measurements.is_empty()
                    || !item.garment_cut.is_empty()
                    || !item.garment_taper.is_empty()
                {
                    let mut tags = item.tags.clone();
                    if !tags.iter().any(|t| t.eq_ignore_ascii_case(&item.item_type)) {
                        tags.push(item.item_type.clone());
                    }
                    let inv_item = Item {
                        name: item.name.clone(),
                        slot: item.slot.clone(),
                        quantity: if already_has { 0 } else { item.quantity },
                        equipped: item.equipped,
                        durability: Some(item.condition_or_durability.clone()),
                        tags,
                        description: if item.description.is_empty() {
                            item.significance.clone()
                        } else {
                            item.description.clone()
                        },
                        garment_measurements: item.garment_measurements.clone(),
                        garment_cut: item.garment_cut.clone(),
                        garment_taper: item.garment_taper.clone(),
                    };
                    let _ = self.db.append_event(
                        proj.current.current_location.clone(),
                        vec![cur_h.clone(), item.id.clone()],
                        format!(
                            "{} {} '{}' [{}]",
                            proj.baseline.name,
                            if already_has {
                                "updated sizing for"
                            } else {
                                "carries"
                            },
                            item.name,
                            item.item_type
                        ),
                        EventPayload::ItemAcquired {
                            character_id: cur_h.clone(),
                            item: inv_item,
                        },
                    )?;
                    let _ = self.sync_apparel_discomfort(cur_h, 0);
                }
            }
        }
        Ok(())
    }

    pub(crate) fn sync_text_as_carryable_item(&self, text: &StoryText) -> Result<()> {
        let existing = self.db.get_catalog_item(&text.id)?;
        let prev_holder = existing.as_ref().and_then(|e| e.current_holder_id.clone());
        let mut item = existing.unwrap_or_else(|| CatalogItem {
            id: text.id.clone(),
            name: text.title.clone(),
            item_type: text.medium.clone(),
            rarity_or_tier: String::new(),
            slot: None,
            quantity: 1,
            equipped: false,
            condition_or_durability: text.condition.clone(),
            origin_and_maker: if text.author.is_empty() {
                String::new()
            } else {
                format!("Authored by {}", text.author)
            },
            previous_owners: Vec::new(),
            current_holder_id: text.holder_or_location_id.clone(),
            significance: text.summary.clone(),
            properties_and_effects: text.mechanics_or_unlocks.join("; "),
            description: format!("{} ({}, {})", text.summary, text.medium, text.language),
            linked_text_id: Some(text.id.clone()),
            gm_notes: text.gm_notes.clone(),
            keywords: text.keywords.clone(),
            tags: text.tags.clone(),
            related_ids: text.related_ids.clone(),
            created_at_world_time: text.created_at_world_time.clone(),
            updated_at_world_time: text.updated_at_world_time.clone(),
            ..Default::default()
        });

        item.name = text.title.clone();
        item.item_type = text.medium.clone();
        item.condition_or_durability = text.condition.clone();
        item.current_holder_id = text.holder_or_location_id.clone();
        item.linked_text_id = Some(text.id.clone());
        item.updated_at_world_time = text.updated_at_world_time.clone();
        if item.significance.is_empty() {
            item.significance = text.summary.clone();
        }
        self.db.upsert_catalog_item(&item)?;
        self.sync_catalog_item_to_character_inventories(&item, prev_holder.as_deref())?;
        Ok(())
    }

    /// Atomically transfers an item from one character to another, verifying ownership first.
    pub fn transfer_item(
        &self,
        from_character_id: &str,
        to_character_id: &str,
        item_name: &str,
        quantity: i64,
        reason: &str,
    ) -> Result<(WorldEvent, WorldEvent)> {
        if quantity <= 0 {
            bail!("Transfer quantity must be positive (got {quantity})");
        }
        let from_id = resolve_character_id(&self.db, from_character_id)?;
        let to_id = resolve_character_id(&self.db, to_character_id)?;
        if from_id == to_id {
            bail!("Source and destination character cannot be the same ('{from_id}')");
        }

        let from_proj = load_character_projection(&self.db, &from_id, None)?;
        let to_proj = load_character_projection(&self.db, &to_id, None)?;

        let existing = from_proj
            .current
            .equipment
            .iter()
            .find(|i| i.name.eq_ignore_ascii_case(item_name))
            .cloned()
            .ok_or_else(|| {
                crate::diegetic::item_not_possessed(&from_proj.baseline.name, item_name)
            })?;

        if existing.quantity < quantity {
            return Err(crate::diegetic::insufficient_item_quantity(
                &from_proj.baseline.name,
                &existing.name,
                existing.quantity,
                quantity,
            ));
        }

        let reason_from = if reason.is_empty() {
            format!("Transferred to {}", to_proj.baseline.name)
        } else {
            format!("Transferred to {} ({reason})", to_proj.baseline.name)
        };
        let reason_to = if reason.is_empty() {
            format!("Received from {}", from_proj.baseline.name)
        } else {
            format!("Received from {} ({reason})", from_proj.baseline.name)
        };

        let (_, ev_rem) = self.remove_item(&from_id, &existing.name, quantity, &reason_from)?;
        let transferred_item = Item {
            name: existing.name,
            slot: existing.slot,
            quantity,
            equipped: false,
            durability: existing.durability,
            tags: existing.tags,
            description: existing.description,
            garment_measurements: existing.garment_measurements,
            garment_cut: existing.garment_cut,
            garment_taper: existing.garment_taper,
        };
        let (_, ev_add) = self.add_item(&to_id, transferred_item, &reason_to)?;
        Ok((ev_rem, ev_add))
    }
}
