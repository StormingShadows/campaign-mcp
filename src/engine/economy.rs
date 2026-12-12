//! `engine::economy` — moved verbatim from the former `engine.rs` monolith.
use super::*;

impl CampaignEngine {
    pub fn set_item_economics(&self, mut econ: ItemEconomics) -> Result<ItemEconomics> {
        econ.item_key = slugify(&econ.item_key);
        self.db.upsert_item_economics(&econ)?;
        let _ = self.db.append_event(
            None,
            vec![econ.item_key.clone()],
            format!(
                "Item economics set for '{}' (weight {:.2} kg, unit value {:.2} {})",
                econ.item_key, econ.weight_kg, econ.unit_value, econ.currency
            ),
            EventPayload::NarrativeEvent {
                title: format!("Item Economics Set: {}", econ.item_key),
                details: format!(
                    "Weight {:.2} kg, volume {:.2} L, unit value {:.2} {}",
                    econ.weight_kg, econ.volume_liters, econ.unit_value, econ.currency
                ),
                tags: vec!["economy".to_string(), "item-economics".to_string()],
            },
        )?;
        Ok(econ)
    }

    pub fn check_character_encumbrance(&self, character_id: &str) -> Result<EncumbranceReport> {
        let cid = resolve_character_id(&self.db, character_id)?;
        let proj = load_character_projection(&self.db, &cid, None)?;
        let econ_map = self.db.list_item_economics_map()?;
        Ok(compute_encumbrance(&proj, &econ_map))
    }

    pub fn set_currency_balance(
        &self,
        owner_id: &str,
        currency: &str,
        amount: i64,
        reason: &str,
    ) -> Result<(i64, WorldEvent)> {
        if amount < 0 {
            bail!("Currency balance cannot be set to a negative number ({amount})");
        }
        let oid = slugify(owner_id);
        let curr = normalize_currency_key(currency);
        let now = self.db.get_campaign_meta()?.clock.format_short();
        self.db.set_currency_balance(&oid, &curr, amount, &now)?;
        let ev = self.db.append_event(
            None,
            vec![oid.clone()],
            format!("Balance set for '{oid}': {amount} {curr} ({reason})"),
            EventPayload::TransactionExecuted {
                kind: "set_balance".to_string(),
                from_id: None,
                to_id: Some(oid),
                amount,
                currency: curr,
                item_name: None,
                notes: reason.to_string(),
            },
        )?;
        Ok((amount, ev))
    }

    /// Strictly atomic currency transfer between characters, merchants, or faction treasuries.
    /// Zero silent creation or duplication!
    pub fn transfer_currency(
        &self,
        from_id: &str,
        to_id: &str,
        amount: i64,
        currency: &str,
        reason: &str,
    ) -> Result<(i64, i64, WorldEvent)> {
        if amount <= 0 {
            bail!("Transfer amount must be positive (got {amount})");
        }
        let from = slugify(from_id);
        let to = slugify(to_id);
        if from == to {
            bail!("Cannot transfer currency from '{from}' to itself");
        }
        let curr = normalize_currency_key(currency);
        let now = self.db.get_campaign_meta()?.clock.format_short();
        let mut from_bal = self.db.get_currency_balance(&from, &curr)?;
        let mut conversion_note = String::new();
        if from_bal < amount {
            if let Some(note) = self.try_make_currency_change(&from, &curr, amount, &now)? {
                from_bal = self.db.get_currency_balance(&from, &curr)?;
                conversion_note = format!(" [{note}]");
            }
        }
        if from_bal < amount {
            return Err(crate::diegetic::insufficient_funds(
                &from,
                &curr,
                from_bal,
                amount,
                "currency transfer",
            ));
        }
        let to_bal = self.db.get_currency_balance(&to, &curr)?;
        let new_from = from_bal - amount;
        let new_to = to_bal + amount;
        self.db.set_currency_balance(&from, &curr, new_from, &now)?;
        self.db.set_currency_balance(&to, &curr, new_to, &now)?;

        let ev = self.db.append_event(
            None,
            vec![from.clone(), to.clone()],
            format!(
                "Transferred {amount} {curr}: {from} ({new_from} left) -> {to} ({new_to} total){conversion_note}{}",
                if reason.is_empty() {
                    String::new()
                } else {
                    format!(" — {reason}")
                }
            ),
            EventPayload::TransactionExecuted {
                kind: "transfer".to_string(),
                from_id: Some(from),
                to_id: Some(to),
                amount,
                currency: curr,
                item_name: None,
                notes: reason.to_string(),
            },
        )?;
        self.maybe_compile()?;
        Ok((new_from, new_to, ev))
    }

    /// Atomic trade / purchase / wage / tax transaction: validates buyer funds & tax BEFORE moving money or items!
    #[allow(clippy::too_many_arguments)]
    pub fn execute_transaction(
        &self,
        kind: &str,
        buyer_id: &str,
        seller_id: &str,
        amount: i64,
        currency: &str,
        tax_rate_pct: i64,
        tax_recipient_id: Option<&str>,
        item_name: Option<&str>,
        item_quantity: i64,
        notes: &str,
    ) -> Result<(serde_json::Value, WorldEvent)> {
        if amount <= 0 {
            bail!("Transaction amount must be positive");
        }
        let buyer = slugify(buyer_id);
        let seller = slugify(seller_id);
        let curr = normalize_currency_key(currency);
        let tax_amt = if tax_rate_pct > 0 {
            ((amount as f64) * (tax_rate_pct as f64 / 100.0)).round() as i64
        } else {
            0
        };
        let total_buyer_cost = amount + tax_amt;
        let now = self.db.get_campaign_meta()?.clock.format_short();

        let mut buyer_bal = self.db.get_currency_balance(&buyer, &curr)?;
        let mut conversion_note: Option<String> = None;
        if buyer_bal < total_buyer_cost {
            if let Some(note) =
                self.try_make_currency_change(&buyer, &curr, total_buyer_cost, &now)?
            {
                buyer_bal = self.db.get_currency_balance(&buyer, &curr)?;
                conversion_note = Some(note);
            }
        }
        if buyer_bal < total_buyer_cost {
            return Err(crate::diegetic::insufficient_funds(
                &buyer,
                &curr,
                buyer_bal,
                total_buyer_cost,
                &format!("transaction {amount} + {tax_amt} tax"),
            ));
        }

        // Perform atomic balance updates
        let seller_bal = self.db.get_currency_balance(&seller, &curr)?;
        self.db
            .set_currency_balance(&buyer, &curr, buyer_bal - total_buyer_cost, &now)?;
        self.db
            .set_currency_balance(&seller, &curr, seller_bal + amount, &now)?;
        if tax_amt > 0 {
            let tax_to = tax_recipient_id
                .filter(|s| !s.trim().is_empty())
                .map(slugify)
                .unwrap_or_else(|| "local-treasury".to_string());
            let tb = self.db.get_currency_balance(&tax_to, &curr)?;
            self.db
                .set_currency_balance(&tax_to, &curr, tb + tax_amt, &now)?;
        }

        // If an item was purchased and buyer is a character, deliver it cleanly
        if let Some(iname) = item_name.filter(|s| !s.trim().is_empty()) {
            let qty = item_quantity.max(1);
            // If seller is a character carrying the item in personal inventory, transfer it;
            // otherwise mint from merchant/shop stock so buyers never pay without receiving the item.
            let mut delivered = false;
            if self.db.get_character_baseline(&seller)?.is_some()
                && self.db.get_character_baseline(&buyer)?.is_some()
                && self
                    .transfer_item(&seller, &buyer, iname, qty, notes)
                    .is_ok()
            {
                delivered = true;
            }
            if !delivered && self.db.get_character_baseline(&buyer)?.is_some() {
                let _ = self.add_item(
                    &buyer,
                    Item {
                        name: iname.to_string(),
                        slot: None,
                        quantity: qty,
                        equipped: false,
                        durability: Some("New".to_string()),
                        tags: vec!["purchased".to_string()],
                        description: format!("Purchased from {seller} for {amount} {curr}"),
                        ..Default::default()
                    },
                    notes,
                )?;
            }
        }

        let conv_suffix = conversion_note
            .as_ref()
            .map(|n| format!(" [{n}]"))
            .unwrap_or_default();
        let ev = self.db.append_event(
            None,
            vec![buyer.clone(), seller.clone()],
            format!(
                "Transaction [{kind}]: {buyer} paid {amount} {curr} (+{tax_amt} tax) to {seller}{}{conv_suffix}",
                item_name
                    .map(|n| format!(" for {n} x{}", item_quantity.max(1)))
                    .unwrap_or_default()
            ),
            EventPayload::TransactionExecuted {
                kind: kind.to_string(),
                from_id: Some(buyer.clone()),
                to_id: Some(seller.clone()),
                amount,
                currency: curr.clone(),
                item_name: item_name.map(|s| s.to_string()),
                notes: notes.to_string(),
            },
        )?;
        self.maybe_compile()?;
        let all_buyer_balances = self.db.list_currency_balances(&buyer).unwrap_or_default();
        Ok((
            serde_json::json!({
                "event_seq": ev.seq,
                "buyer_balance": buyer_bal - total_buyer_cost,
                "buyer_all_balances": all_buyer_balances,
                "seller_balance": seller_bal + amount,
                "tax_paid": tax_amt,
                "currency": curr,
                "currency_conversion": conversion_note,
            }),
            ev,
        ))
    }

    pub fn upsert_market(
        &self,
        mut market: SettlementMarket,
    ) -> Result<(SettlementMarket, WorldEvent)> {
        market.place_id = resolve_place_id(&self.db, &market.place_id)
            .unwrap_or_else(|_| slugify(&market.place_id));
        market.supply_origins = market
            .supply_origins
            .into_iter()
            .map(|s| resolve_place_id(&self.db, &s).unwrap_or_else(|_| slugify(&s)))
            .collect();
        for c in &mut market.commodities {
            c.imported_from = c
                .imported_from
                .iter()
                .map(|s| resolve_place_id(&self.db, s).unwrap_or_else(|_| slugify(s)))
                .collect();
        }
        market.updated_at_world_time = self.db.get_campaign_meta()?.clock.format_short();
        self.db.upsert_market(&market)?;
        let ev = self.db.append_event(
            Some(market.place_id.clone()),
            vec![market.place_id.clone()],
            format!(
                "Market '{}' updated ({} commodities).",
                market.name,
                market.commodities.len()
            ),
            EventPayload::MarketUpdated {
                place_id: market.place_id.clone(),
                action: "upsert".to_string(),
                notes: market.notes.clone(),
            },
        )?;
        self.maybe_compile()?;
        Ok((market, ev))
    }

    pub fn get_market_prices(&self, place_id: &str) -> Result<MarketPriceReport> {
        let pid = resolve_place_id(&self.db, place_id).unwrap_or_else(|_| slugify(place_id));
        let market = self
            .db
            .get_market(&pid)?
            .ok_or_else(|| anyhow!("No market configured for place '{pid}'"))?;
        let meta = self.db.get_campaign_meta()?;
        let weather = load_place_projection(&self.db, &pid, None)
            .ok()
            .map(|p| p.current.current_weather)
            .filter(|w| !w.is_empty())
            .unwrap_or_else(|| meta.clock.global_weather.clone());
        let routes = self.all_effective_routes()?;
        Ok(evaluate_market_prices(
            &market,
            &routes,
            &meta.clock.season,
            &weather,
        ))
    }

    pub fn update_market_supply(
        &self,
        place_id: &str,
        commodity_name: &str,
        supply_delta: i64,
        demand_delta: i64,
        reason: &str,
    ) -> Result<(MarketPriceReport, WorldEvent)> {
        let pid = resolve_place_id(&self.db, place_id).unwrap_or_else(|_| slugify(place_id));
        let mut market = self
            .db
            .get_market(&pid)?
            .ok_or_else(|| anyhow!("No market configured for place '{pid}'"))?;
        let Some(c) = market
            .commodities
            .iter_mut()
            .find(|x| x.name.eq_ignore_ascii_case(commodity_name))
        else {
            bail!(
                "Commodity '{commodity_name}' not found in market '{}'",
                market.name
            );
        };
        c.supply = (c.supply + supply_delta).max(0);
        c.demand = (c.demand + demand_delta).max(1);
        market.updated_at_world_time = self.db.get_campaign_meta()?.clock.format_short();
        self.db.upsert_market(&market)?;
        let ev = self.db.append_event(
            Some(pid.clone()),
            vec![pid.clone()],
            format!(
                "Market '{}' ({commodity_name}): supply {supply_delta:+}, demand {demand_delta:+} — {reason}",
                market.name
            ),
            EventPayload::MarketUpdated {
                place_id: pid.clone(),
                action: "supply_updated".to_string(),
                notes: reason.to_string(),
            },
        )?;
        self.maybe_compile()?;
        let report = self.get_market_prices(&pid)?;
        Ok((report, ev))
    }

    pub fn upsert_jurisdiction(
        &self,
        mut j: JurisdictionRecord,
    ) -> Result<(JurisdictionRecord, WorldEvent)> {
        j.id = if j.id.trim().is_empty() {
            slugify(&j.name)
        } else {
            slugify(&j.id)
        };
        j.place_ids = j
            .place_ids
            .into_iter()
            .map(|p| resolve_place_id(&self.db, &p).unwrap_or_else(|_| slugify(&p)))
            .collect();
        j.updated_at_world_time = self.db.get_campaign_meta()?.clock.format_short();
        self.db.upsert_jurisdiction(&j)?;
        let ev = self.db.append_event(
            j.place_ids.first().cloned(),
            vec![j.id.clone()],
            format!(
                "Jurisdiction '{}' saved ({} places).",
                j.name,
                j.place_ids.len()
            ),
            EventPayload::LawOrReputationUpdated {
                kind: "jurisdiction".to_string(),
                subject_id: j.id.clone(),
                target_id: j.controlling_faction_id.clone().unwrap_or_default(),
                summary: j.name.clone(),
            },
        )?;
        Ok((j, ev))
    }

    pub fn record_crime(&self, mut crime: CrimeRecord) -> Result<(CrimeRecord, WorldEvent)> {
        crime.jurisdiction_id = slugify(&crime.jurisdiction_id);
        crime.suspect_id = resolve_character_id(&self.db, &crime.suspect_id)
            .unwrap_or_else(|_| slugify(&crime.suspect_id));
        if crime.id.trim().is_empty() {
            crime.id = slugify(&format!(
                "{}-{}",
                crime.suspect_id,
                &crime.offense[..crime.offense.len().min(32)]
            ));
        } else {
            crime.id = slugify(&crime.id);
        }
        crime.recorded_at_world_time = self.db.get_campaign_meta()?.clock.format_short();
        self.db.upsert_crime(&crime)?;
        let ev = self.db.append_event(
            None,
            vec![crime.suspect_id.clone(), crime.jurisdiction_id.clone()],
            format!(
                "Crime recorded [{}]: {} — '{}' (status: {}, bounty: {} {})",
                crime.jurisdiction_id,
                crime.suspect_id,
                crime.offense,
                crime.warrant_status,
                crime.bounty,
                crime.bounty_currency
            ),
            EventPayload::LawOrReputationUpdated {
                kind: "crime".to_string(),
                subject_id: crime.suspect_id.clone(),
                target_id: crime.jurisdiction_id.clone(),
                summary: crime.offense.clone(),
            },
        )?;
        self.maybe_compile()?;
        Ok((crime, ev))
    }

    pub fn modify_reputation(
        &self,
        entity_id: &str,
        target_group_id: &str,
        delta: i64,
        notes: &str,
    ) -> Result<(ReputationStanding, WorldEvent)> {
        let (eid, _) = resolve_social_entity_id(&self.db, entity_id);
        let tid = slugify(target_group_id);
        let existing = self
            .db
            .list_reputations(Some(&eid), Some(&tid))?
            .into_iter()
            .next();
        let new_score = (existing.map(|r| r.score).unwrap_or(0) + delta).clamp(-100, 100);
        let tier = reputation_tier_label(new_score).to_string();
        let now = self.db.get_campaign_meta()?.clock.format_short();
        let rep = ReputationStanding {
            entity_id: eid.clone(),
            target_group_id: tid.clone(),
            score: new_score,
            tier: tier.clone(),
            notes: notes.to_string(),
            updated_at_world_time: now,
        };
        self.db.upsert_reputation(&rep)?;
        let ev = self.db.append_event(
            None,
            vec![eid.clone(), tid.clone()],
            format!(
                "Reputation {eid} with {tid}: {delta:+} -> {new_score} ({tier}){}",
                if notes.is_empty() {
                    String::new()
                } else {
                    format!(" — {notes}")
                }
            ),
            EventPayload::LawOrReputationUpdated {
                kind: "reputation".to_string(),
                subject_id: eid,
                target_id: tid,
                summary: format!("{new_score} ({tier})"),
            },
        )?;
        self.maybe_compile()?;
        Ok((rep, ev))
    }

    pub fn remove_reputation(
        &self,
        entity_id: &str,
        target_group_id: &str,
        notes: &str,
    ) -> Result<(bool, WorldEvent)> {
        let (eid, _) = resolve_social_entity_id(&self.db, entity_id);
        let tid = slugify(target_group_id);
        let deleted = self.db.delete_reputation(&eid, &tid)?;
        let ev = self.db.append_event(
            None,
            vec![eid.clone(), tid.clone()],
            format!(
                "Reputation removed for {eid} with {tid}{}",
                if notes.is_empty() {
                    String::new()
                } else {
                    format!(" — {notes}")
                }
            ),
            EventPayload::LawOrReputationUpdated {
                kind: "reputation_removed".to_string(),
                subject_id: eid,
                target_id: tid,
                summary: if deleted {
                    "removed".to_string()
                } else {
                    "not_found".to_string()
                },
            },
        )?;
        self.maybe_compile()?;
        Ok((deleted, ev))
    }

    pub fn apply_injury(&self, mut inj: InjuryRecord) -> Result<(InjuryRecord, WorldEvent)> {
        inj.character_id = resolve_character_id(&self.db, &inj.character_id)?;
        if inj.id.trim().is_empty() {
            inj.id = slugify(&format!("{}-{}", inj.character_id, inj.name));
        } else {
            inj.id = slugify(&inj.id);
        }
        if inj.recovery_days_total <= 0 {
            inj.recovery_days_total = match inj.severity.to_lowercase().as_str() {
                "minor" => 2,
                "moderate" => 5,
                "severe" => 12,
                "critical" => 25,
                _ => 5,
            };
        }
        if inj.recovery_days_remaining <= 0 {
            inj.recovery_days_remaining = inj.recovery_days_total;
        }
        let now = self.db.get_campaign_meta()?.clock.format_short();
        inj.inflicted_at_world_time = now.clone();
        inj.updated_at_world_time = now;
        inj.status = "active".to_string();
        self.db.upsert_injury(&inj)?;

        // Sync directly into character's live StatusCondition so resolve_check & travel feel it immediately!
        let _ = self.add_condition(
            &inj.character_id,
            StatusCondition {
                name: inj.name.clone(),
                kind: "injury".to_string(),
                severity: inj.severity.clone(),
                duration: format!("{} days remaining", inj.recovery_days_remaining),
                source: inj.body_location.clone(),
                notes: inj.notes.clone(),
                ..Default::default()
            },
        )?;

        let ev = self.db.append_event_causal(
            None,
            vec![inj.character_id.clone(), inj.id.clone()],
            format!(
                "Injury inflicted on {}: {} [{} | {} days recovery]",
                inj.character_id, inj.name, inj.severity, inj.recovery_days_remaining
            ),
            EventPayload::InjuryUpdated {
                injury_id: inj.id.clone(),
                character_id: inj.character_id.clone(),
                action: "inflicted".to_string(),
                severity: inj.severity.clone(),
                days_remaining: inj.recovery_days_remaining,
            },
            EventCausalMeta {
                actor_id: Some(inj.character_id.clone()),
                causal_event_ids: inj.source_event_id.into_iter().collect(),
                visibility: "public".to_string(),
            },
        )?;
        self.maybe_compile()?;
        Ok((inj, ev))
    }

    pub fn treat_injury(
        &self,
        injury_id: &str,
        healer_notes: &str,
        days_reduced: i64,
    ) -> Result<(InjuryRecord, WorldEvent)> {
        let id = slugify(injury_id);
        let mut inj = self
            .db
            .get_injury(&id)?
            .ok_or_else(|| anyhow!("Injury '{id}' not found"))?;
        inj.treated = true;
        inj.status = "healing".to_string();
        inj.recovery_days_remaining = (inj.recovery_days_remaining - days_reduced.max(0)).max(1);
        inj.complications.clear();
        if !healer_notes.is_empty() {
            inj.notes = format!("{} | Treated: {healer_notes}", inj.notes);
        }
        inj.updated_at_world_time = self.db.get_campaign_meta()?.clock.format_short();
        self.db.upsert_injury(&inj)?;
        let ev = self.db.append_event(
            None,
            vec![inj.character_id.clone(), inj.id.clone()],
            format!(
                "Injury '{}' treated ({} days remaining).",
                inj.name, inj.recovery_days_remaining
            ),
            EventPayload::InjuryUpdated {
                injury_id: inj.id.clone(),
                character_id: inj.character_id.clone(),
                action: "treated".to_string(),
                severity: inj.severity.clone(),
                days_remaining: inj.recovery_days_remaining,
            },
        )?;
        self.maybe_compile()?;
        Ok((inj, ev))
    }

    pub fn advance_injury_recovery(
        &self,
        character_id: &str,
        days: i64,
    ) -> Result<Vec<InjuryRecord>> {
        let cid = resolve_character_id(&self.db, character_id)?;
        let active = self.db.list_injuries(Some(&cid), true)?;
        let now = self.db.get_campaign_meta()?.clock.format_short();
        let mut updated = Vec::new();
        for mut inj in active {
            // Treated injuries heal at full pace; untreated severe/critical heal at half pace!
            let effective_days = if inj.treated
                || matches!(inj.severity.to_lowercase().as_str(), "minor" | "moderate")
            {
                days.max(0)
            } else {
                (days.max(0) + 1) / 2
            };
            inj.recovery_days_remaining = (inj.recovery_days_remaining - effective_days).max(0);
            inj.updated_at_world_time = now.clone();
            if inj.recovery_days_remaining == 0 {
                inj.status = "healed".to_string();
                let _ = self.remove_condition(&cid, &inj.name, "Fully recovered")?;
            } else {
                inj.status = "healing".to_string();
            }
            self.db.upsert_injury(&inj)?;
            let _ = self.db.append_event(
                None,
                vec![cid.clone(), inj.id.clone()],
                format!(
                    "Recovery for {} — '{}': {} ({} days remaining)",
                    cid, inj.name, inj.status, inj.recovery_days_remaining
                ),
                EventPayload::InjuryUpdated {
                    injury_id: inj.id.clone(),
                    character_id: cid.clone(),
                    action: inj.status.clone(),
                    severity: inj.severity.clone(),
                    days_remaining: inj.recovery_days_remaining,
                },
            )?;
            updated.push(inj);
        }
        self.maybe_compile()?;
        Ok(updated)
    }

    pub fn begin_crafting(
        &self,
        mut proj: CraftingProject,
    ) -> Result<(CraftingProject, WorldEvent)> {
        proj.crafter_id = resolve_character_id(&self.db, &proj.crafter_id)?;
        if proj.id.trim().is_empty() {
            proj.id = slugify(&format!("craft-{}-{}", proj.crafter_id, proj.item_name));
        } else {
            proj.id = slugify(&proj.id);
        }
        proj.status = "in_progress".to_string();
        proj.started_at_world_time = self.db.get_campaign_meta()?.clock.format_short();
        self.db.upsert_crafting_project(&proj)?;
        let ev = self.db.append_event(
            None,
            vec![proj.crafter_id.clone(), proj.id.clone()],
            format!(
                "{} began crafting '{}' ({}h required, DC {}).",
                proj.crafter_id, proj.item_name, proj.required_hours, proj.difficulty
            ),
            EventPayload::DowntimeOrCraftingResolved {
                kind: "begin_crafting".to_string(),
                actor_id: proj.crafter_id.clone(),
                project_id: Some(proj.id.clone()),
                outcome: "in_progress".to_string(),
            },
        )?;
        self.maybe_compile()?;
        Ok((proj, ev))
    }

    pub fn resolve_crafting(
        &self,
        project_id: &str,
        hours_worked: u64,
        profile: Option<&str>,
        seed: Option<u64>,
    ) -> Result<(CraftingProject, Option<CheckResolution>, WorldEvent)> {
        let pid = slugify(project_id);
        let mut proj = self
            .db
            .get_crafting_project(&pid)?
            .ok_or_else(|| anyhow!("Crafting project '{pid}' not found"))?;
        proj.hours_completed += hours_worked;
        if hours_worked > 0 {
            let _ = self.advance_time(
                hours_worked * 60,
                None,
                Some(format!("Crafting '{}' ({}h)", proj.item_name, hours_worked)),
            )?;
        }

        let mut check_opt = None;
        if proj.hours_completed >= proj.required_hours {
            let check = self.resolve_check(CheckRequest {
                actor_id: Some(proj.crafter_id.clone()),
                action: format!("Complete crafting '{}'", proj.item_name),
                profile: profile.map(|s| s.to_string()),
                stat: None,
                skill: if proj.skill_name.is_empty() {
                    None
                } else {
                    Some(proj.skill_name.clone())
                },
                technique: None,
                progression_track: None,
                equipment: vec![],
                difficulty: proj.difficulty,
                dc_tier: None,
                dc_factors: vec![],
                modifier: 0,
                situational_modifiers: vec![],
                advantage: "none".to_string(),
                dice_override: None,
                auto_hydrate: Some(true),
                award_skill_xp: None,
                stakes: "Crafted item quality or wasted materials".to_string(),
                seed,
                dry_run: false,
                strict_validation: false,
                log_to_ledger: true,
                causal_event_ids: vec![],
                visibility: "public".to_string(),
            })?;
            let (status, quality) = match check.outcome.as_str() {
                "critical_success" => ("completed", "masterwork"),
                "success" => ("completed", "fine"),
                "partial_success" => ("completed", "flawed"),
                _ => ("failed", "ruined"),
            };
            proj.status = status.to_string();
            proj.quality = quality.to_string();
            if status == "completed" {
                let item = CatalogItem {
                    id: slugify(&proj.item_name),
                    name: proj.item_name.clone(),
                    item_type: proj.item_type.clone(),
                    rarity_or_tier: quality.to_string(),
                    slot: None,
                    quantity: 1,
                    equipped: false,
                    condition_or_durability: format!("Newly crafted ({quality})"),
                    origin_and_maker: format!("Crafted by {}", proj.crafter_id),
                    previous_owners: vec![],
                    current_holder_id: Some(proj.crafter_id.clone()),
                    significance: format!("Crafted via project '{}'", proj.id),
                    properties_and_effects: proj.properties_and_effects.clone(),
                    description: proj.description.clone(),
                    linked_text_id: None,
                    gm_notes: String::new(),
                    keywords: vec![proj.item_type.clone(), quality.to_string()],
                    tags: vec!["crafted".to_string(), quality.to_string()],
                    related_ids: vec![proj.crafter_id.clone()],
                    created_at_world_time: String::new(),
                    updated_at_world_time: String::new(),
                    ..Default::default()
                };
                let _ = self.upsert_catalog_item(item, "Completed crafting project")?;
            }
            check_opt = Some(check);
        }
        self.db.upsert_crafting_project(&proj)?;
        let ev = self.db.append_event(
            None,
            vec![proj.crafter_id.clone(), proj.id.clone()],
            format!(
                "Crafting '{}' ({}/{}h): {} [{}]",
                proj.item_name,
                proj.hours_completed,
                proj.required_hours,
                proj.status,
                proj.quality
            ),
            EventPayload::DowntimeOrCraftingResolved {
                kind: "resolve_crafting".to_string(),
                actor_id: proj.crafter_id.clone(),
                project_id: Some(proj.id.clone()),
                outcome: format!("{} ({})", proj.status, proj.quality),
            },
        )?;
        self.maybe_compile()?;
        Ok((proj, check_opt, ev))
    }
}
