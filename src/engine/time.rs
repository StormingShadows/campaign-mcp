//! `engine::time` — moved verbatim from the former `engine.rs` monolith.
use super::*;

impl CampaignEngine {
    pub fn advance_time(
        &self,
        minutes: u64,
        global_weather: Option<String>,
        reason: Option<String>,
    ) -> Result<(WorldClock, bool, WorldEvent)> {
        self.advance_time_internal(minutes, global_weather, reason, true)
    }

    pub fn advance_time_no_npc_tick(
        &self,
        minutes: u64,
        global_weather: Option<String>,
        reason: Option<String>,
    ) -> Result<(WorldClock, bool, WorldEvent)> {
        self.advance_time_internal(minutes, global_weather, reason, false)
    }

    pub(crate) fn advance_time_internal(
        &self,
        minutes: u64,
        global_weather: Option<String>,
        reason: Option<String>,
        tick_npc: bool,
    ) -> Result<(WorldClock, bool, WorldEvent)> {
        self.with_deferred_compile(|_| {
            let mut meta = self.db.get_campaign_meta()?;
            let prev_total_hours = meta.clock.total_hours();
            let season_changed = meta.clock.advance(minutes);
            let new_total_hours = meta.clock.total_hours();
            if let Some(w) = global_weather {
                if !w.trim().is_empty() {
                    meta.clock.global_weather = w;
                }
            }
            self.db
                .update_clock_and_session(&meta.clock, meta.current_session)?;

            let now_str = meta.clock.format_short();
            let mut summary = format!(
                "Advanced time by {} min -> {} ({})",
                minutes,
                now_str,
                meta.clock.time_of_day()
            );
            if season_changed {
                summary.push_str(&format!(" [Season changed to {}!]", meta.clock.season));
            }
            if let Some(r) = reason {
                if !r.trim().is_empty() {
                    summary.push_str(&format!(" — {r}"));
                }
            }

            let ev = self.db.append_event(
                None,
                vec![],
                summary,
                EventPayload::TimeAdvanced {
                    minutes,
                    new_clock: meta.clock.clone(),
                    season_changed,
                },
            )?;
            // Auto-tick any time-cadence ProgressClocks & standing CharacterRoutines
            if new_total_hours > prev_total_hours {
                let elapsed_h = new_total_hours - prev_total_hours;
                let _ = self.tick_auto_clocks(prev_total_hours, new_total_hours, &now_str);
                let _ = self.tick_character_routines(prev_total_hours, new_total_hours, &now_str);
                if elapsed_h >= 2 {
                    let _ = self.settle_emotions_over_time(elapsed_h, &now_str);
                }
            }
            // Automatically advance any active/prominent NPC trips & visiting schedules when >= 4 hours pass
            if tick_npc && minutes >= 240 {
                let elapsed_h = (minutes / 60).max(1);
                let seed = (new_total_hours.unsigned_abs())
                    ^ (ev.seq.unsigned_abs().wrapping_mul(0x9E37_79B9));
                let _ = self.tick_npc_movements(elapsed_h, &[], false, seed);
            }
            // Prolonged wear of tight/outgrown garments across 4+ hours causes lingering chafing/soreness
            if minutes >= 240 {
                let elapsed_h = (minutes / 60).max(1);
                if let Ok(all_chars) = self.db.list_character_baselines() {
                    for ch_b in all_chars {
                        let _ = self.sync_apparel_discomfort(&ch_b.id, elapsed_h);
                    }
                }
            }
            self.maybe_compile()?;
            Ok((meta.clock, season_changed, ev))
        })
    }

    pub fn start_new_session(&self, title: &str, summary: &str) -> Result<(u32, WorldEvent)> {
        let mut meta = self.db.get_campaign_meta()?;
        meta.current_session += 1;
        self.db
            .update_clock_and_session(&meta.clock, meta.current_session)?;
        let ev = self.db.append_event(
            None,
            vec![],
            format!("Session {}: {} — {}", meta.current_session, title, summary),
            EventPayload::SessionMarker {
                session_number: meta.current_session,
                title: title.to_string(),
                summary: summary.to_string(),
            },
        )?;
        self.maybe_compile()?;
        Ok((meta.current_session, ev))
    }

    pub fn create_clock(&self, mut clock: ProgressClock) -> Result<(ProgressClock, WorldEvent)> {
        if clock.id.trim().is_empty() {
            clock.id = slugify(&clock.name);
        } else {
            clock.id = slugify(&clock.id);
        }
        clock.segments = clock.segments.max(1);
        clock.filled = clock.filled.clamp(0, clock.segments);
        clock.related_ids = clock.related_ids.into_iter().map(|s| slugify(&s)).collect();
        if clock.cadence_hours.is_some() && clock.last_tick_total_hours.is_none() {
            if let Ok(meta) = self.db.get_campaign_meta() {
                clock.last_tick_total_hours = Some(meta.clock.total_hours());
            }
        }

        self.db.upsert_clock(&clock)?;
        let summary = format!(
            "Clock created: '{}' ({}/{}, {})",
            clock.name, clock.filled, clock.segments, clock.kind
        );
        let ev = self.db.append_event(
            None,
            clock.related_ids.clone(),
            summary,
            EventPayload::ClockCreated {
                clock: clock.clone(),
            },
        )?;
        self.maybe_compile()?;
        Ok((clock, ev))
    }

    pub fn tick_clock(
        &self,
        clock_id: &str,
        delta: i64,
        set_status: Option<String>,
        reason: &str,
    ) -> Result<(ProgressClock, WorldEvent)> {
        let id = slugify(clock_id);
        let mut clock = self
            .db
            .get_clock(&id)?
            .ok_or_else(|| anyhow!("Clock '{id}' not found"))?;
        clock.filled = (clock.filled + delta).clamp(0, clock.segments);
        if let Some(ref st) = set_status {
            clock.status = st.clone();
        } else if clock.filled >= clock.segments {
            clock.status = "completed".to_string();
        }
        self.db.upsert_clock(&clock)?;

        let summary = format!(
            "Clock '{}' ticked {:+} -> {}/{} [{}]{}",
            clock.name,
            delta,
            clock.filled,
            clock.segments,
            clock.status,
            if reason.is_empty() {
                String::new()
            } else {
                format!(" — {reason}")
            }
        );
        let ev = self.db.append_event(
            None,
            clock.related_ids.clone(),
            summary,
            EventPayload::ClockTicked {
                clock_id: id,
                delta,
                set_status,
                reason: reason.to_string(),
            },
        )?;
        self.maybe_compile()?;
        Ok((clock, ev))
    }

    pub(crate) fn tick_auto_clocks(
        &self,
        prev_total_hours: i64,
        new_total_hours: i64,
        now_str: &str,
    ) -> Result<Vec<String>> {
        let mut digests = Vec::new();
        for mut clock in self.db.list_clocks()? {
            if !clock.status.eq_ignore_ascii_case("active") {
                continue;
            }
            let Some(cadence) = clock.cadence_hours.filter(|&h| h > 0) else {
                continue;
            };
            let anchor = clock.last_tick_total_hours.unwrap_or(prev_total_hours);
            if new_total_hours <= anchor {
                continue;
            }
            let elapsed = (new_total_hours - anchor) as u64;
            let cycles = elapsed / cadence;
            if cycles == 0 {
                if clock.last_tick_total_hours.is_none() {
                    clock.last_tick_total_hours = Some(anchor);
                    self.db.upsert_clock(&clock)?;
                }
                continue;
            }

            clock.last_tick_total_hours = Some(anchor + (cycles * cadence) as i64);
            let raw_filled = clock.filled + (cycles as i64);
            let mut filled_triggered = false;
            if raw_filled >= clock.segments {
                filled_triggered = true;
                if clock.auto_reset {
                    clock.filled = raw_filled % clock.segments.max(1);
                    clock.status = "active".to_string();
                } else {
                    clock.filled = clock.segments;
                    clock.status = "completed".to_string();
                }
            } else {
                clock.filled = raw_filled;
            }
            self.db.upsert_clock(&clock)?;

            let summary = format!(
                "Auto-ticked clock '{}' (+{} segment(s)) -> {}/{} [{}]{}",
                clock.name,
                cycles,
                clock.filled,
                clock.segments,
                clock.status,
                if filled_triggered && clock.auto_reset {
                    " [FILLED & AUTO-RESET]"
                } else if filled_triggered {
                    " [COMPLETED!]"
                } else {
                    ""
                }
            );
            let ev = self.db.append_event(
                None,
                clock.related_ids.clone(),
                summary.clone(),
                EventPayload::ClockTicked {
                    clock_id: clock.id.clone(),
                    delta: cycles as i64,
                    set_status: Some(clock.status.clone()),
                    reason: format!("Automatic {cadence}h time-cadence tick"),
                },
            )?;
            if filled_triggered {
                let _ = self.emit_signal(crate::signals::EngineSignal {
                    id: String::new(),
                    dedup_key: format!("clock_filled:{}:{}", clock.id, ev.seq),
                    code: "CLOCK_FILLED".to_string(),
                    severity: "critical".to_string(),
                    category: "clock".to_string(),
                    title: format!(
                        "Clock Filled: '{}' ({}/{})",
                        clock.name, clock.segments, clock.segments
                    ),
                    summary: format!(
                        "Timed clock '{}' reached completion at {now_str}! {}",
                        clock.name,
                        if clock.consequence_on_fill.is_empty() {
                            clock.description.as_str()
                        } else {
                            clock.consequence_on_fill.as_str()
                        }
                    ),
                    entity_ids: clock.related_ids.clone(),
                    location_id: None,
                    suggested_actions: vec![format!(
                        "Enact consequence for '{}' in scene.",
                        clock.name
                    )],
                    visibility: "gm_secret".to_string(),
                    status: "active".to_string(),
                    source_event_seq: Some(ev.seq),
                    created_at_world_time: now_str.to_string(),
                    updated_at_world_time: now_str.to_string(),
                });
            }
            digests.push(summary);
        }
        Ok(digests)
    }
}
