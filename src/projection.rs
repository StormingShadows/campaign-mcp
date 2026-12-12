use crate::db::CampaignDb;
use crate::models::{
    CharacterBaseline, CharacterCurrent, CharacterProjection, EventPayload, PlaceBaseline,
    PlaceCurrent, PlaceProjection, ResourcePool, WorldClock, WorldEvent,
};
use anyhow::{anyhow, Result};
use std::collections::BTreeMap;

/// Deterministically projects a Character's live status from its immutable baseline
/// plus all events affecting it (optionally capped at `as_of_seq`).
pub fn project_character(
    baseline: &CharacterBaseline,
    events: &[WorldEvent],
) -> CharacterProjection {
    let mut current = fresh_character_current(baseline);

    let mut relevant_events = Vec::new();

    for ev in events {
        if !character_event_relevant(ev, &baseline.id) {
            continue;
        }

        current.last_event_seq = ev.seq;
        current.last_world_time = ev.world_time.clone();
        relevant_events.push(ev.clone());

        apply_character_payload(&mut current, &ev.payload);
    }

    CharacterProjection {
        baseline: baseline.clone(),
        current,
        event_log: relevant_events,
    }
}

/// The `CharacterCurrent` state a freshly created character starts from (before any
/// event is applied) — the fold seed shared by full replay and materialization.
fn fresh_character_current(baseline: &CharacterBaseline) -> CharacterCurrent {
    CharacterCurrent {
        id: baseline.id.clone(),
        name: baseline.name.clone(),
        alive_status: "Active".to_string(),
        current_location: baseline.initial_location.clone(),
        stats: baseline.initial_stats.clone(),
        resources: baseline.initial_resources.clone(),
        conditions: Vec::new(),
        equipment: baseline.initial_equipment.clone(),
        skills: baseline.initial_skills.clone(),
        techniques: baseline.initial_techniques.clone(),
        active_goals: baseline.initial_goals.clone(),
        completed_goals: Vec::new(),
        last_event_seq: 0,
        last_world_time: baseline.created_at_world_time.clone(),
    }
}

/// True when `ev` participates in the character projection fold for `char_id`.
/// Mirrors the exact-id filter `project_character` has always used; alias
/// resolution of `affected_entities` to canonical ids is the caller's concern
/// (see `project_characters_bucketed` and the M5 tail bucketing).
fn character_event_relevant(ev: &WorldEvent, char_id: &str) -> bool {
    ev.affected_entities.iter().any(|e| e == char_id)
        || event_targets_character(&ev.payload, char_id)
}

/// Applies one event payload to a live `CharacterCurrent` — the single source of
/// truth for character state transitions, shared by the full-replay fold
/// (`project_character`) and the M5 incremental tail application.
fn apply_character_payload(current: &mut CharacterCurrent, payload: &EventPayload) {
    match payload {
        EventPayload::CharacterMoved {
            character_id,
            to_place,
            ..
        } if character_id == &current.id => {
            current.current_location = Some(to_place.clone());
        }
        EventPayload::ResourceChanged {
            character_id,
            resource,
            delta,
            set_current,
            set_max,
            unit,
            recharge,
            remove,
            ..
        } if character_id == &current.id => {
            if *remove {
                current.resources.remove(resource);
            } else {
                let entry = current
                    .resources
                    .entry(resource.clone())
                    .or_insert_with(|| ResourcePool {
                        current: 0,
                        max: 100,
                        unit: unit.clone().unwrap_or_default(),
                        recharge: recharge.clone(),
                    });
                if let Some(u) = unit {
                    if !u.is_empty() {
                        entry.unit = u.clone();
                    }
                }
                if let Some(rc) = recharge {
                    if rc.trim().is_empty() {
                        entry.recharge = None;
                    } else {
                        entry.recharge = Some(rc.trim().to_ascii_lowercase());
                    }
                }
                if let Some(new_max) = set_max {
                    entry.max = *new_max;
                }
                if let Some(val) = set_current {
                    entry.current = *val;
                } else if let Some(d) = delta {
                    entry.current = entry.current.saturating_add(*d);
                }
                if entry.max > 0 && entry.current > entry.max {
                    entry.current = entry.max;
                }
                if entry.current < 0 {
                    entry.current = 0;
                }
            }
        }
        EventPayload::StatChanged {
            character_id,
            stat,
            delta,
            set_value,
            ..
        } if character_id == &current.id => {
            let entry = current.stats.entry(stat.clone()).or_insert(0);
            if let Some(val) = set_value {
                *entry = *val;
            } else if let Some(d) = delta {
                *entry = entry.saturating_add(*d);
            }
        }
        EventPayload::CharacterStatusChanged {
            character_id,
            alive_status,
            ..
        } if character_id == &current.id => {
            current.alive_status = alive_status.clone();
        }
        EventPayload::ConditionAdded {
            character_id,
            condition,
        } if character_id == &current.id => {
            if let Some(existing) = current
                .conditions
                .iter_mut()
                .find(|c| c.name.eq_ignore_ascii_case(&condition.name))
            {
                *existing = condition.clone();
            } else {
                current.conditions.push(condition.clone());
            }
        }
        EventPayload::ConditionRemoved {
            character_id,
            condition_name,
            ..
        } if character_id == &current.id => {
            current
                .conditions
                .retain(|c| !c.name.eq_ignore_ascii_case(condition_name));
        }
        EventPayload::ItemAcquired { character_id, item } if character_id == &current.id => {
            if let Some(existing) = current
                .equipment
                .iter_mut()
                .find(|i| i.name.eq_ignore_ascii_case(&item.name))
            {
                existing.quantity += item.quantity;
                if item.equipped {
                    existing.equipped = true;
                }
                if item.slot.is_some() {
                    existing.slot = item.slot.clone();
                }
                if !item.description.is_empty() {
                    existing.description = item.description.clone();
                }
                if item.durability.is_some() {
                    existing.durability = item.durability.clone();
                }
                if !item.tags.is_empty() {
                    for t in &item.tags {
                        if !existing.tags.iter().any(|et| et.eq_ignore_ascii_case(t)) {
                            existing.tags.push(t.clone());
                        }
                    }
                }
                if !item.garment_measurements.is_empty() {
                    for (mk, mv) in &item.garment_measurements {
                        if mv.trim().is_empty() {
                            existing.garment_measurements.remove(mk);
                        } else {
                            existing
                                .garment_measurements
                                .insert(mk.clone(), mv.trim().to_string());
                        }
                    }
                }
                if !item.garment_cut.trim().is_empty() {
                    existing.garment_cut = item.garment_cut.trim().to_string();
                }
                if !item.garment_taper.trim().is_empty() {
                    existing.garment_taper = item.garment_taper.trim().to_string();
                }
            } else {
                current.equipment.push(item.clone());
            }
        }
        EventPayload::ItemRemoved {
            character_id,
            item_name,
            quantity,
            ..
        } if character_id == &current.id => {
            if let Some(existing) = current
                .equipment
                .iter_mut()
                .find(|i| i.name.eq_ignore_ascii_case(item_name))
            {
                // Guard: a hand-crafted event with a negative quantity must never
                // *increase* an item stack (item duplication).
                if *quantity > 0 {
                    existing.quantity -= *quantity;
                }
            }
            current.equipment.retain(|i| i.quantity > 0);
        }
        EventPayload::ItemEquipped {
            character_id,
            item_name,
            slot,
            equipped,
        } if character_id == &current.id => {
            if let Some(existing) = current
                .equipment
                .iter_mut()
                .find(|i| i.name.eq_ignore_ascii_case(item_name))
            {
                existing.equipped = *equipped;
                if slot.is_some() {
                    existing.slot = slot.clone();
                }
            }
        }
        EventPayload::ItemTagsUpdated {
            character_id,
            item_name,
            add_tags,
            remove_tags,
            replace_tags,
            ..
        } if character_id == &current.id => {
            if let Some(existing) = current
                .equipment
                .iter_mut()
                .find(|i| i.name.eq_ignore_ascii_case(item_name))
            {
                if let Some(ref rep) = replace_tags {
                    existing.tags = crate::models::normalize_item_tags(rep);
                } else {
                    existing.tags = crate::models::normalize_item_tags(&existing.tags);
                }
                if !remove_tags.is_empty() {
                    let rem_norm = crate::models::normalize_item_tags(remove_tags);
                    existing.tags.retain(|t| !rem_norm.iter().any(|r| r == t));
                }
                if !add_tags.is_empty() {
                    for t in crate::models::normalize_item_tags(add_tags) {
                        if !existing.tags.iter().any(|e| e == &t) {
                            existing.tags.push(t);
                        }
                    }
                }
            }
        }
        EventPayload::SkillUpdated {
            character_id,
            skill,
        } if character_id == &current.id => {
            if let Some(existing) = current
                .skills
                .iter_mut()
                .find(|s| s.name.eq_ignore_ascii_case(&skill.name))
            {
                *existing = skill.clone();
            } else {
                current.skills.push(skill.clone());
            }
        }
        EventPayload::SkillRemoved {
            character_id,
            skill_name,
            ..
        } if character_id == &current.id => {
            current
                .skills
                .retain(|s| !s.name.eq_ignore_ascii_case(skill_name));
        }
        EventPayload::TechniqueUpdated {
            character_id,
            technique,
        } if character_id == &current.id => {
            if let Some(existing) = current
                .techniques
                .iter_mut()
                .find(|t| t.name.eq_ignore_ascii_case(&technique.name))
            {
                *existing = technique.clone();
            } else {
                current.techniques.push(technique.clone());
            }
        }
        EventPayload::TechniqueRemoved {
            character_id,
            technique_name,
            ..
        } if character_id == &current.id => {
            current
                .techniques
                .retain(|t| !t.name.eq_ignore_ascii_case(technique_name));
        }
        EventPayload::TechniqueUsed {
            character_id,
            technique_name,
            world_hours,
            encounter_id,
            encounter_round,
            ..
        } if character_id == &current.id => {
            if let Some(tech) = current
                .techniques
                .iter_mut()
                .find(|t| t.name.eq_ignore_ascii_case(technique_name))
            {
                tech.last_used_world_hours = Some(*world_hours);
                if let (Some(eid), Some(rnd)) = (encounter_id.as_ref(), encounter_round) {
                    tech.last_used_encounter_round = Some((eid.clone(), *rnd));
                }
            }
        }
        EventPayload::GoalUpdated {
            character_id,
            goal,
            completed,
        } if character_id == &current.id => {
            if *completed {
                current
                    .active_goals
                    .retain(|g| !g.eq_ignore_ascii_case(goal));
                if !current
                    .completed_goals
                    .iter()
                    .any(|g| g.eq_ignore_ascii_case(goal))
                {
                    current.completed_goals.push(goal.clone());
                }
            } else if !current
                .active_goals
                .iter()
                .any(|g| g.eq_ignore_ascii_case(goal))
            {
                current.active_goals.push(goal.clone());
            }
        }
        _ => {}
    }
}

/// Deterministically projects a Place's live status from its baseline, world events,
/// current world clock, and the list of characters currently located there.
pub fn project_place(
    baseline: &PlaceBaseline,
    events: &[WorldEvent],
    world_clock: &WorldClock,
    present_characters: Vec<String>,
) -> PlaceProjection {
    let mut current = fresh_place_current(baseline, world_clock, present_characters);

    let mut relevant_events = Vec::new();

    for ev in events {
        if !place_event_relevant(ev, &baseline.id) {
            continue;
        }

        current.last_event_seq = ev.seq;
        current.last_world_time = ev.world_time.clone();
        relevant_events.push(ev.clone());

        apply_place_payload(&mut current, &ev.payload);
    }

    PlaceProjection {
        baseline: baseline.clone(),
        current,
        event_log: relevant_events,
    }
}

/// The `PlaceCurrent` state a place starts from — the fold seed shared by full
/// replay and the M5 incremental path.
fn fresh_place_current(
    baseline: &PlaceBaseline,
    world_clock: &WorldClock,
    present_characters: Vec<String>,
) -> PlaceCurrent {
    PlaceCurrent {
        id: baseline.id.clone(),
        name: baseline.name.clone(),
        current_season: world_clock.season.clone(),
        current_weather: if baseline.initial_weather.is_empty() {
            world_clock.global_weather.clone()
        } else {
            baseline.initial_weather.clone()
        },
        controlling_faction: baseline.initial_faction.clone(),
        danger_level: baseline.initial_danger_level.clone(),
        active_conditions: Vec::new(),
        landmarks: baseline.places_of_significance.clone(),
        routes: baseline.routes.clone(),
        present_characters,
        last_event_seq: 0,
        last_world_time: baseline.created_at_world_time.clone(),
    }
}

/// True when `ev` participates in the place projection fold for `place_id`
/// (location linkage, affected-entity linkage, or payload targeting).
fn place_event_relevant(ev: &WorldEvent, place_id: &str) -> bool {
    ev.location_id.as_deref() == Some(place_id)
        || ev.affected_entities.iter().any(|e| e == place_id)
        || event_targets_place(&ev.payload, place_id)
}

/// Applies one event payload to a live `PlaceCurrent` — the single source of truth
/// for place state transitions, shared by the full-replay fold (`project_place`)
/// and the M5 incremental tail application.
fn apply_place_payload(current: &mut PlaceCurrent, payload: &EventPayload) {
    match payload {
        EventPayload::PlaceWeatherChanged {
            place_id, weather, ..
        } if place_id == &current.id => {
            current.current_weather = weather.clone();
        }
        EventPayload::PlaceConditionChanged {
            place_id,
            condition,
            active,
            ..
        } if place_id == &current.id => {
            if *active {
                if !current
                    .active_conditions
                    .iter()
                    .any(|c| c.eq_ignore_ascii_case(condition))
                {
                    current.active_conditions.push(condition.clone());
                }
            } else {
                current
                    .active_conditions
                    .retain(|c| !c.eq_ignore_ascii_case(condition));
            }
        }
        EventPayload::PlaceControlChanged {
            place_id,
            faction,
            danger_level,
            ..
        } if place_id == &current.id => {
            if faction.is_some() {
                current.controlling_faction = faction.clone();
            }
            if let Some(d) = danger_level {
                current.danger_level = d.clone();
            }
        }
        EventPayload::LandmarkUpdated { place_id, landmark } if place_id == &current.id => {
            if let Some(existing) = current
                .landmarks
                .iter_mut()
                .find(|l| l.name.eq_ignore_ascii_case(&landmark.name))
            {
                *existing = landmark.clone();
            } else {
                current.landmarks.push(landmark.clone());
            }
        }
        EventPayload::RouteUpdated { place_id, route } if place_id == &current.id => {
            if let Some(existing) = current
                .routes
                .iter_mut()
                .find(|r| r.destination_id.eq_ignore_ascii_case(&route.destination_id))
            {
                *existing = route.clone();
            } else {
                current.routes.push(route.clone());
            }
        }
        _ => {}
    }
}

/// Resolves an entity ID through the rename/merge alias map (single hop — aliases are
/// flattened transitively at write time).
fn resolve_alias<'a>(
    id: &'a str,
    aliases: &'a std::collections::HashMap<String, String>,
) -> &'a str {
    aliases.get(id).map(|s| s.as_str()).unwrap_or(id)
}

// =========================================================================
// M5: persistent materialized projections.
//
// `load_all_character_projections(db, None)` used to replay the ENTIRE event
// ledger on every call (after every mutation — the engine watermark cache only
// helps between mutations). The persistent `projections` + `projection_watermark`
// tables (see `db.rs`) now hold each entity's folded `CharacterCurrent` /
// `PlaceCurrent` plus the seq list of the events that fed it. Reads:
//
//   1. load the materialized rows and the watermark `w`,
//   2. load ONLY the tail (events with seq > w),
//   3. re-fold just the entities the tail touches (plus entities whose baseline
//      row changed without an event, new entities, and removed entities),
//   4. persist the touched rows and advance the watermark.
//
// Any inconsistency (missing rows, schema drift, unparsable JSON, a watermark
// ahead of the ledger after a rollback/restore) falls back to one full replay
// which re-materializes everything — the cache is always derivable, never
// authoritative. Point-in-time queries (`as_of_seq`) always use the full replay.
// =========================================================================

pub const PROJECTION_SCHEMA_VERSION: i64 = 1;
const CHAR_KIND: &str = "character";
const PLACE_KIND: &str = "place";

/// Live character state without the event log — what the world simulation,
/// autonomy ticks, signals and search actually consume. O(tail) after the first
/// materializing read instead of O(full ledger).
#[derive(Debug, Clone)]
pub struct CharacterStateView {
    pub baseline: CharacterBaseline,
    pub current: CharacterCurrent,
}

/// Live place state without the event log (see `CharacterStateView`).
#[derive(Debug, Clone)]
pub struct PlaceStateView {
    pub baseline: PlaceBaseline,
    pub current: PlaceCurrent,
}

fn parse_seq_list(json: &str) -> Option<Vec<i64>> {
    serde_json::from_str(json).ok()
}

/// Loads and validates the materialized rows for a kind. `Err`/`None` semantics:
/// returns `Ok(None)` when materialization is unusable (no watermark, schema
/// drift, watermark ahead of the ledger, or an unparsable row) so the caller can
/// fall back to a full replay.
#[allow(clippy::type_complexity)]
fn load_mat_rows<T>(
    db: &CampaignDb,
    kind: &str,
    max_seq: i64,
    parse_state: impl Fn(&str) -> Option<T>,
) -> Result<Option<(i64, String, BTreeMap<String, (String, T, Vec<i64>)>)>> {
    let Some((wm_seq, wm_ver, ctx_json)) = db.projection_watermark(kind)? else {
        return Ok(None);
    };
    if wm_ver != PROJECTION_SCHEMA_VERSION || wm_seq > max_seq {
        return Ok(None);
    }
    let mut rows = BTreeMap::new();
    for (id, baseline_json, state_json, seqs_json) in db.load_projection_rows(kind)? {
        let Some(state) = parse_state(&state_json) else {
            return Ok(None);
        };
        let Some(seqs) = parse_seq_list(&seqs_json) else {
            return Ok(None);
        };
        rows.insert(id, (baseline_json, state, seqs));
    }
    Ok(Some((wm_seq, ctx_json, rows)))
}

/// Buckets tail events to the canonical ids the full replay's bucketing would
/// assign them to (alias-resolved `affected_entities` + payload targets),
/// restricted to `known` ids.
fn bucket_tail<'a>(
    tail: &'a [WorldEvent],
    known: &std::collections::BTreeSet<String>,
    aliases: &std::collections::HashMap<String, String>,
    char_targets: bool,
) -> BTreeMap<String, Vec<&'a WorldEvent>> {
    let mut out: BTreeMap<String, Vec<&WorldEvent>> = BTreeMap::new();
    for ev in tail {
        let mut touched: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
        if !char_targets {
            if let Some(ref lid) = ev.location_id {
                let canon = resolve_alias(lid, aliases);
                if known.contains(canon) {
                    touched.insert(canon.to_string());
                }
            }
        }
        for eid in &ev.affected_entities {
            let canon = resolve_alias(eid, aliases);
            if known.contains(canon) {
                touched.insert(canon.to_string());
            }
        }
        let payload_targets: Vec<&str> = if char_targets {
            payload_character_target(&ev.payload).into_iter().collect()
        } else {
            payload_place_targets(&ev.payload)
        };
        for pid in payload_targets {
            let canon = resolve_alias(pid, aliases);
            if known.contains(canon) {
                touched.insert(canon.to_string());
            }
        }
        for id in touched {
            out.entry(id).or_default().push(ev);
        }
    }
    out
}

/// Normalizes a seq list for persistence: ascending, deduplicated.
fn normalize_seqs(seqs: &mut Vec<i64>) {
    seqs.sort_unstable();
    seqs.dedup();
}

pub fn load_all_character_projections(
    db: &CampaignDb,
    as_of_seq: Option<i64>,
) -> Result<BTreeMap<String, CharacterProjection>> {
    if as_of_seq.is_some() {
        return replay_all_character_projections(db, as_of_seq);
    }
    let states = compute_character_states(db)?;
    // Hydrate every entity's event log from the stored seq lists in batched
    // queries (the full-log API contract is unchanged).
    let mut all_seqs: Vec<i64> = Vec::new();
    for st in states.values() {
        all_seqs.extend_from_slice(&st.seqs);
    }
    let bodies = db.list_events_by_seqs(&all_seqs)?;
    let by_seq: BTreeMap<i64, &WorldEvent> = bodies.iter().map(|e| (e.seq, e)).collect();
    Ok(states
        .into_iter()
        .map(|(id, st)| {
            let event_log = st
                .seqs
                .iter()
                .filter_map(|s| by_seq.get(s).map(|e| (*e).clone()))
                .collect();
            (
                id,
                CharacterProjection {
                    baseline: st.baseline,
                    current: st.current,
                    event_log,
                },
            )
        })
        .collect())
}

/// Full-ledger replay (the pre-M5 implementation, verbatim semantics).
fn replay_all_character_projections(
    db: &CampaignDb,
    as_of_seq: Option<i64>,
) -> Result<BTreeMap<String, CharacterProjection>> {
    let baselines = db.list_character_baselines()?;
    let events = match as_of_seq {
        Some(seq) => db.list_events_up_to(seq)?,
        None => db.list_all_events()?,
    };
    // Events recorded before a rename/merge still reference the old ID; alias mapping
    // re-attaches them to the entity's current (canonical) projection.
    let aliases = db.list_entity_aliases().unwrap_or_default();
    Ok(project_characters_bucketed(&baselines, &events, &aliases))
}

/// O(tail) character states for simulation/autonomy/search consumers.
pub fn load_all_character_states(db: &CampaignDb) -> Result<BTreeMap<String, CharacterStateView>> {
    Ok(compute_character_states(db)?
        .into_iter()
        .map(|(id, st)| {
            (
                id,
                CharacterStateView {
                    baseline: st.baseline,
                    current: st.current,
                },
            )
        })
        .collect())
}

struct CharStateInternal {
    baseline: CharacterBaseline,
    current: CharacterCurrent,
    seqs: Vec<i64>,
}

/// The materializing character state loader: tries the incremental path and
/// falls back to (and persists) a full replay.
fn compute_character_states(db: &CampaignDb) -> Result<BTreeMap<String, CharStateInternal>> {
    let max_seq = db.max_event_seq()?;
    match try_materialized_character_states(db, max_seq) {
        Ok(Some(map)) => Ok(map),
        Ok(None) | Err(_) => {
            let map = replay_all_character_projections(db, None)?;
            let out: BTreeMap<String, CharStateInternal> = map
                .iter()
                .map(|(id, p)| {
                    (
                        id.clone(),
                        CharStateInternal {
                            baseline: p.baseline.clone(),
                            current: p.current.clone(),
                            seqs: p.event_log.iter().map(|e| e.seq).collect(),
                        },
                    )
                })
                .collect();
            if let Err(e) = persist_character_snapshot(db, max_seq, &out) {
                eprintln!("[chronicle] projection materialization persist failed: {e}");
            }
            Ok(out)
        }
    }
}

fn persist_character_snapshot(
    db: &CampaignDb,
    seq: i64,
    map: &BTreeMap<String, CharStateInternal>,
) -> Result<()> {
    let mut upserts = Vec::with_capacity(map.len());
    for (id, st) in map {
        let mut seqs = st.seqs.clone();
        normalize_seqs(&mut seqs);
        upserts.push((
            id.clone(),
            serde_json::to_string(&st.baseline)?,
            serde_json::to_string(&st.current)?,
            serde_json::to_string(&seqs)?,
        ));
    }
    db.save_projection_state(
        CHAR_KIND,
        seq,
        PROJECTION_SCHEMA_VERSION,
        "{}",
        &upserts,
        &[],
    )
}

/// The incremental path. Returns `Ok(None)` whenever the materialized state
/// cannot be advanced safely (caller falls back to full replay).
fn try_materialized_character_states(
    db: &CampaignDb,
    max_seq: i64,
) -> Result<Option<BTreeMap<String, CharStateInternal>>> {
    let Some((wm_seq, _ctx, rows)) = load_mat_rows(db, CHAR_KIND, max_seq, |s| {
        serde_json::from_str::<CharacterCurrent>(s).ok()
    })?
    else {
        return Ok(None);
    };
    let baselines = db.list_character_baselines()?;
    let tail = if wm_seq < max_seq {
        db.list_events_after(wm_seq)?
    } else {
        Vec::new()
    };
    let aliases = if tail.is_empty() {
        std::collections::HashMap::new()
    } else {
        db.list_entity_aliases().unwrap_or_default()
    };

    let mut known: std::collections::BTreeSet<String> = rows.keys().cloned().collect();
    for b in &baselines {
        known.insert(b.id.clone());
    }
    let buckets = bucket_tail(&tail, &known, &aliases, true);

    // Entities whose CharacterCreated event is in the tail: brand new, all their
    // events are post-watermark, so folding the tail bucket reproduces the replay.
    let mut created_in_tail: std::collections::BTreeSet<&str> = std::collections::BTreeSet::new();
    for ev in &tail {
        if let EventPayload::CharacterCreated { character_id } = &ev.payload {
            created_in_tail.insert(character_id.as_str());
        }
    }

    let mut out: BTreeMap<String, CharStateInternal> = BTreeMap::new();
    let mut dirty: Vec<(String, String, String, String)> = Vec::new();
    let mut removed: Vec<String> = Vec::new();

    for b in &baselines {
        let baseline_json = serde_json::to_string(b)?;
        let bucket = buckets.get(&b.id);
        let row = rows.get(&b.id);

        // Computes this entity's new (state, seqs, changed) triple; None = cannot
        // advance incrementally.
        let advanced: Option<(CharacterCurrent, Vec<i64>, bool)> = match row {
            None => {
                if created_in_tail.contains(b.id.as_str()) {
                    let evs: Vec<WorldEvent> = bucket
                        .map(|v| v.iter().map(|e| (*e).clone()).collect())
                        .unwrap_or_default();
                    let proj = project_character(b, &evs);
                    Some((
                        proj.current,
                        proj.event_log.iter().map(|e| e.seq).collect(),
                        true,
                    ))
                } else {
                    // A rename target with no row of its own: its pre-rename
                    // history lives under one of its alias rows.
                    let source_row = aliases
                        .iter()
                        .filter(|(_, canon)| canon.as_str() == b.id.as_str())
                        .find_map(|(alias, _)| rows.get(alias));
                    match (source_row, bucket) {
                        (Some((_, _, src_seqs)), _) => {
                            let mut evs = db.list_events_by_seqs(src_seqs)?;
                            if let Some(v) = bucket {
                                evs.extend(v.iter().map(|e| (*e).clone()));
                            }
                            let proj = project_character(b, &evs);
                            Some((
                                proj.current,
                                proj.event_log.iter().map(|e| e.seq).collect(),
                                true,
                            ))
                        }
                        (None, Some(_)) => {
                            // Renamed very recently with no prior materialization
                            // under any alias: fold the tail only if the entity was
                            // created in the tail (covered above); otherwise we
                            // cannot know its full history — full replay.
                            None
                        }
                        (None, None) => {
                            // No row, no tail events, not created in tail: the row
                            // set is inconsistent (e.g. rows wiped mid-watermark).
                            None
                        }
                    }
                }
            }
            Some((row_baseline_json, row_current, row_seqs)) => {
                if row_baseline_json != &baseline_json {
                    // Baseline edited without a touching event (baseline edits,
                    // snapshot restores): re-fold from the CURRENT baseline over
                    // the entity's full known history + tail.
                    let mut evs = db.list_events_by_seqs(row_seqs)?;
                    if let Some(v) = bucket {
                        evs.extend(v.iter().map(|e| (*e).clone()));
                    }
                    let proj = project_character(b, &evs);
                    Some((
                        proj.current,
                        proj.event_log.iter().map(|e| e.seq).collect(),
                        true,
                    ))
                } else if let Some(v) = bucket {
                    // The common post-mutation case: apply the tail incrementally.
                    let mut current = row_current.clone();
                    let mut seqs = row_seqs.clone();
                    for ev in v {
                        if character_event_relevant(ev, &b.id) {
                            current.last_event_seq = ev.seq;
                            current.last_world_time = ev.world_time.clone();
                            apply_character_payload(&mut current, &ev.payload);
                            seqs.push(ev.seq);
                        }
                    }
                    Some((current, seqs, true))
                } else {
                    // Untouched: reuse the stored state verbatim.
                    Some((row_current.clone(), row_seqs.clone(), false))
                }
            }
        };
        let Some((current, mut seqs, changed)) = advanced else {
            return Ok(None);
        };
        normalize_seqs(&mut seqs);
        if changed {
            dirty.push((
                b.id.clone(),
                baseline_json,
                serde_json::to_string(&current)?,
                serde_json::to_string(&seqs)?,
            ));
        }
        out.insert(
            b.id.clone(),
            CharStateInternal {
                baseline: b.clone(),
                current,
                seqs,
            },
        );
    }

    // Rows for entities whose baseline is gone (deleted / renamed-away).
    for id in rows.keys() {
        if !out.contains_key(id) {
            removed.push(id.clone());
        }
    }

    if !dirty.is_empty() || !removed.is_empty() || wm_seq != max_seq {
        db.save_projection_state(
            CHAR_KIND,
            max_seq,
            PROJECTION_SCHEMA_VERSION,
            "{}",
            &dirty,
            &removed,
        )?;
    }
    Ok(Some(out))
}

fn project_characters_bucketed(
    baselines: &[CharacterBaseline],
    events: &[WorldEvent],
    aliases: &std::collections::HashMap<String, String>,
) -> BTreeMap<String, CharacterProjection> {
    let mut buckets: std::collections::HashMap<String, Vec<usize>> =
        std::collections::HashMap::with_capacity(baselines.len());
    for b in baselines {
        buckets.insert(b.id.clone(), Vec::new());
    }
    for (idx, ev) in events.iter().enumerate() {
        let mut touched: std::collections::HashSet<&str> = std::collections::HashSet::new();
        for eid in &ev.affected_entities {
            let canonical = resolve_alias(eid.as_str(), aliases);
            if buckets.contains_key(canonical) {
                touched.insert(canonical);
            }
        }
        if let Some(cid) = payload_character_target(&ev.payload) {
            let canonical = resolve_alias(cid, aliases);
            if buckets.contains_key(canonical) {
                touched.insert(canonical);
            }
        }
        for cid in touched {
            if let Some(vec) = buckets.get_mut(cid) {
                vec.push(idx);
            }
        }
    }

    let mut map = BTreeMap::new();
    for b in baselines {
        let slice_events: Vec<WorldEvent> = buckets
            .get(&b.id)
            .map(|idxs| idxs.iter().map(|&i| events[i].clone()).collect())
            .unwrap_or_default();
        let proj = project_character(b, &slice_events);
        map.insert(b.id.clone(), proj);
    }
    map
}

pub fn load_character_projection(
    db: &CampaignDb,
    character_id: &str,
    as_of_seq: Option<i64>,
) -> Result<CharacterProjection> {
    let baseline = db
        .get_character_baseline(character_id)?
        .ok_or_else(|| anyhow!("Character '{character_id}' not found"))?;
    let events = match as_of_seq {
        Some(seq) => db.list_events_up_to(seq)?,
        None => db.list_events_for_entity(character_id)?,
    };
    Ok(project_character(&baseline, &events))
}

pub fn load_all_place_projections(
    db: &CampaignDb,
    as_of_seq: Option<i64>,
) -> Result<BTreeMap<String, PlaceProjection>> {
    if as_of_seq.is_some() {
        return replay_all_place_projections(db, as_of_seq);
    }
    let states = compute_place_states(db)?;
    let mut all_seqs: Vec<i64> = Vec::new();
    for st in states.values() {
        all_seqs.extend_from_slice(&st.seqs);
    }
    let bodies = db.list_events_by_seqs(&all_seqs)?;
    let by_seq: BTreeMap<i64, &WorldEvent> = bodies.iter().map(|e| (e.seq, e)).collect();
    Ok(states
        .into_iter()
        .map(|(id, st)| {
            let event_log = st
                .seqs
                .iter()
                .filter_map(|s| by_seq.get(s).map(|e| (*e).clone()))
                .collect();
            (
                id,
                PlaceProjection {
                    baseline: st.baseline,
                    current: st.current,
                    event_log,
                },
            )
        })
        .collect())
}

/// Full-ledger replay (the pre-M5 implementation, verbatim semantics).
fn replay_all_place_projections(
    db: &CampaignDb,
    as_of_seq: Option<i64>,
) -> Result<BTreeMap<String, PlaceProjection>> {
    let meta = db.get_campaign_meta()?;
    let char_baselines = db.list_character_baselines()?;
    let place_baselines = db.list_place_baselines()?;
    let events = match as_of_seq {
        Some(seq) => db.list_events_up_to(seq)?,
        None => db.list_all_events()?,
    };
    let aliases = db.list_entity_aliases().unwrap_or_default();

    let char_projections = project_characters_bucketed(&char_baselines, &events, &aliases);

    // Derive world clock at as_of_seq if needed
    let mut clock = meta.clock.clone();
    if as_of_seq.is_some() {
        for ev in &events {
            if let EventPayload::TimeAdvanced { new_clock, .. } = &ev.payload {
                clock = new_clock.clone();
            }
        }
    }

    let mut place_buckets: std::collections::HashMap<String, Vec<usize>> =
        std::collections::HashMap::with_capacity(place_baselines.len());
    let mut present_by_place: std::collections::HashMap<String, Vec<String>> =
        std::collections::HashMap::with_capacity(place_baselines.len());
    for pb in &place_baselines {
        place_buckets.insert(pb.id.clone(), Vec::new());
        present_by_place.insert(pb.id.clone(), Vec::new());
    }
    for cp in char_projections.values() {
        if let Some(ref loc) = cp.current.current_location {
            if let Some(list) = present_by_place.get_mut(loc.as_str()) {
                list.push(cp.baseline.id.clone());
            }
        }
    }

    for (idx, ev) in events.iter().enumerate() {
        let mut touched: std::collections::HashSet<&str> = std::collections::HashSet::new();
        if let Some(ref lid) = ev.location_id {
            let canonical = resolve_alias(lid.as_str(), &aliases);
            if place_buckets.contains_key(canonical) {
                touched.insert(canonical);
            }
        }
        for eid in &ev.affected_entities {
            let canonical = resolve_alias(eid.as_str(), &aliases);
            if place_buckets.contains_key(canonical) {
                touched.insert(canonical);
            }
        }
        for pid in payload_place_targets(&ev.payload) {
            let canonical = resolve_alias(pid, &aliases);
            if place_buckets.contains_key(canonical) {
                touched.insert(canonical);
            }
        }
        for pid in touched {
            if let Some(vec) = place_buckets.get_mut(pid) {
                vec.push(idx);
            }
        }
    }

    let mut map = BTreeMap::new();
    for pb in place_baselines {
        let mut present = present_by_place.remove(&pb.id).unwrap_or_default();
        present.sort();
        let slice_events: Vec<WorldEvent> = place_buckets
            .get(&pb.id)
            .map(|idxs| idxs.iter().map(|&i| events[i].clone()).collect())
            .unwrap_or_default();
        let proj = project_place(&pb, &slice_events, &clock, present);
        map.insert(pb.id.clone(), proj);
    }
    Ok(map)
}

/// O(tail) place states for simulation/autonomy/search consumers.
pub fn load_all_place_states(db: &CampaignDb) -> Result<BTreeMap<String, PlaceStateView>> {
    Ok(compute_place_states(db)?
        .into_iter()
        .map(|(id, st)| {
            (
                id,
                PlaceStateView {
                    baseline: st.baseline,
                    current: st.current,
                },
            )
        })
        .collect())
}

struct PlaceStateInternal {
    baseline: PlaceBaseline,
    current: PlaceCurrent,
    seqs: Vec<i64>,
}

fn compute_place_states(db: &CampaignDb) -> Result<BTreeMap<String, PlaceStateInternal>> {
    let max_seq = db.max_event_seq()?;
    let meta = db.get_campaign_meta()?;
    match try_materialized_place_states(db, max_seq, &meta) {
        Ok(Some(map)) => Ok(map),
        Ok(None) | Err(_) => {
            let map = replay_all_place_projections(db, None)?;
            let out: BTreeMap<String, PlaceStateInternal> = map
                .iter()
                .map(|(id, p)| {
                    (
                        id.clone(),
                        PlaceStateInternal {
                            baseline: p.baseline.clone(),
                            current: p.current.clone(),
                            seqs: p.event_log.iter().map(|e| e.seq).collect(),
                        },
                    )
                })
                .collect();
            if let Err(e) = persist_place_snapshot(db, max_seq, &meta.clock, &out) {
                eprintln!("[chronicle] projection materialization persist failed: {e}");
            }
            Ok(out)
        }
    }
}

fn persist_place_snapshot(
    db: &CampaignDb,
    seq: i64,
    clock: &WorldClock,
    map: &BTreeMap<String, PlaceStateInternal>,
) -> Result<()> {
    let ctx = serde_json::to_string(&clock)?;
    let mut upserts = Vec::with_capacity(map.len());
    for (id, st) in map {
        let mut seqs = st.seqs.clone();
        normalize_seqs(&mut seqs);
        upserts.push((
            id.clone(),
            serde_json::to_string(&st.baseline)?,
            serde_json::to_string(&st.current)?,
            serde_json::to_string(&seqs)?,
        ));
    }
    db.save_projection_state(
        PLACE_KIND,
        seq,
        PROJECTION_SCHEMA_VERSION,
        &ctx,
        &upserts,
        &[],
    )
}

/// The incremental place path. Beyond the character rules it also handles:
/// - world-clock changes (stored in the watermark context; a change re-folds all
///   places since `current_season`/fallback weather derive from the clock),
/// - `present_characters` drift (recomputed from fresh character states; a place
///   whose list changed is re-projected).
fn try_materialized_place_states(
    db: &CampaignDb,
    max_seq: i64,
    meta: &crate::models::CampaignMeta,
) -> Result<Option<BTreeMap<String, PlaceStateInternal>>> {
    let Some((wm_seq, ctx_json, rows)) = load_mat_rows(db, PLACE_KIND, max_seq, |s| {
        serde_json::from_str::<PlaceCurrent>(s).ok()
    })?
    else {
        return Ok(None);
    };
    let stored_clock: WorldClock = match serde_json::from_str(&ctx_json) {
        Ok(c) => c,
        Err(_) => return Ok(None),
    };
    let clock_changed = stored_clock != meta.clock;

    let place_baselines = db.list_place_baselines()?;
    let tail = if wm_seq < max_seq {
        db.list_events_after(wm_seq)?
    } else {
        Vec::new()
    };
    let aliases = if tail.is_empty() {
        std::collections::HashMap::new()
    } else {
        db.list_entity_aliases().unwrap_or_default()
    };

    let mut known: std::collections::BTreeSet<String> = rows.keys().cloned().collect();
    for pb in &place_baselines {
        known.insert(pb.id.clone());
    }
    let buckets = bucket_tail(&tail, &known, &aliases, false);

    let mut created_in_tail: std::collections::BTreeSet<&str> = std::collections::BTreeSet::new();
    for ev in &tail {
        if let EventPayload::PlaceCreated { place_id } = &ev.payload {
            created_in_tail.insert(place_id.as_str());
        }
    }

    // Fresh present-characters from the (already materialized) character states.
    let char_states = load_all_character_states(db)?;
    let mut present_by_place: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for cs in char_states.values() {
        if let Some(ref loc) = cs.current.current_location {
            present_by_place
                .entry(loc.clone())
                .or_default()
                .push(cs.baseline.id.clone());
        }
    }
    for list in present_by_place.values_mut() {
        list.sort();
    }

    let mut out: BTreeMap<String, PlaceStateInternal> = BTreeMap::new();
    let mut dirty: Vec<(String, String, String, String)> = Vec::new();
    let mut removed: Vec<String> = Vec::new();

    for pb in &place_baselines {
        let baseline_json = serde_json::to_string(pb)?;
        let bucket = buckets.get(&pb.id);
        let row = rows.get(&pb.id);
        let present = present_by_place.get(&pb.id).cloned().unwrap_or_default();

        let advanced: Option<(PlaceCurrent, Vec<i64>, bool)> = match row {
            None => {
                if created_in_tail.contains(pb.id.as_str()) {
                    let evs: Vec<WorldEvent> = bucket
                        .map(|v| v.iter().map(|e| (*e).clone()).collect())
                        .unwrap_or_default();
                    let proj = project_place(pb, &evs, &meta.clock, present);
                    Some((
                        proj.current,
                        proj.event_log.iter().map(|e| e.seq).collect(),
                        true,
                    ))
                } else {
                    let source_row = aliases
                        .iter()
                        .filter(|(_, canon)| canon.as_str() == pb.id.as_str())
                        .find_map(|(alias, _)| rows.get(alias));
                    match source_row {
                        Some((_, _, src_seqs)) => {
                            let mut evs = db.list_events_by_seqs(src_seqs)?;
                            if let Some(v) = bucket {
                                evs.extend(v.iter().map(|e| (*e).clone()));
                            }
                            let proj = project_place(pb, &evs, &meta.clock, present);
                            Some((
                                proj.current,
                                proj.event_log.iter().map(|e| e.seq).collect(),
                                true,
                            ))
                        }
                        None => None,
                    }
                }
            }
            Some((row_baseline_json, row_current, row_seqs)) => {
                let base_changed = row_baseline_json != &baseline_json;
                let present_changed = row_current.present_characters != present;
                if base_changed || clock_changed {
                    // Re-fold with the current baseline and clock over the full
                    // known history + tail.
                    let mut evs = db.list_events_by_seqs(row_seqs)?;
                    if let Some(v) = bucket {
                        evs.extend(v.iter().map(|e| (*e).clone()));
                    }
                    let proj = project_place(pb, &evs, &meta.clock, present);
                    Some((
                        proj.current,
                        proj.event_log.iter().map(|e| e.seq).collect(),
                        true,
                    ))
                } else if let Some(v) = bucket {
                    let mut current = row_current.clone();
                    let mut seqs = row_seqs.clone();
                    for ev in v {
                        if place_event_relevant(ev, &pb.id) {
                            current.last_event_seq = ev.seq;
                            current.last_world_time = ev.world_time.clone();
                            apply_place_payload(&mut current, &ev.payload);
                            seqs.push(ev.seq);
                        }
                    }
                    if present_changed {
                        current.present_characters = present;
                    }
                    Some((current, seqs, true))
                } else if present_changed {
                    let mut current = row_current.clone();
                    current.present_characters = present;
                    Some((current, row_seqs.clone(), true))
                } else {
                    Some((row_current.clone(), row_seqs.clone(), false))
                }
            }
        };
        let Some((current, mut seqs, changed)) = advanced else {
            return Ok(None);
        };
        normalize_seqs(&mut seqs);
        if changed {
            dirty.push((
                pb.id.clone(),
                baseline_json,
                serde_json::to_string(&current)?,
                serde_json::to_string(&seqs)?,
            ));
        }
        out.insert(
            pb.id.clone(),
            PlaceStateInternal {
                baseline: pb.clone(),
                current,
                seqs,
            },
        );
    }

    for id in rows.keys() {
        if !out.contains_key(id) {
            removed.push(id.clone());
        }
    }

    if !dirty.is_empty() || !removed.is_empty() || wm_seq != max_seq {
        db.save_projection_state(
            PLACE_KIND,
            max_seq,
            PROJECTION_SCHEMA_VERSION,
            &serde_json::to_string(&meta.clock)?,
            &dirty,
            &removed,
        )?;
    }
    Ok(Some(out))
}

pub fn load_place_projection(
    db: &CampaignDb,
    place_id: &str,
    as_of_seq: Option<i64>,
) -> Result<PlaceProjection> {
    if as_of_seq.is_none() {
        // M5: single-place reads ride the materialized map (O(place events)) and
        // share the exact bucketing semantics of `list_places`.
        let states = compute_place_states(db)?;
        if let Some(st) = states.get(place_id) {
            let event_log = db.list_events_by_seqs(&st.seqs)?;
            return Ok(PlaceProjection {
                baseline: st.baseline.clone(),
                current: st.current.clone(),
                event_log,
            });
        }
        return Err(anyhow!("Place '{place_id}' not found"));
    }
    let all = replay_all_place_projections(db, as_of_seq)?;
    all.get(place_id)
        .cloned()
        .ok_or_else(|| anyhow!("Place '{place_id}' not found"))
}

fn payload_character_target(payload: &EventPayload) -> Option<&str> {
    match payload {
        EventPayload::CharacterCreated { character_id }
        | EventPayload::CharacterMoved { character_id, .. }
        | EventPayload::ResourceChanged { character_id, .. }
        | EventPayload::StatChanged { character_id, .. }
        | EventPayload::CharacterStatusChanged { character_id, .. }
        | EventPayload::ConditionAdded { character_id, .. }
        | EventPayload::ConditionRemoved { character_id, .. }
        | EventPayload::ItemAcquired { character_id, .. }
        | EventPayload::ItemRemoved { character_id, .. }
        | EventPayload::ItemEquipped { character_id, .. }
        | EventPayload::ItemTagsUpdated { character_id, .. }
        | EventPayload::SkillUpdated { character_id, .. }
        | EventPayload::SkillRemoved { character_id, .. }
        | EventPayload::TechniqueUpdated { character_id, .. }
        | EventPayload::TechniqueRemoved { character_id, .. }
        | EventPayload::TechniqueUsed { character_id, .. }
        | EventPayload::GoalUpdated { character_id, .. } => Some(character_id.as_str()),
        EventPayload::DiceRolled { actor_id, .. } => actor_id.as_deref(),
        _ => None,
    }
}

fn payload_place_targets(payload: &EventPayload) -> Vec<&str> {
    match payload {
        EventPayload::PlaceCreated { place_id }
        | EventPayload::PlaceWeatherChanged { place_id, .. }
        | EventPayload::PlaceConditionChanged { place_id, .. }
        | EventPayload::PlaceControlChanged { place_id, .. }
        | EventPayload::LandmarkUpdated { place_id, .. }
        | EventPayload::RouteUpdated { place_id, .. } => vec![place_id.as_str()],
        EventPayload::CharacterMoved {
            from_place,
            to_place,
            ..
        } => {
            let mut v = vec![to_place.as_str()];
            if let Some(fp) = from_place.as_deref() {
                v.push(fp);
            }
            v
        }
        _ => Vec::new(),
    }
}

fn event_targets_character(payload: &EventPayload, char_id: &str) -> bool {
    match payload {
        EventPayload::CharacterCreated { character_id }
        | EventPayload::CharacterMoved { character_id, .. }
        | EventPayload::ResourceChanged { character_id, .. }
        | EventPayload::StatChanged { character_id, .. }
        | EventPayload::CharacterStatusChanged { character_id, .. }
        | EventPayload::ConditionAdded { character_id, .. }
        | EventPayload::ConditionRemoved { character_id, .. }
        | EventPayload::ItemAcquired { character_id, .. }
        | EventPayload::ItemRemoved { character_id, .. }
        | EventPayload::ItemEquipped { character_id, .. }
        | EventPayload::ItemTagsUpdated { character_id, .. }
        | EventPayload::SkillUpdated { character_id, .. }
        | EventPayload::SkillRemoved { character_id, .. }
        | EventPayload::TechniqueUpdated { character_id, .. }
        | EventPayload::TechniqueRemoved { character_id, .. }
        | EventPayload::TechniqueUsed { character_id, .. }
        | EventPayload::GoalUpdated { character_id, .. } => character_id == char_id,
        EventPayload::DiceRolled { actor_id, .. } => actor_id.as_deref() == Some(char_id),
        _ => false,
    }
}

fn event_targets_place(payload: &EventPayload, place_id: &str) -> bool {
    match payload {
        EventPayload::PlaceCreated { place_id: pid }
        | EventPayload::PlaceWeatherChanged { place_id: pid, .. }
        | EventPayload::PlaceConditionChanged { place_id: pid, .. }
        | EventPayload::PlaceControlChanged { place_id: pid, .. }
        | EventPayload::LandmarkUpdated { place_id: pid, .. }
        | EventPayload::RouteUpdated { place_id: pid, .. } => pid == place_id,
        EventPayload::CharacterMoved {
            from_place,
            to_place,
            ..
        } => from_place.as_deref() == Some(place_id) || to_place == place_id,
        _ => false,
    }
}
