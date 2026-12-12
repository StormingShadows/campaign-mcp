//! Vector Grid Editor engine ops (gridmap).
//!
//! Moved-from-design (see review session): the LLM/UI authors small
//! deterministic `DrawOp`s; the engine rasterizes them server-side into
//! sparse cells, enforces caps (all-or-nothing), and commits every cell
//! change through ONE choke point (`commit_grid_cells`) so all grid state
//! mutations are event-sourced with before-images and therefore rollback-safe.
//!
//! `commit_grid_cells` is the ONLY sanctioned path for writing/erasing
//! `map_grid_cells` (besides the DB-internal rollback undo itself).

use super::*;

// ---------------------------------------------------------------------------
// Shared cell commit choke point
// ---------------------------------------------------------------------------

impl CampaignEngine {
    /// The single choke point for sparse-cell mutations. Takes FINAL cell
    /// states (upserts), coordinates to remove, and the complete before-state
    /// of every touched coordinate; writes rows and appends the before-image
    /// events. `ops` are carried for provenance in the ledger.
    pub(crate) fn commit_grid_cells(
        &self,
        grid: &MapGrid,
        upserts: Vec<MapGridCell>,
        removes: Vec<(i32, i32)>,
        before: std::collections::BTreeMap<(i32, i32), Option<MapGridCell>>,
        ops: Vec<DrawOp>,
        reason: &str,
    ) -> Result<(i64, usize, usize)> {
        let mut involved: Vec<String> = vec![grid.id.clone()];

        // Deterministic (sorted) order so before[i] always pairs cells[i].
        let mut upserts_sorted = upserts;
        upserts_sorted.sort_by_key(|c| (c.x, c.y));
        let mut removes_sorted = removes;
        removes_sorted.sort();

        // Visibility: any touched cell (before or after) carrying gm_notes
        // makes the whole draw event gm_secret.
        let mut has_secret = ops.iter().any(|o| {
            o.paint
                .gm_notes
                .as_deref()
                .map(|s| !s.trim().is_empty())
                .unwrap_or(false)
        }) || upserts_sorted.iter().any(|c| !c.gm_notes.trim().is_empty())
            || before
                .values()
                .flatten()
                .any(|c| !c.gm_notes.trim().is_empty());
        for c in &upserts_sorted {
            if let Some(pid) = &c.place_id {
                if !pid.is_empty() && !involved.contains(pid) {
                    involved.push(pid.clone());
                }
            }
        }

        let mut events: Vec<WorldEvent> = Vec::new();
        let n_up = upserts_sorted.len();
        let n_rm = removes_sorted.len();

        if !upserts_sorted.is_empty() {
            for c in &upserts_sorted {
                self.db.upsert_map_cell(c)?;
            }
            let before_vec: Vec<Option<MapGridCell>> = upserts_sorted
                .iter()
                .map(|c| before.get(&(c.x, c.y)).cloned().flatten())
                .collect();
            let summary = format!(
                "Draw on map grid '{}' — {} cell(s) updated{}",
                grid.name,
                n_up,
                if reason.trim().is_empty() {
                    String::new()
                } else {
                    format!(" — {}", reason.trim())
                }
            );
            events.push(self.append_event_vis(
                if has_secret { "gm_secret" } else { "public" },
                None,
                involved.clone(),
                summary,
                EventPayload::MapGridCellsUpserted {
                    grid_id: grid.id.clone(),
                    reason: reason.trim().to_string(),
                    ops,
                    cells: upserts_sorted.clone(),
                    before: before_vec,
                },
            )?);
        }

        if !removes_sorted.is_empty() {
            let mut before_cells: Vec<MapGridCell> = Vec::new();
            let mut kept_coords: Vec<(i32, i32)> = Vec::new();
            for (x, y) in &removes_sorted {
                if let Some(Some(prev)) = before.get(&(*x, *y)) {
                    if let Some(pid) = &prev.place_id {
                        if !pid.is_empty() && !involved.contains(pid) {
                            involved.push(pid.clone());
                        }
                    }
                    if !prev.gm_notes.trim().is_empty() {
                        has_secret = true;
                    }
                    before_cells.push(prev.clone());
                    kept_coords.push((*x, *y));
                }
                self.db.delete_map_cell(&grid.id, *x, *y)?;
            }
            let summary = format!(
                "Erase on map grid '{}' — {} cell(s) removed{}",
                grid.name,
                before_cells.len(),
                if reason.trim().is_empty() {
                    String::new()
                } else {
                    format!(" — {}", reason.trim())
                }
            );
            // gm_secret erases need their own secret event; recompute per batch.
            events.push(self.append_event_vis(
                if has_secret { "gm_secret" } else { "public" },
                None,
                involved.clone(),
                summary,
                EventPayload::MapGridCellsErased {
                    grid_id: grid.id.clone(),
                    reason: reason.trim().to_string(),
                    coords: kept_coords,
                    before: before_cells,
                },
            )?);
        }

        Ok((events.first().map(|e| e.seq).unwrap_or(0), n_up, n_rm))
    }

    // ------------------------------------------------------------------
    // Draw
    // ------------------------------------------------------------------

    /// Rasterizes geometry for one op (excluding composites handled inline).
    /// Coordinates are bounds-clamped with a warning; floodfill respects the
    /// remaining cell budget.
    fn rasterize_op_geometry(
        &self,
        op: &DrawOp,
        grid: &MapGrid,
        cells: &std::collections::BTreeMap<(i32, i32), MapGridCell>,
        budget: usize,
        warnings: &mut Vec<String>,
    ) -> Result<Vec<(i32, i32)>> {
        let t = op.op_type.trim().to_ascii_lowercase();
        let (w, h) = (grid.width as i32, grid.height as i32);
        let mut raw: Vec<(i32, i32)> = match t.as_str() {
            "point" => vec![(op.x, op.y)],
            // Erase ops infer their geometry from the fields provided:
            // radius -> disc, x2/y2 -> rect_fill, points -> path, else point.
            "erase" | "erase_tile" | "erase_feature" => {
                if let Some(r) = op.radius {
                    disc_points(op.x, op.y, r.max(0))
                } else if let (Some(x2), Some(y2)) = (op.x2, op.y2) {
                    rect_fill_points(op.x, op.y, x2, y2)
                } else if !op.points.is_empty() {
                    let mut pts: Vec<(i32, i32)> = Vec::new();
                    let seq = op.points.clone();
                    for pair in seq.windows(2) {
                        for p in line_points(pair[0].0, pair[0].1, pair[1].0, pair[1].1) {
                            pts.push(p);
                        }
                    }
                    if pts.is_empty() {
                        pts.push((op.x, op.y));
                    }
                    pts
                } else {
                    vec![(op.x, op.y)]
                }
            }
            "line" => {
                let x2 = op.x2.ok_or_else(|| {
                    anyhow!("'line' op requires x2/y2 (got x={}, y={})", op.x, op.y)
                })?;
                let y2 = op.y2.ok_or_else(|| {
                    anyhow!("'line' op requires x2/y2 (got x={}, y={})", op.x, op.y)
                })?;
                line_points(op.x, op.y, x2, y2)
            }
            "path" | "corridor" => {
                let mut pts: Vec<(i32, i32)> = Vec::new();
                let seq: Vec<(i32, i32)> = if op.points.is_empty() {
                    let x2 = op
                        .x2
                        .ok_or_else(|| anyhow!("'{}' op requires points[] or x/y/x2/y2", t))?;
                    let y2 = op
                        .y2
                        .ok_or_else(|| anyhow!("'{}' op requires points[] or x/y/x2/y2", t))?;
                    vec![(op.x, op.y), (x2, y2)]
                } else {
                    op.points.clone()
                };
                for pair in seq.windows(2) {
                    for p in line_points(pair[0].0, pair[0].1, pair[1].0, pair[1].1) {
                        pts.push(p);
                    }
                }
                if pts.is_empty() {
                    pts.push((op.x, op.y));
                }
                pts
            }
            "rect_outline" => {
                let x2 = op.x2.ok_or_else(|| anyhow!("'rect_outline' op requires x2/y2"))?;
                let y2 = op.y2.ok_or_else(|| anyhow!("'rect_outline' op requires x2/y2"))?;
                rect_outline_points(op.x, op.y, x2, y2)
            }
            "rect_fill" => {
                let x2 = op.x2.ok_or_else(|| anyhow!("'rect_fill' op requires x2/y2"))?;
                let y2 = op.y2.ok_or_else(|| anyhow!("'rect_fill' op requires x2/y2"))?;
                rect_fill_points(op.x, op.y, x2, y2)
            }
            "disc" => disc_points(op.x, op.y, op.radius.ok_or_else(|| anyhow!("'disc' op requires radius"))?.max(0)),
            "poly_fill" => {
                if op.points.len() < 3 {
                    bail!("'poly_fill' op requires at least 3 points");
                }
                poly_fill_points(&op.points)
            }
            "floodfill" => {
                if op.x < 0 || op.y < 0 || op.x >= w || op.y >= h {
                    bail!("Flood fill seed ({}, {}) is outside grid '{}' bounds ({}x{})", op.x, op.y, grid.id, w, h);
                }
                let lookup = |x: i32, y: i32| -> Option<MapGridCell> { cells.get(&(x, y)).cloned() };
                floodfill_points(&lookup, &grid.default_terrain, (op.x, op.y), budget, w, h)?
            }
            "room" => {
                let x2 = op.x2.ok_or_else(|| anyhow!("'room' op requires x2/y2 (opposite corner)"))?;
                let y2 = op.y2.ok_or_else(|| anyhow!("'room' op requires x2/y2 (opposite corner)"))?;
                rect_fill_points(op.x, op.y, x2, y2)
            }
            other => bail!("Unknown draw op type '{other}'. Expected: point, line, path, rect_outline, rect_fill, disc, poly_fill, floodfill, room, corridor, erase, erase_tile, erase_feature."),
        };

        // Bounds clamp (reported, never silent).
        let before_len = raw.len();
        raw.retain(|&(x, y)| x >= 0 && y >= 0 && x < w && y < h);
        if raw.len() != before_len {
            warnings.push(format!(
                "{} op: {} out-of-bounds coordinate(s) clamped to grid '{}'",
                t,
                before_len - raw.len(),
                grid.id
            ));
        }

        // Brush dilation.
        if op.brush_size > 1 {
            let shape = if op.brush_shape.trim().is_empty() {
                "disc"
            } else {
                op.brush_shape.trim()
            };
            raw = apply_brush(&raw, shape, op.brush_size.min(8));
            raw.retain(|&(x, y)| x >= 0 && y >= 0 && x < w && y < h);
        }

        Ok(raw)
    }

    /// Applies one paint op to the touched-cells map (creating fresh cells
    /// from the grid default when needed).
    #[allow(clippy::too_many_arguments)]
    fn apply_paint_op(
        &self,
        op: &DrawOp,
        grid: &MapGrid,
        cells: &std::collections::BTreeMap<(i32, i32), MapGridCell>,
        touched: &mut std::collections::BTreeMap<(i32, i32), Option<MapGridCell>>,
        actions: &mut std::collections::BTreeMap<(i32, i32), MapGridCell>,
        now: &str,
        warnings: &mut Vec<String>,
    ) -> Result<()> {
        let t = op.op_type.trim().to_ascii_lowercase();
        let budget = GRID_DRAW_MAX_CELLS.saturating_sub(touched.len());
        let coords = self.rasterize_op_geometry(op, grid, cells, budget, warnings)?;
        if coords.is_empty() {
            return Ok(());
        }

        let is_erase = t == "erase" || t == "erase_tile";
        if is_erase {
            for c in coords {
                if let Some(existing) = cells.get(&c) {
                    if t == "erase_tile" {
                        let v = op.value.as_deref().unwrap_or("").trim();
                        if v.is_empty() {
                            bail!("'erase_tile' op requires 'value' (terrain slug to erase)");
                        }
                        if !existing.terrain.eq_ignore_ascii_case(v) {
                            continue;
                        }
                    }
                    touched.entry(c).or_insert_with(|| Some(existing.clone()));
                    actions.remove(&c);
                }
            }
            return Ok(());
        }
        if t == "erase_feature" {
            // Feature stripping = paint op with remove_features (never deletes
            // cells). Applied inline to matching cells under the geometry.
            let v = op.value.as_deref().unwrap_or("").trim().to_string();
            if v.is_empty() {
                bail!("'erase_feature' op requires 'value' (feature name to strip)");
            }
            for c in coords {
                if let Some(existing) = cells.get(&c) {
                    if !existing.features.iter().any(|f| f.eq_ignore_ascii_case(&v)) {
                        continue;
                    }
                    if touched.len() >= GRID_DRAW_MAX_CELLS {
                        bail!(
                            "Draw exceeds the {}-cell per-call cap; split the stroke into smaller ops",
                            GRID_DRAW_MAX_CELLS
                        );
                    }
                    touched.entry(c).or_insert_with(|| Some(existing.clone()));
                    let mut cell = actions.get(&c).cloned().unwrap_or_else(|| existing.clone());
                    cell.features.retain(|f| !f.eq_ignore_ascii_case(&v));
                    cell.updated_at_world_time = now.to_string();
                    actions.insert(c, cell);
                }
            }
            return Ok(());
        }

        // Tile resolution (validated once per op).
        let tile: Option<TileDef> = match op.paint.tile.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(slug) => Some(self.db.get_tile_def(&slugify(slug))?.ok_or_else(|| {
                anyhow!(
                    "Unknown tile '{slug}' (define it first via world op 'tiles', sub_action 'upsert')"
                )
            })?),
            None => None,
        };

        for c in coords {
            if touched.len() >= GRID_DRAW_MAX_CELLS {
                bail!(
                    "Draw exceeds the {}-cell per-call cap; split the stroke into smaller ops",
                    GRID_DRAW_MAX_CELLS
                );
            }
            touched.entry(c).or_insert_with(|| cells.get(&c).cloned());
            let mut cell = actions.get(&c).cloned().unwrap_or_else(|| {
                touched.get(&c).and_then(|b| b.clone()).unwrap_or_else(|| {
                    // Fresh cell from grid defaults.
                    MapGridCell {
                        grid_id: grid.id.clone(),
                        x: c.0,
                        y: c.1,
                        terrain: if grid.default_terrain.trim().is_empty() {
                            "wilderness".to_string()
                        } else {
                            grid.default_terrain.clone()
                        },
                        elevation: 0,
                        label: String::new(),
                        place_id: None,
                        landmark_name: String::new(),
                        faction_control: None,
                        fog_status: "charted".to_string(),
                        passable: true,
                        hazards: Vec::new(),
                        features: Vec::new(),
                        district: String::new(),
                        saturation: Default::default(),
                        notes: String::new(),
                        gm_notes: String::new(),
                        updated_at_world_time: String::new(),
                    }
                })
            });
            apply_paint_to_cell(&mut cell, &op.paint, tile.as_ref(), now);
            actions.insert(c, cell);
        }
        Ok(())
    }

    /// Room composite: floor fill + wall outline + optional doors (and door
    /// markers). Walls use `wall_paint` when provided.
    #[allow(clippy::too_many_arguments)]
    fn apply_room_op(
        &self,
        op: &DrawOp,
        grid: &MapGrid,
        cells: &std::collections::BTreeMap<(i32, i32), MapGridCell>,
        touched: &mut std::collections::BTreeMap<(i32, i32), Option<MapGridCell>>,
        actions: &mut std::collections::BTreeMap<(i32, i32), MapGridCell>,
        markers_out: &mut Vec<GridMarker>,
        now: &str,
        warnings: &mut Vec<String>,
    ) -> Result<()> {
        let x2 = op
            .x2
            .ok_or_else(|| anyhow!("'room' op requires x2/y2 (opposite corner)"))?;
        let y2 = op
            .y2
            .ok_or_else(|| anyhow!("'room' op requires x2/y2 (opposite corner)"))?;
        if x2 <= op.x || y2 <= op.y {
            bail!("'room' op needs a non-degenerate rectangle (x2 > x, y2 > y)");
        }

        // 1) Floor fill first.
        let floor_op = DrawOp {
            op_type: "rect_fill".to_string(),
            x: op.x,
            y: op.y,
            x2: Some(x2),
            y2: Some(y2),
            paint: op.paint.clone(),
            ..Default::default()
        };
        self.apply_paint_op(&floor_op, grid, cells, touched, actions, now, warnings)?;

        // 2) Wall outline over the floor perimeter.
        let wall_paint = op.wall_paint.clone().unwrap_or_else(|| op.paint.clone());
        let wall_tile = match wall_paint
            .tile
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(slug) => Some(self.db.get_tile_def(&slugify(slug))?.ok_or_else(|| {
                anyhow!("Unknown wall tile '{slug}' (define it first via world op 'tiles')")
            })?),
            None => None,
        };
        let wall_coords = rect_outline_points(op.x, op.y, x2, y2);

        // 3) Doors: cells skipped by wall paint (open) or painted with wall paint (closed).
        let doors = room_door_positions(op.x, op.y, x2, y2, &op.doors);
        let door_positions: std::collections::BTreeSet<(i32, i32)> =
            doors.iter().map(|(p, _)| *p).collect();

        for c in wall_coords {
            if touched.len() >= GRID_DRAW_MAX_CELLS {
                bail!("'room' op exceeds the {}-cell cap", GRID_DRAW_MAX_CELLS);
            }
            if door_positions.contains(&c) {
                let (_, d) = doors.iter().find(|(p, _)| *p == c).unwrap();
                if d.open {
                    continue; // leave the floor paint in place
                }
                // closed door: wall paint applies
            }
            touched.entry(c).or_insert_with(|| cells.get(&c).cloned());
            let mut cell = actions.get(&c).cloned().unwrap_or_else(|| {
                touched
                    .get(&c)
                    .and_then(|b| b.clone())
                    .unwrap_or_else(|| MapGridCell {
                        grid_id: grid.id.clone(),
                        x: c.0,
                        y: c.1,
                        terrain: grid.default_terrain.clone(),
                        elevation: 0,
                        label: String::new(),
                        place_id: None,
                        landmark_name: String::new(),
                        faction_control: None,
                        fog_status: "charted".to_string(),
                        passable: true,
                        hazards: Vec::new(),
                        features: Vec::new(),
                        district: String::new(),
                        saturation: Default::default(),
                        notes: String::new(),
                        gm_notes: String::new(),
                        updated_at_world_time: String::new(),
                    })
            });
            apply_paint_to_cell(&mut cell, &wall_paint, wall_tile.as_ref(), now);
            actions.insert(c, cell);
        }

        // 4) Door markers (labelled doors only).
        for (pos, d) in &doors {
            if let Some(label) = d.label.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                markers_out.push(self.new_grid_marker(grid, pos.0, pos.1, None, label, "door"));
            }
        }
        Ok(())
    }

    /// Corridor composite: brushed polyline floor + flanking wall ring.
    #[allow(clippy::too_many_arguments)]
    fn apply_corridor_op(
        &self,
        op: &DrawOp,
        grid: &MapGrid,
        cells: &std::collections::BTreeMap<(i32, i32), MapGridCell>,
        touched: &mut std::collections::BTreeMap<(i32, i32), Option<MapGridCell>>,
        actions: &mut std::collections::BTreeMap<(i32, i32), MapGridCell>,
        markers_out: &mut Vec<GridMarker>,
        now: &str,
        warnings: &mut Vec<String>,
    ) -> Result<()> {
        let width = op.width.unwrap_or(1).max(1);
        // Floor = centerline dilated to the corridor width (a width x width
        // block per path point, biased south/east for even widths).
        let half_lo = (width - 1) / 2;
        let half_hi = width / 2;
        let base_points = if op.points.is_empty() {
            match (op.x2, op.y2) {
                (Some(x2), Some(y2)) => vec![(op.x, op.y), (x2, y2)],
                _ => vec![(op.x, op.y)],
            }
        } else {
            op.points.clone()
        };
        let mut centerline: Vec<(i32, i32)> = Vec::new();
        for pair in base_points.windows(2) {
            for p in line_points(pair[0].0, pair[0].1, pair[1].0, pair[1].1) {
                centerline.push(p);
            }
        }
        if centerline.is_empty() {
            centerline.push((op.x, op.y));
        }
        let mut floor_set: std::collections::BTreeSet<(i32, i32)> = Default::default();
        for &(px, py) in &centerline {
            for dy in -half_lo..=half_hi {
                for dx in -half_lo..=half_hi {
                    floor_set.insert((px + dx, py + dy));
                }
            }
        }
        let floor_op = DrawOp {
            op_type: "path".to_string(),
            x: centerline[0].0,
            y: centerline[0].1,
            points: floor_set.iter().map(|&(x, y)| (x, y)).collect(),
            paint: op.paint.clone(),
            ..Default::default()
        };
        self.apply_paint_op(&floor_op, grid, cells, touched, actions, now, warnings)?;

        // Walls = 8-neighborhood ring of the floor, minus the floor itself.
        let floor: std::collections::BTreeSet<(i32, i32)> = floor_set;
        let mut ring: Vec<(i32, i32)> = Vec::new();
        for &(x, y) in &floor {
            for dy in -1..=1 {
                for dx in -1..=1 {
                    let n = (x + dx, y + dy);
                    if !floor.contains(&n) && !ring.contains(&n) {
                        ring.push(n);
                    }
                }
            }
        }
        let wall_paint = op.wall_paint.clone().unwrap_or_else(|| op.paint.clone());
        let wall_tile = match wall_paint
            .tile
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(slug) => Some(self.db.get_tile_def(&slugify(slug))?.ok_or_else(|| {
                anyhow!("Unknown wall tile '{slug}' (define it first via world op 'tiles')")
            })?),
            None => None,
        };
        for c in ring {
            if c.0 < 0 || c.1 < 0 || c.0 >= grid.width as i32 || c.1 >= grid.height as i32 {
                continue;
            }
            if touched.len() >= GRID_DRAW_MAX_CELLS {
                bail!("'corridor' op exceeds the {}-cell cap", GRID_DRAW_MAX_CELLS);
            }
            touched.entry(c).or_insert_with(|| cells.get(&c).cloned());
            let mut cell = actions.get(&c).cloned().unwrap_or_else(|| {
                touched
                    .get(&c)
                    .and_then(|b| b.clone())
                    .unwrap_or_else(|| MapGridCell {
                        grid_id: grid.id.clone(),
                        x: c.0,
                        y: c.1,
                        terrain: grid.default_terrain.clone(),
                        elevation: 0,
                        label: String::new(),
                        place_id: None,
                        landmark_name: String::new(),
                        faction_control: None,
                        fog_status: "charted".to_string(),
                        passable: true,
                        hazards: Vec::new(),
                        features: Vec::new(),
                        district: String::new(),
                        saturation: Default::default(),
                        notes: String::new(),
                        gm_notes: String::new(),
                        updated_at_world_time: String::new(),
                    })
            });
            apply_paint_to_cell(&mut cell, &wall_paint, wall_tile.as_ref(), now);
            actions.insert(c, cell);
        }

        // Doors at explicit positions only (corridors have no canonical walls).
        for d in &op.doors {
            if let Some((x, y)) = d.at {
                if let Some(label) = d.label.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                    markers_out.push(self.new_grid_marker(grid, x, y, None, label, "door"));
                }
            }
        }
        Ok(())
    }

    fn new_grid_marker(
        &self,
        grid: &MapGrid,
        x: i32,
        y: i32,
        id: Option<&str>,
        label: &str,
        kind: &str,
    ) -> GridMarker {
        let base = id
            .map(slugify)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| slugify(&format!("{}-m-{}-{}", grid.id, x, y)));
        let mut mid = base.clone();
        let mut n = 1u32;
        while self.db.get_grid_marker(&mid).ok().flatten().is_some() && n < 1000 {
            mid = format!("{base}-{n}");
            n += 1;
        }
        GridMarker {
            id: mid,
            grid_id: grid.id.clone(),
            x,
            y,
            glyph: String::new(),
            label: label.to_string(),
            kind: kind.to_string(),
            description: String::new(),
            visibility: "public".to_string(),
            linked_place_id: None,
            linked_character_id: None,
            updated_at_world_time: self
                .db
                .get_campaign_meta()
                .map(|m| m.clock.format_short())
                .unwrap_or_default(),
        }
    }

    /// Vector draw: rasterizes `ops` server-side into sparse cells with caps,
    /// place-link syncing and before-image event sourcing.
    pub fn draw_on_grid(
        &self,
        grid_id: &str,
        ops: Vec<DrawOp>,
        reason: &str,
    ) -> Result<serde_json::Value> {
        let gid = slugify(grid_id);
        let grid = self.db.get_map_grid(&gid)?.ok_or_else(|| {
            crate::diegetic::world_refuses(format!("no map grid '{grid_id}' exists to draw upon"))
        })?;
        if ops.is_empty() {
            bail!("draw_grid requires a non-empty 'ops' array");
        }
        if ops.len() > GRID_DRAW_MAX_OPS {
            bail!(
                "draw_grid accepts at most {} ops per call (got {}); split into batches",
                GRID_DRAW_MAX_OPS,
                ops.len()
            );
        }

        let now = self.db.get_campaign_meta()?.clock.format_short();
        let raw_cells = self.db.list_map_cells(&grid.id)?;
        let cells: std::collections::BTreeMap<(i32, i32), MapGridCell> =
            raw_cells.iter().map(|c| ((c.x, c.y), c.clone())).collect();

        let mut touched: std::collections::BTreeMap<(i32, i32), Option<MapGridCell>> =
            Default::default();
        let mut actions: std::collections::BTreeMap<(i32, i32), MapGridCell> = Default::default();
        let mut markers_out: Vec<GridMarker> = Vec::new();
        let mut warnings: Vec<String> = Vec::new();

        for op in &ops {
            match op.op_type.trim().to_ascii_lowercase().as_str() {
                "room" => self.apply_room_op(
                    op,
                    &grid,
                    &cells,
                    &mut touched,
                    &mut actions,
                    &mut markers_out,
                    &now,
                    &mut warnings,
                )?,
                "corridor" => self.apply_corridor_op(
                    op,
                    &grid,
                    &cells,
                    &mut touched,
                    &mut actions,
                    &mut markers_out,
                    &now,
                    &mut warnings,
                )?,
                _ => self.apply_paint_op(
                    op,
                    &grid,
                    &cells,
                    &mut touched,
                    &mut actions,
                    &now,
                    &mut warnings,
                )?,
            }
        }

        if touched.is_empty() {
            bail!("The draw touched no cells; nothing was committed");
        }

        // Split actions into upserts / removes (cells not in actions but touched = removed).
        let mut upserts: Vec<MapGridCell> = Vec::new();
        let mut removes: Vec<(i32, i32)> = Vec::new();
        for (coord, action) in &actions {
            upserts.push(action.clone());
            let _ = coord;
        }
        for coord in touched.keys() {
            if !actions.contains_key(coord) {
                removes.push(*coord);
            }
        }

        // Place-link sync (labels + spatial), mirroring `upsert_map_cells`.
        let mut involved_places: Vec<String> = Vec::new();
        for cell in &mut upserts {
            if let Some(pid_raw) = &cell.place_id {
                let t = pid_raw.trim();
                if t.is_empty() {
                    cell.place_id = None;
                } else {
                    let rpid = resolve_place_id(&self.db, t).unwrap_or_else(|_| slugify(t));
                    cell.place_id = Some(rpid.clone());
                    if cell.label.trim().is_empty() {
                        if let Ok(Some(pb)) = self.db.get_place_baseline(&rpid) {
                            cell.label = pb.name;
                        }
                    }
                    let mut sp =
                        self.db
                            .get_place_spatial(&rpid)?
                            .unwrap_or_else(|| PlaceSpatialExt {
                                place_id: rpid.clone(),
                                ..Default::default()
                            });
                    sp.coordinates = Some([cell.x as f64, cell.y as f64]);
                    sp.map_region = grid.id.clone();
                    sp.updated_at_world_time = now.clone();
                    self.db.upsert_place_spatial(&sp)?;
                    if !involved_places.contains(&rpid) {
                        involved_places.push(rpid.clone());
                    }
                }
            }
            if let Some(fac) = cell.faction_control.clone() {
                if fac.trim().is_empty() {
                    cell.faction_control = None;
                }
            }
        }

        let mut marker_receipts: Vec<serde_json::Value> = Vec::new();
        for m in &markers_out {
            let before = self.db.get_grid_marker(&m.id)?;
            self.db.upsert_grid_marker(m)?;
            let ev = self.append_event_vis(
                if m.visibility.eq_ignore_ascii_case("gm_secret") {
                    "gm_secret"
                } else {
                    "public"
                },
                None,
                vec![grid.id.clone(), m.id.clone()],
                format!(
                    "Map marker '{}' placed at ({}, {}) on '{}'",
                    m.label, m.x, m.y, grid.name
                ),
                EventPayload::GridMarkerUpserted {
                    marker: m.clone(),
                    before,
                },
            )?;
            marker_receipts.push(serde_json::json!({
                "event_seq": ev.seq,
                "id": m.id,
                "x": m.x,
                "y": m.y,
                "label": m.label,
                "kind": m.kind,
            }));
        }

        let (ev_seq, n_up, n_rm) =
            self.commit_grid_cells(&grid, upserts, removes, touched, ops, reason)?;

        self.maybe_compile()?;
        Ok(serde_json::json!({
            "event_seq": ev_seq,
            "grid_id": grid.id,
            "cells_updated": n_up,
            "cells_removed": n_rm,
            "markers_created": marker_receipts,
            "warnings": warnings,
        }))
    }

    // ------------------------------------------------------------------
    // Grid deletion
    // ------------------------------------------------------------------

    /// Deletes a grid with reference checks (NPC mobility profiles, place
    /// spatial positioning, place-linked cells). `force` overrides after
    /// listing the references. Fully rollback-safe via `MapGridDeleted`.
    pub fn delete_map_grid_checked(&self, grid_id: &str, force: bool) -> Result<serde_json::Value> {
        let gid = slugify(grid_id);
        let grid = self.db.get_map_grid(&gid)?.ok_or_else(|| {
            crate::diegetic::world_refuses(format!("no map grid '{grid_id}' exists"))
        })?;

        // Reference scan.
        let mut npc_refs: Vec<String> = Vec::new();
        for (cid, prof) in self.db.list_all_character_profiles()? {
            let p = &prof.mobility;
            if p.roam_grid_id.as_deref().map(slugify) == Some(gid.clone())
                || p.current_grid_pos.as_ref().map(|g| slugify(&g.grid_id)) == Some(gid.clone())
                || p.active_trip
                    .as_ref()
                    .and_then(|t| t.target_grid_pos.as_ref())
                    .map(|g| slugify(&g.grid_id))
                    == Some(gid.clone())
            {
                npc_refs.push(cid);
            }
        }
        let place_refs: Vec<String> = self
            .db
            .list_place_spatials()?
            .into_iter()
            .filter(|sp| sp.map_region.eq_ignore_ascii_case(&gid))
            .map(|sp| sp.place_id.clone())
            .collect();
        let linked_places: Vec<String> = {
            let mut s: std::collections::BTreeSet<String> = self
                .db
                .list_map_cells(&gid)?
                .iter()
                .filter_map(|c| c.place_id.clone())
                .collect();
            for p in &place_refs {
                s.insert(p.clone());
            }
            s.into_iter().collect()
        };

        if !force && (!npc_refs.is_empty() || !place_refs.is_empty() || !linked_places.is_empty()) {
            let mut parts = Vec::new();
            if !npc_refs.is_empty() {
                parts.push(format!("NPC mobility profiles: {}", npc_refs.join(", ")));
            }
            if !place_refs.is_empty() {
                parts.push(format!(
                    "places positioned on it: {}",
                    place_refs.join(", ")
                ));
            }
            if !linked_places
                .iter()
                .filter(|p| !place_refs.contains(p))
                .count()
                == 0
            {
                // no extra linked places
            } else {
                let extras: Vec<String> = linked_places
                    .iter()
                    .filter(|p| !place_refs.contains(p))
                    .cloned()
                    .collect();
                parts.push(format!("place-linked cells: {}", extras.join(", ")));
            }
            return Err(crate::diegetic::world_refuses(format!(
                "map grid '{}' is still woven into the world ({}). Unlink them or pass force=true",
                grid.name,
                parts.join("; ")
            )));
        }

        // Capture full removed state for rollback undo.
        let cells = self.db.list_map_cells(&gid)?;
        let markers = self.db.list_grid_markers(&gid, true)?;
        let n_cells = cells.len();
        let n_markers = markers.len();

        let mut involved: Vec<String> = vec![gid.clone()];
        for c in &cells {
            if let Some(pid) = &c.place_id {
                if !pid.is_empty() && !involved.contains(pid) {
                    involved.push(pid.clone());
                }
            }
        }

        self.db.delete_markers_for_grid(&gid)?;
        self.db.delete_map_grid(&gid)?;
        let ev = self.append_event_vis(
            if cells.iter().any(|c| !c.gm_notes.trim().is_empty())
                || markers
                    .iter()
                    .any(|m| m.visibility.eq_ignore_ascii_case("gm_secret"))
            {
                "gm_secret"
            } else {
                "public"
            },
            None,
            involved,
            format!("Map grid '{}' ({}) deleted", grid.name, grid.id),
            EventPayload::MapGridDeleted {
                grid_id: gid.clone(),
                grid: grid.clone(),
                cells,
                markers,
            },
        )?;

        // Spatial resync: affected places lose their grid coordinates.
        let affected: Vec<String> = linked_places.clone();
        self.db.resync_spatial_for_places(&affected)?;
        self.maybe_compile()?;

        Ok(serde_json::json!({
            "event_seq": ev.seq,
            "deleted": true,
            "grid_id": gid,
            "cells_removed": n_cells,
            "markers_removed": n_markers,
            "unlinked_places": linked_places,
        }))
    }

    // ------------------------------------------------------------------
    // Markers
    // ------------------------------------------------------------------

    pub fn manage_grid_markers(
        &self,
        grid_id: &str,
        op: &str,
        marker: Option<GridMarker>,
        marker_id: Option<&str>,
        include_gm_secrets: bool,
    ) -> Result<serde_json::Value> {
        let gid = slugify(grid_id);
        let grid = self.db.get_map_grid(&gid)?.ok_or_else(|| {
            crate::diegetic::world_refuses(format!("no map grid '{grid_id}' exists"))
        })?;
        let action = op.trim().to_ascii_lowercase();
        match action.as_str() {
            "add" | "update" => {
                let mut m = marker.ok_or_else(|| {
                    anyhow!(
                        "markers op '{}' requires marker fields (label, kind, x, y)",
                        action
                    )
                })?;
                if m.x < 0 || m.y < 0 || m.x >= grid.width as i32 || m.y >= grid.height as i32 {
                    bail!(
                        "Marker ({}, {}) is outside grid '{}' bounds ({}x{})",
                        m.x,
                        m.y,
                        grid.id,
                        grid.width,
                        grid.height
                    );
                }
                m.grid_id = grid.id.clone();
                m.id = slugify(marker_id.unwrap_or(&m.id)).trim().to_string();
                if m.id.is_empty() {
                    m.id = self
                        .new_grid_marker(&grid, m.x, m.y, None, &m.label, &m.kind)
                        .id;
                }
                m.label = m.label.trim().to_string();
                m.kind = m.kind.trim().to_ascii_lowercase();
                m.visibility = m.visibility.trim().to_ascii_lowercase();
                if m.visibility != "gm_secret" {
                    m.visibility = "public".to_string();
                }
                m.updated_at_world_time = self.db.get_campaign_meta()?.clock.format_short();
                let before = self.db.get_grid_marker(&m.id)?;
                self.db.upsert_grid_marker(&m)?;
                let ev = self.append_event_vis(
                    if m.visibility.eq_ignore_ascii_case("gm_secret") {
                        "gm_secret"
                    } else {
                        "public"
                    },
                    None,
                    vec![grid.id.clone(), m.id.clone()],
                    format!(
                        "Map marker '{}' {} at ({}, {}) on '{}'{}",
                        if m.label.is_empty() { &m.id } else { &m.label },
                        if before.is_some() {
                            "updated"
                        } else {
                            "placed"
                        },
                        m.x,
                        m.y,
                        grid.name,
                        if m.visibility.eq_ignore_ascii_case("gm_secret") {
                            " [GM Secret]"
                        } else {
                            ""
                        }
                    ),
                    EventPayload::GridMarkerUpserted {
                        marker: m.clone(),
                        before,
                    },
                )?;
                self.maybe_compile()?;
                Ok(serde_json::json!({ "event_seq": ev.seq, "marker": m }))
            }
            "remove" => {
                let mid = marker_id
                    .map(slugify)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| anyhow!("markers op 'remove' requires marker_id"))?;
                let m = self.db.get_grid_marker(&mid)?.ok_or_else(|| {
                    crate::diegetic::world_refuses(format!(
                        "no map marker '{mid}' exists on any chart"
                    ))
                })?;
                self.db.delete_grid_marker(&mid)?;
                let ev = self.append_event_vis(
                    if m.visibility.eq_ignore_ascii_case("gm_secret") {
                        "gm_secret"
                    } else {
                        "public"
                    },
                    None,
                    vec![m.grid_id.clone(), mid.clone()],
                    format!(
                        "Map marker '{}' removed from ({}, {})",
                        if m.label.is_empty() { &m.id } else { &m.label },
                        m.x,
                        m.y
                    ),
                    EventPayload::GridMarkerRemoved {
                        grid_id: m.grid_id.clone(),
                        id: mid.clone(),
                        marker: m.clone(),
                    },
                )?;
                self.maybe_compile()?;
                Ok(serde_json::json!({ "event_seq": ev.seq, "removed": m.id }))
            }
            "list" | "get" | "" => {
                let markers = self.db.list_grid_markers(&grid.id, include_gm_secrets)?;
                Ok(serde_json::json!({
                    "grid_id": grid.id,
                    "count": markers.len(),
                    "markers": markers,
                }))
            }
            other => bail!("Unknown markers op '{other}'. Expected: add, update, remove, list."),
        }
    }

    // ------------------------------------------------------------------
    // Tiles
    // ------------------------------------------------------------------

    pub fn manage_tiles(
        &self,
        op: &str,
        tile: Option<TileDef>,
        slug: Option<&str>,
    ) -> Result<serde_json::Value> {
        let action = op.trim().to_ascii_lowercase();
        match action.as_str() {
            "upsert" => {
                let mut t = tile.ok_or_else(|| {
                    anyhow!("tiles op 'upsert' requires tile fields (slug, glyph, terrain)")
                })?;
                t.slug = slugify(slug.unwrap_or(&t.slug)).trim().to_string();
                if t.slug.is_empty() {
                    bail!("tiles op 'upsert' requires a non-empty slug");
                }
                let g = t.glyph.trim();
                if g.chars().count() > 1 {
                    bail!("tile glyph must be a single ASCII character (got '{g}')");
                }
                if !g.is_empty()
                    && !g
                        .chars()
                        .next()
                        .map(|c| c.is_ascii_graphic())
                        .unwrap_or(false)
                {
                    bail!("tile glyph must be a printable ASCII character (got '{g}')");
                }
                t.terrain = t.terrain.trim().to_ascii_lowercase();
                t.features = t
                    .features
                    .iter()
                    .map(|f| f.trim().to_ascii_lowercase().replace(' ', "_"))
                    .filter(|f| !f.is_empty())
                    .collect();
                t.updated_at_world_time = self.db.get_campaign_meta()?.clock.format_short();
                let before = self.db.get_tile_def(&t.slug)?;
                self.db.upsert_tile_def(&t)?;
                let ev = self.append_event_vis(
                    "public",
                    None,
                    vec![t.slug.clone()],
                    format!(
                        "Tile '{}' {} (glyph '{}', terrain '{}')",
                        t.slug,
                        if before.is_some() {
                            "updated"
                        } else {
                            "defined"
                        },
                        t.default_glyph(),
                        t.terrain
                    ),
                    EventPayload::TileDefUpserted {
                        tile: t.clone(),
                        before,
                    },
                )?;
                Ok(serde_json::json!({ "event_seq": ev.seq, "tile": t }))
            }
            "remove" => {
                let s = slugify(slug.unwrap_or("")).trim().to_string();
                if s.is_empty() {
                    bail!("tiles op 'remove' requires slug");
                }
                let t = self.db.get_tile_def(&s)?.ok_or_else(|| {
                    crate::diegetic::world_refuses(format!("no tile '{s}' is defined"))
                })?;
                self.db.delete_tile_def(&s)?;
                let ev = self.append_event_vis(
                    "public",
                    None,
                    vec![s.clone()],
                    format!("Tile '{}' removed", s),
                    EventPayload::TileDefRemoved {
                        slug: s.clone(),
                        tile: t.clone(),
                    },
                )?;
                Ok(serde_json::json!({ "event_seq": ev.seq, "removed": s }))
            }
            "list" | "" => {
                let tiles = self.db.list_tile_defs()?;
                Ok(serde_json::json!({
                    "count": tiles.len(),
                    "tiles": tiles,
                }))
            }
            other => bail!("Unknown tiles op '{other}'. Expected: upsert, remove, list."),
        }
    }

    // ------------------------------------------------------------------
    // ASCII render (model-native map view)
    // ------------------------------------------------------------------

    pub fn render_grid_ascii(
        &self,
        grid_id: &str,
        center: Option<(i32, i32)>,
        radius: Option<i32>,
        include_gm_secrets: bool,
        mode: &str,
    ) -> Result<serde_json::Value> {
        let gid = slugify(grid_id);
        let grid = self.db.get_map_grid(&gid)?.ok_or_else(|| {
            crate::diegetic::world_refuses(format!("no map grid '{grid_id}' exists to render"))
        })?;
        let raw_cells = self.db.list_map_cells(&gid)?;
        let markers = self.db.list_grid_markers(&gid, include_gm_secrets)?;
        let channel: Option<String> = mode
            .trim()
            .strip_prefix("channel:")
            .map(|s| s.trim().to_ascii_lowercase().replace(' ', "_"))
            .filter(|s| !s.is_empty());

        // Window computation (61 x 31 cap).
        let radius = radius
            .map(|r| r.clamp(1, GRID_RENDER_MAX_RADIUS))
            .unwrap_or(GRID_RENDER_MAX_RADIUS);
        let (cx, cy) = match center {
            Some(c) => c,
            None => (grid.width as i32 / 2, grid.height as i32 / 2),
        };
        let x0 = (cx - radius).max(0);
        let y0 = (cy - radius).max(0);
        let x1 = (cx + radius).min(grid.width as i32 - 1);
        let y1 = (cy + radius).min(grid.height as i32 - 1);

        let cells: std::collections::BTreeMap<(i32, i32), &MapGridCell> =
            raw_cells.iter().map(|c| ((c.x, c.y), c)).collect();
        let marker_map: std::collections::BTreeMap<(i32, i32), &GridMarker> =
            markers.iter().map(|m| ((m.x, m.y), m)).collect();
        let tiles: std::collections::BTreeMap<String, char> = self
            .db
            .list_tile_defs()?
            .into_iter()
            .map(|t| (t.terrain.trim().to_ascii_lowercase(), t.default_glyph()))
            .filter(|(k, _)| !k.is_empty())
            .collect();

        // Character pins (reuse the snapshot's pin computation for covert filtering).
        let pins: Vec<(i32, i32, char, String)> = self
            .get_map_grid_snapshot_ex(&gid, None, None, include_gm_secrets, true)
            .ok()
            .and_then(|snap| {
                snap.get("character_pins")
                    .and_then(|p| p.as_array())
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|pin| {
                                let x = pin.get("x")?.as_f64()? as i32;
                                let y = pin.get("y")?.as_f64()? as i32;
                                let name = pin
                                    .get("name")
                                    .and_then(|n| n.as_str())
                                    .unwrap_or("")
                                    .to_string();
                                let kind = pin
                                    .get("kind")
                                    .and_then(|n| n.as_str())
                                    .unwrap_or("")
                                    .to_ascii_lowercase();
                                let glyph = if kind == "pc" { '@' } else { 'n' };
                                Some((x, y, glyph, name))
                            })
                            .collect()
                    })
            })
            .unwrap_or_default();

        let terrain_glyph = |terrain: &str| -> char {
            let t = terrain.trim().to_ascii_lowercase();
            if let Some(g) = tiles.get(&t) {
                return *g;
            }
            terrain
                .chars()
                .find(|c| c.is_ascii_alphanumeric())
                .map(|c| c.to_ascii_uppercase())
                .unwrap_or('.')
        };

        let mut legend_counts: std::collections::BTreeMap<char, usize> = Default::default();
        let mut rows: Vec<String> = Vec::new();
        for y in y0..=y1 {
            let mut row = String::with_capacity((x1 - x0 + 1) as usize + 2);
            for x in x0..=x1 {
                let ch: char = if let Some((_, _, glyph, _)) =
                    pins.iter().find(|(px, py, _, _)| *px == x && *py == y)
                {
                    *glyph
                } else if let Some(m) = marker_map.get(&(x, y)) {
                    m.default_glyph()
                } else if let Some(c) = cells.get(&(x, y)) {
                    if !include_gm_secrets && c.fog_status.eq_ignore_ascii_case("unexplored") {
                        '?'
                    } else if let Some(ch_name) = &channel {
                        let v = c.saturation.get(ch_name).copied().unwrap_or(0);
                        char::from(b'0' + (v / 10).min(9))
                    } else {
                        terrain_glyph(&c.terrain)
                    }
                } else {
                    ' '
                };
                legend_counts.entry(ch).and_modify(|n| *n += 1).or_insert(1);
                row.push(ch);
            }
            rows.push(row);
        }

        // Rulers.
        let y_label_w = format!("{}", y1).len().max(3) + 1;
        let pad = " ".repeat(y_label_w);
        let width = (x1 - x0 + 1) as usize;
        let tens: String = {
            let mut s = String::new();
            for x in x0..=x1 {
                let t = x / 10;
                let c = if t == 0 {
                    ' '
                } else {
                    char::from(b'0' + (t % 10) as u8)
                };
                s.push(c);
            }
            s
        };
        let ones: String = (x0..=x1)
            .map(|x| char::from(b'0' + (x % 10) as u8))
            .collect();
        let mut text = Vec::new();
        if width > 10 {
            text.push(format!("{pad} {tens}"));
            text.push(format!("{pad} {ones}"));
        } else {
            text.push(format!("{pad} {ones}"));
        }
        for (i, row) in rows.iter().enumerate() {
            text.push(format!(
                "y={:>w$} │{}│",
                y0 + i as i32,
                row,
                w = y_label_w - 2
            ));
        }

        // Legend labels.
        let mut legend: Vec<serde_json::Value> = Vec::new();
        for (ch, count) in &legend_counts {
            let label = if *ch == '@' || *ch == 'n' {
                "character pin".to_string()
            } else if *ch == '?' {
                "unexplored fog".to_string()
            } else if *ch == ' ' {
                format!("untouched (defaults to '{}')", grid.default_terrain)
            } else if *ch >= '0' && *ch <= '9' {
                format!(
                    "saturation {} (level {})",
                    channel.as_deref().unwrap_or(""),
                    ch
                )
            } else {
                let terrains: std::collections::BTreeSet<String> = cells
                    .values()
                    .filter(|c| terrain_glyph(&c.terrain) == *ch)
                    .map(|c| c.terrain.trim().to_lowercase())
                    .collect();
                let mut names: Vec<String> = terrains.into_iter().take(3).collect();
                for m in markers.iter().filter(|m| m.default_glyph() == *ch) {
                    let l = if m.label.is_empty() {
                        m.kind.clone()
                    } else {
                        m.label.clone()
                    };
                    if !names.contains(&l) {
                        names.push(l);
                    }
                }
                names.join(" / ")
            };
            legend.push(serde_json::json!({
                "glyph": ch.to_string(),
                "count": count,
                "label": label,
            }));
        }

        let header = format!(
            "{} (`{}` | {} | {}x{}, 1 cell = {} | window {}x{} @ ({},{}))",
            grid.name,
            grid.id,
            grid.scale_kind,
            grid.width,
            grid.height,
            grid.cell_scale_label,
            x1 - x0 + 1,
            y1 - y0 + 1,
            cx,
            cy,
        );

        Ok(serde_json::json!({
            "header": header,
            "grid_id": grid.id,
            "text": text.join("\n"),
            "legend": legend,
            "markers": markers,
            "window": { "x0": x0, "y0": y0, "x1": x1, "y1": y1, "center_x": cx, "center_y": cy, "radius": radius },
            "mode": if channel.is_some() { format!("channel:{}", channel.unwrap_or_default()) } else { "terrain".to_string() },
            "gm_notes_visible": include_gm_secrets,
        }))
    }
}
