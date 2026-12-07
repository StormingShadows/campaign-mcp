//! `engine::places` — moved verbatim from the former `engine.rs` monolith.
use super::*;

impl CampaignEngine {
    pub fn create_place(&self, mut baseline: PlaceBaseline) -> Result<PlaceProjection> {
        if baseline.id.trim().is_empty() {
            baseline.id = slugify(&baseline.name);
        } else {
            baseline.id = slugify(&baseline.id);
        }
        if self.db.get_place_baseline(&baseline.id)?.is_some() {
            bail!("Place '{}' already exists.", baseline.id);
        }
        let meta = self.db.get_campaign_meta()?;
        if baseline.created_at_world_time.is_empty() {
            baseline.created_at_world_time = meta.clock.format_short();
        }
        if let Some(ref p) = baseline.parent_place {
            baseline.parent_place = Some(slugify(p));
        }
        for r in &mut baseline.routes {
            r.destination_id = slugify(&r.destination_id);
        }

        let ev = self.db.append_event(
            Some(baseline.id.clone()),
            vec![baseline.id.clone()],
            format!(
                "Place charted: {} ({}, terrain: {})",
                baseline.name, baseline.place_type, baseline.terrain
            ),
            EventPayload::PlaceCreated {
                place_id: baseline.id.clone(),
            },
        )?;
        self.db.insert_place_baseline(&baseline, ev.seq)?;
        self.maybe_compile()?;
        load_place_projection(&self.db, &baseline.id, None)
    }

    pub fn get_place(&self, id: &str, as_of_seq: Option<i64>) -> Result<PlaceProjection> {
        let pid = resolve_place_id(&self.db, id)?;
        load_place_projection(&self.db, &pid, as_of_seq)
    }

    pub fn set_place_weather(
        &self,
        place_id: &str,
        weather: &str,
        notes: &str,
    ) -> Result<(PlaceProjection, WorldEvent)> {
        let pid = resolve_place_id(&self.db, place_id)?;
        let proj = load_place_projection(&self.db, &pid, None)?;
        let summary = format!(
            "{} weather shifted to '{}'{}",
            proj.baseline.name,
            weather,
            if notes.is_empty() {
                String::new()
            } else {
                format!(" — {notes}")
            }
        );
        let ev = self.db.append_event(
            Some(pid.clone()),
            vec![pid.clone()],
            summary,
            EventPayload::PlaceWeatherChanged {
                place_id: pid.clone(),
                weather: weather.to_string(),
                notes: notes.to_string(),
            },
        )?;
        self.maybe_compile()?;
        Ok((load_place_projection(&self.db, &pid, None)?, ev))
    }

    pub fn set_place_condition(
        &self,
        place_id: &str,
        condition: &str,
        active: bool,
        notes: &str,
    ) -> Result<(PlaceProjection, WorldEvent)> {
        let pid = resolve_place_id(&self.db, place_id)?;
        let proj = load_place_projection(&self.db, &pid, None)?;
        let verb = if active { "gained" } else { "cleared" };
        let summary = format!(
            "{} {} condition '{}'{}",
            proj.baseline.name,
            verb,
            condition,
            if notes.is_empty() {
                String::new()
            } else {
                format!(" — {notes}")
            }
        );
        let ev = self.db.append_event(
            Some(pid.clone()),
            vec![pid.clone()],
            summary,
            EventPayload::PlaceConditionChanged {
                place_id: pid.clone(),
                condition: condition.to_string(),
                active,
                notes: notes.to_string(),
            },
        )?;
        self.maybe_compile()?;
        Ok((load_place_projection(&self.db, &pid, None)?, ev))
    }

    pub fn set_place_control(
        &self,
        place_id: &str,
        faction: Option<String>,
        danger_level: Option<String>,
        notes: &str,
    ) -> Result<(PlaceProjection, WorldEvent)> {
        let pid = resolve_place_id(&self.db, place_id)?;
        let proj = load_place_projection(&self.db, &pid, None)?;
        let summary = format!(
            "{} control/danger updated (faction: {}, danger: {}){}",
            proj.baseline.name,
            faction.as_deref().unwrap_or("unchanged"),
            danger_level.as_deref().unwrap_or("unchanged"),
            if notes.is_empty() {
                String::new()
            } else {
                format!(" — {notes}")
            }
        );
        let ev = self.db.append_event(
            Some(pid.clone()),
            vec![pid.clone()],
            summary,
            EventPayload::PlaceControlChanged {
                place_id: pid.clone(),
                faction,
                danger_level,
                notes: notes.to_string(),
            },
        )?;
        self.maybe_compile()?;
        Ok((load_place_projection(&self.db, &pid, None)?, ev))
    }

    pub fn upsert_landmark(
        &self,
        place_id: &str,
        landmark: Landmark,
        notes: &str,
    ) -> Result<(PlaceProjection, WorldEvent)> {
        let pid = resolve_place_id(&self.db, place_id)?;
        let proj = load_place_projection(&self.db, &pid, None)?;
        let summary = format!(
            "{}: landmark '{}' updated to status '{}'{}",
            proj.baseline.name,
            landmark.name,
            landmark.status,
            if notes.is_empty() {
                String::new()
            } else {
                format!(" — {notes}")
            }
        );
        let ev = self.db.append_event(
            Some(pid.clone()),
            vec![pid.clone()],
            summary,
            EventPayload::LandmarkUpdated {
                place_id: pid.clone(),
                landmark,
            },
        )?;
        self.maybe_compile()?;
        Ok((load_place_projection(&self.db, &pid, None)?, ev))
    }

    pub fn upsert_route(
        &self,
        place_id: &str,
        mut route: Route,
        notes: &str,
    ) -> Result<(PlaceProjection, WorldEvent)> {
        let pid = resolve_place_id(&self.db, place_id)?;
        route.destination_id = slugify(&route.destination_id);
        let proj = load_place_projection(&self.db, &pid, None)?;
        let summary = format!(
            "{}: route to '{}' is now '{}'{}",
            proj.baseline.name,
            route.destination_id,
            route.status,
            if notes.is_empty() {
                String::new()
            } else {
                format!(" — {notes}")
            }
        );
        let ev = self.db.append_event(
            Some(pid.clone()),
            vec![pid.clone(), route.destination_id.clone()],
            summary,
            EventPayload::RouteUpdated {
                place_id: pid.clone(),
                route,
            },
        )?;
        self.maybe_compile()?;
        Ok((load_place_projection(&self.db, &pid, None)?, ev))
    }

    pub fn update_place_spatial(&self, mut sp: PlaceSpatialExt) -> Result<PlaceSpatialExt> {
        sp.place_id = resolve_place_id(&self.db, &sp.place_id)?;
        sp.updated_at_world_time = self.db.get_campaign_meta()?.clock.format_short();
        self.db.upsert_place_spatial(&sp)?;
        let _ = self.db.append_event(
            Some(sp.place_id.clone()),
            vec![sp.place_id.clone()],
            format!("Spatial data updated for place '{}'", sp.place_id),
            EventPayload::NarrativeEvent {
                title: format!("Place Spatial Updated: {}", sp.place_id),
                details: format!("Updated spatial/coordinate metadata for '{}'", sp.place_id),
                tags: vec!["spatial".to_string(), "place".to_string()],
            },
        )?;
        self.maybe_compile()?;
        Ok(sp)
    }

    pub fn advance_place_weather(
        &self,
        place_id: &str,
        seed: Option<u64>,
    ) -> Result<(String, WorldEvent)> {
        use rand::Rng;
        let pid = resolve_place_id(&self.db, place_id)?;
        let pl = load_place_projection(&self.db, &pid, None)?;
        let meta = self.db.get_campaign_meta()?;
        let s = seed.unwrap_or_else(|| rand::thread_rng().gen::<u64>());
        let next_w = generate_seasonal_weather(
            &meta.clock.season,
            &pl.baseline.climate,
            &pl.current.current_weather,
            s,
        );
        let (_, ev) =
            self.set_place_weather(&pid, &next_w, &format!("Seasonal weather roll (seed {s})"))?;
        Ok((next_w, ev))
    }
}
