//! `engine::misc` — moved verbatim from the former `engine.rs` monolith.
use super::*;

impl CampaignEngine {
    pub fn rollback_to_seq(&self, to_seq: i64) -> Result<(PathBuf, CompileReport)> {
        let (backup, file_undos) = self.db.rollback_to_seq(to_seq)?;
        self.invalidate_read_caches();

        // M2: the DB unwind restored pre-rename attachment rows, but the backing
        // files were physically renamed at rename time (L5). Rename the bytes back
        // in their CURRENT directory (preserves legacy public-location layouts for
        // gm_secret files). Chained renames unwind in reverse-collection order.
        for undo in &file_undos {
            let from = self.attachment_file_path(&undo.new_row);
            if !from.exists() {
                continue;
            }
            let Some(dir) = from.parent() else {
                continue;
            };
            let to = dir.join(&undo.old_row.stored_filename);
            if from == to {
                continue;
            }
            if to.exists() {
                eprintln!(
                    "[chronicle] rollback: attachment file {} already exists; leaving {} as-is",
                    to.display(),
                    from.display()
                );
                continue;
            }
            if let Err(e) = std::fs::rename(&from, &to) {
                eprintln!(
                    "[chronicle] rollback: failed renaming attachment file {} -> {}: {e}",
                    from.display(),
                    to.display()
                );
            }
        }

        // M2: rows resurrected from snapshots whose bytes were trashed by a
        // merge/delete get the newest trashed copy restored.
        match self.restore_missing_attachment_files_from_trash() {
            Ok(n) if n > 0 => {
                eprintln!("[chronicle] rollback: restored {n} attachment file(s) from trash")
            }
            Ok(_) => {}
            Err(e) => eprintln!("[chronicle] rollback: attachment trash restore failed: {e}"),
        }

        let report = self.compile_docs()?;
        let _ = prune_orphaned_docs(&self.db, &self.docs_dir())?;
        Ok((backup, report))
    }

    pub fn search_characters_by(
        &self,
        filter: &CharacterSearchFilter,
    ) -> Result<Vec<CharacterProjection>> {
        search_characters(&self.db, filter)
    }

    pub fn search_places_by(&self, filter: &PlaceSearchFilter) -> Result<Vec<PlaceProjection>> {
        search_places(&self.db, filter)
    }

    pub fn search_lore_by(&self, filter: &LoreSearchFilter) -> Result<Vec<LoreEntry>> {
        search_lore_filtered(&self.db, filter)
    }

    pub fn search_events_by(&self, filter: &EventSearchFilter) -> Result<Vec<WorldEvent>> {
        search_events_filtered(&self.db, filter)
    }

    pub fn search_relations_by(&self, filter: &RelationSearchFilter) -> Result<Vec<GraphRelation>> {
        search_relations_filtered(&self.db, filter)
    }

    pub fn search_omni(&self, query: &str, limit_per_kind: usize) -> Result<OmniSearchResult> {
        search_all(&self.db, query, limit_per_kind)
    }

    pub fn upsert_travel_route(&self, route: TravelRoute) -> Result<(TravelRoute, WorldEvent)> {
        let mut norm = route.normalize()?;
        norm.updated_at_world_time = self.db.get_campaign_meta()?.clock.format_short();
        self.db.upsert_travel_route(&norm)?;

        // Also mirror route status onto PlaceCurrent via RouteUpdated when places exist
        let summary = format!(
            "Travel route '{}' ({} {} {}, {:.1} km, status: {}) updated.",
            norm.id,
            norm.from_place_id,
            if norm.bidirectional { "<->" } else { "->" },
            norm.to_place_id,
            norm.distance_km,
            norm.status
        );
        let ev = self.db.append_event(
            Some(norm.from_place_id.clone()),
            vec![
                norm.id.clone(),
                norm.from_place_id.clone(),
                norm.to_place_id.clone(),
            ],
            summary,
            EventPayload::RouteUpdated {
                place_id: norm.from_place_id.clone(),
                route: Route {
                    destination_id: norm.to_place_id.clone(),
                    travel_time: format!("{:.1} km", norm.distance_km),
                    terrain_difficulty: norm.terrain.clone(),
                    status: norm.status.clone(),
                    notes: norm.notes.clone(),
                },
            },
        )?;
        self.maybe_compile()?;
        Ok((norm, ev))
    }

    /// Attempts to satisfy `needed_amount` in `target_currency` by converting other denominations
    /// within the **exact same currency family** (`currency_family`) using `RulesetProfile.currency_rates`.
    /// Preserves 100% exact integer wealth in base units (zero silent creation or loss).
    pub(crate) fn try_make_currency_change(
        &self,
        owner_id: &str,
        target_currency: &str,
        needed_amount: i64,
        now_str: &str,
    ) -> Result<Option<String>> {
        if needed_amount <= 0 {
            return Ok(None);
        }
        let ruleset = self.get_ruleset_profile_or_default(None)?;
        let Some(&target_rate) = ruleset.currency_rates.get(target_currency) else {
            return Ok(None);
        };
        if target_rate <= 0 {
            return Ok(None);
        }
        let fam = currency_family(target_currency);
        let balances = self.db.list_currency_balances(owner_id)?;
        let cur_target_bal = balances.get(target_currency).copied().unwrap_or(0);
        if cur_target_bal >= needed_amount {
            return Ok(None);
        }

        // Gather all other currencies held by `owner_id` in the same family with positive rates
        let mut other_coins: Vec<(String, i64, i64)> = balances
            .iter()
            .filter(|(c, &amt)| {
                amt > 0
                    && c.as_str() != target_currency
                    && currency_family(c) == fam
                    && ruleset.currency_rates.get(c.as_str()).copied().unwrap_or(0) > 0
            })
            .map(|(c, &amt)| {
                let r = ruleset.currency_rates[c.as_str()];
                (c.clone(), amt, r)
            })
            .collect();
        if other_coins.is_empty() {
            return Ok(None);
        }

        let deficit_target = needed_amount - cur_target_bal;
        let deficit_base: i128 = (deficit_target as i128) * (target_rate as i128);
        let other_total_base: i128 = other_coins
            .iter()
            .map(|(_, amt, r)| (*amt as i128) * (*r as i128))
            .sum();
        if other_total_base < deficit_base {
            return Ok(None);
        }

        // Prefer consolidating smaller coins first, then breaking the smallest sufficient higher coin
        other_coins.sort_by_key(|(_, _, r)| *r);
        let mut gathered_base: i128 = 0;
        let mut spent_parts: Vec<String> = Vec::new();
        let mut updated_others: Vec<(String, i64)> = Vec::new();

        for (coin_name, avail, rate) in other_coins {
            if gathered_base >= deficit_base {
                break;
            }
            let still_needed_base = deficit_base - gathered_base;
            let rate_128 = rate as i128;
            let needed_units =
                ((still_needed_base + rate_128 - 1) / rate_128).min(avail as i128) as i64;
            if needed_units > 0 {
                gathered_base += (needed_units as i128) * rate_128;
                updated_others.push((coin_name.clone(), avail - needed_units));
                spent_parts.push(format!("{needed_units} {coin_name}"));
            }
        }

        if gathered_base < deficit_base {
            return Ok(None);
        }

        // Convert gathered_base into as many `target_currency` units as possible, returning any sub-unit remainder in base currency (rate == 1)
        let target_rate_128 = target_rate as i128;
        let added_target = (gathered_base / target_rate_128) as i64;
        let remainder_base = (gathered_base % target_rate_128) as i64;

        let base_unit_key: Option<String> = if remainder_base > 0 {
            let found = ruleset
                .currency_rates
                .iter()
                .find(|(k, &r)| r == 1 && currency_family(k) == fam)
                .map(|(k, _)| k.clone());
            if found.is_none() {
                // Cannot represent remainder without losing value; abort conversion safely
                return Ok(None);
            }
            found
        } else {
            None
        };

        for (coin_name, new_amt) in updated_others {
            self.db
                .set_currency_balance(owner_id, &coin_name, new_amt, now_str)?;
        }
        let new_target_bal = cur_target_bal + added_target;
        self.db
            .set_currency_balance(owner_id, target_currency, new_target_bal, now_str)?;

        let mut recv_parts = vec![format!("+{added_target} {target_currency}")];
        if let Some(ref bkey) = base_unit_key {
            let cur_b = self.db.get_currency_balance(owner_id, bkey)?;
            self.db
                .set_currency_balance(owner_id, bkey, cur_b + remainder_base, now_str)?;
            recv_parts.push(format!("+{remainder_base} {bkey} change"));
        }

        Ok(Some(format!(
            "Auto-exchanged {} -> {}",
            spent_parts.join(" + "),
            recv_parts.join(", ")
        )))
    }

    /// Pure in-memory simulation of `try_make_currency_change` against a cloned balance map.
    /// Used during routine validation so affordability checks never mutate SQLite balances.
    pub(crate) fn simulate_currency_change_in_memory(
        balances: &mut std::collections::BTreeMap<String, i64>,
        ruleset: &RulesetProfile,
        target_currency: &str,
        needed_amount: i64,
    ) -> bool {
        if needed_amount <= 0 {
            return true;
        }
        let cur_target_bal = balances.get(target_currency).copied().unwrap_or(0);
        if cur_target_bal >= needed_amount {
            return true;
        }
        let Some(&target_rate) = ruleset.currency_rates.get(target_currency) else {
            return false;
        };
        if target_rate <= 0 {
            return false;
        }
        let fam = currency_family(target_currency);
        let mut other_coins: Vec<(String, i64, i64)> = balances
            .iter()
            .filter(|(c, &amt)| {
                amt > 0
                    && c.as_str() != target_currency
                    && currency_family(c) == fam
                    && ruleset.currency_rates.get(c.as_str()).copied().unwrap_or(0) > 0
            })
            .map(|(c, &amt)| {
                let r = ruleset.currency_rates[c.as_str()];
                (c.clone(), amt, r)
            })
            .collect();
        if other_coins.is_empty() {
            return false;
        }
        let deficit_target = needed_amount - cur_target_bal;
        let deficit_base: i128 = (deficit_target as i128) * (target_rate as i128);
        let other_total_base: i128 = other_coins
            .iter()
            .map(|(_, amt, r)| (*amt as i128) * (*r as i128))
            .sum();
        if other_total_base < deficit_base {
            return false;
        }
        other_coins.sort_by_key(|(_, _, r)| *r);
        let mut gathered_base: i128 = 0;
        let mut updated_others: Vec<(String, i64)> = Vec::new();
        for (coin_name, avail, rate) in other_coins {
            if gathered_base >= deficit_base {
                break;
            }
            let still_needed_base = deficit_base - gathered_base;
            let rate_128 = rate as i128;
            let needed_units =
                ((still_needed_base + rate_128 - 1) / rate_128).min(avail as i128) as i64;
            if needed_units > 0 {
                gathered_base += (needed_units as i128) * rate_128;
                updated_others.push((coin_name, avail - needed_units));
            }
        }
        if gathered_base < deficit_base {
            return false;
        }
        let target_rate_128 = target_rate as i128;
        let added_target = (gathered_base / target_rate_128) as i64;
        let remainder_base = (gathered_base % target_rate_128) as i64;
        let base_unit_key: Option<String> = if remainder_base > 0 {
            let found = ruleset
                .currency_rates
                .iter()
                .find(|(k, &r)| r == 1 && currency_family(k) == fam)
                .map(|(k, _)| k.clone());
            if found.is_none() {
                return false;
            }
            found
        } else {
            None
        };
        for (coin_name, new_amt) in updated_others {
            balances.insert(coin_name, new_amt);
        }
        balances.insert(target_currency.to_string(), cur_target_bal + added_target);
        if let Some(bkey) = base_unit_key {
            let cur_b = balances.get(&bkey).copied().unwrap_or(0);
            balances.insert(bkey, cur_b + remainder_base);
        }
        true
    }
}
