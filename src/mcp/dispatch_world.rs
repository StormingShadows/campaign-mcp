//! Tool handlers moved verbatim from the former `mcp.rs` monolith.
use super::*;

/// Handler for the `simulate_autonomy` tool (moved verbatim from the former
/// `mcp.rs` monolith dispatcher).
#[allow(unused_variables)]
pub(crate) fn tool_simulate_autonomy(
    engine: &CampaignEngine,
    name: &str,
    args: &Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    {
        let mode = opt_str(args, "mode")
            .or_else(|| opt_str(args, "sub_action"))
            .or_else(|| opt_str(args, "action"))
            .unwrap_or_else(|| "prepare".to_string())
            .to_lowercase();
        let scope_type = opt_str(args, "scope_type").unwrap_or_else(|| "npc".to_string());
        let duration_hours = args
            .get("duration_hours")
            .and_then(|v| v.as_u64())
            .or_else(|| {
                args.get("duration_days")
                    .and_then(|v| v.as_u64())
                    .map(|d| d * 24)
            })
            .unwrap_or(24);
        match mode.as_str() {
                "prepare" => {
                    let fid = opt_str(args, "faction_id");
                    let aids = opt_str_vec(args, "actor_ids");
                    let loc = opt_str(args, "location_id");
                    let dossier = engine.prepare_autonomy_dossier(
                        &scope_type,
                        fid.as_deref(),
                        &aids,
                        duration_hours,
                        loc.as_deref(),
                    )?;
                    Ok(serde_json::to_value(dossier)?)
                }
                "commit" | "auto_mechanical" => {
                    let mut req: AutonomyCommitRequest = serde_json::from_value(args.clone())?;
                    req.scope_type = scope_type;
                    req.duration_hours = duration_hours;
                    if mode == "auto_mechanical" && req.faction_resource_deltas.is_empty() {
                        // Auto-apply deterministic upkeep if faction has a "grain" or "rations" resource
                        if let Some(ref fid) = req.faction_id {
                            let dossier = engine.prepare_autonomy_dossier(
                                &req.scope_type,
                                Some(fid),
                                &req.actor_ids,
                                duration_hours,
                                req.location_id.as_deref(),
                            )?;
                            if let Some(ref fac) = dossier.faction {
                                if let Some(&drain) = dossier.projected_upkeep.get("daily_rations") {
                                    for key in ["rations", "grain", "food", "supplies"] {
                                        if fac.resources.contains_key(key) {
                                            req.faction_resource_deltas.push(
                                                crate::autonomy::FactionResourceDelta {
                                                    resource: key.to_string(),
                                                    delta: -drain,
                                                },
                                            );
                                            break;
                                        }
                                    }
                                }
                            }
                        }
                    }
                    let (res, _) = engine.commit_autonomy_turn(req)?;
                    Ok(res)
                }
                "configure_mobility" => {
                    let cid = req_str(args, "character_id")?;
                    engine.configure_npc_mobility(&cid, args)
                }
                "dispatch_trip" => {
                    let cid = req_str(args, "character_id")?;
                    let dest = opt_str(args, "destination_place_id").unwrap_or_default();
                    let purpose = opt_str(args, "purpose").unwrap_or_else(|| "business".to_string());
                    let details = opt_str(args, "details").unwrap_or_default();
                    let stay_days = args
                        .get("stay_duration_days")
                        .and_then(|v| v.as_u64())
                        .map(|d| d as u32);
                    let speed = opt_str(args, "travel_speed_mode");
                    let target_gp = args
                        .get("target_grid_pos")
                        .map(|v| {
                            if v.is_null() {
                                return Ok(None);
                            }
                            serde_json::from_value::<crate::autonomy::GridPosition>(v.clone())
                                .map(Some)
                                .map_err(|e| {
                                    anyhow!(
                                        "'target_grid_pos': {e} (expected {{grid_id, x, y, terrain?, label?}})"
                                    )
                                })
                        })
                        .transpose()?
                        .flatten();
                    let uncharted = opt_str(args, "uncharted_label");
                    let vis_override = opt_str(args, "visibility");
                    engine.dispatch_npc_trip_ext(
                        &cid,
                        &dest,
                        &purpose,
                        &details,
                        stay_days,
                        speed.as_deref(),
                        target_gp,
                        uncharted.as_deref(),
                        vis_override.as_deref(),
                    )
                }
                "tick_movements" => {
                    let aids = opt_str_vec(args, "actor_ids");
                    let auto_prom = args
                        .get("auto_include_prominent")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(true);
                    let advance_clock = args
                        .get("advance_world_clock")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false);
                    if advance_clock {
                        let _ = engine.advance_time_no_npc_tick(
                            duration_hours * 60,
                            None,
                            Some(format!("Living world NPC movement tick ({duration_hours}h)")),
                        )?;
                    }
                    let seed = opt_seed(args, "seed")?
                        .unwrap_or(duration_hours.wrapping_mul(0x9E37_79B9));
                    engine.tick_npc_movements(duration_hours, &aids, auto_prom, seed)
                }
                "list_movements" => {
                    let include_secrets = args
                        .get("include_gm_secrets")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(true);
                    engine.list_npc_movements_filtered(include_secrets)
                }
                other => Err(anyhow!(
                    "Unknown simulate_autonomy mode '{other}'. Expected 'prepare', 'commit', 'auto_mechanical', 'configure_mobility', 'dispatch_trip', 'tick_movements', or 'list_movements'."
                )),
            }
    }

    // ---------------------------------------------------------------------
    // Phase 3 & Phase 4: Orthogonal Lifecycle Primitives
    // ---------------------------------------------------------------------
}

/// Handler for the `manage_travel_and_exploration` tool (moved verbatim from the former
/// `mcp.rs` monolith dispatcher).
#[allow(unused_variables)]
pub(crate) fn tool_manage_travel_and_exploration(
    engine: &CampaignEngine,
    name: &str,
    args: &Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    {
        let action = req_str(args, "action")?.to_lowercase();
        match action.as_str() {
                "upsert_route" => {
                    let route: TravelRoute = serde_json::from_value(args.clone())?;
                    let (saved, ev) = engine.upsert_travel_route(route)?;
                    Ok(json!({ "event_seq": ev.seq, "summary": ev.summary, "route": saved }))
                }
                "list_routes" => {
                    let routes = engine.all_effective_routes()?;
                    Ok(json!({ "count": routes.len(), "routes": routes }))
                }
                "update_spatial" => {
                    let sp: PlaceSpatialExt = serde_json::from_value(args.clone())?;
                    let saved = engine.update_place_spatial(sp)?;
                    Ok(json!({ "spatial": saved }))
                }
                "calculate" | "calculate_route" => {
                    let from = req_str(args, "from_place_id")?;
                    let to = req_str(args, "to_place_id")?;
                    let chars = opt_str_vec(args, "character_ids");
                    let mode = opt_str(args, "transport_mode").unwrap_or_else(|| "foot".to_string());
                    let forced = args.get("forced_march").and_then(|v| v.as_bool()).unwrap_or(false);
                    let plan = engine.calculate_travel(&from, &to, &chars, &mode, forced)?;
                    Ok(serde_json::to_value(plan)?)
                }
                "advance" | "advance_travel" => {
                    let from = req_str(args, "from_place_id")?;
                    let to = req_str(args, "to_place_id")?;
                    let chars = opt_str_vec(args, "character_ids");
                    let mode = opt_str(args, "transport_mode").unwrap_or_else(|| "foot".to_string());
                    let forced = args.get("forced_march").and_then(|v| v.as_bool()).unwrap_or(false);
                    let pay_from = opt_str(args, "pay_tolls_from");
                    let haz_tbl = opt_str(args, "hazard_table_id");
                    let seed = opt_seed(args, "seed")?;
                    let (plan, haz, ev) = engine.advance_travel(
                        &from,
                        &to,
                        &chars,
                        &mode,
                        forced,
                        pay_from.as_deref(),
                        haz_tbl.as_deref(),
                        seed,
                    )?;
                    Ok(json!({
                        "event_seq": ev.seq,
                        "summary": ev.summary,
                        "plan": plan,
                        "hazard_draw": haz
                    }))
                }
                "explore" | "explore_area" => {
                    let pid = req_str(args, "place_id")?;
                    let actor = opt_str(args, "actor_id");
                    let mode = opt_str(args, "mode").unwrap_or_else(|| "scout".to_string());
                    let skill = opt_str(args, "skill");
                    let diff = args.get("difficulty").and_then(|v| v.as_i64());
                    let tbl = opt_str(args, "table_id");
                    let seed = opt_seed(args, "seed")?;
                    engine.explore_area(
                        &pid,
                        actor.as_deref(),
                        &mode,
                        skill.as_deref(),
                        diff,
                        tbl.as_deref(),
                        seed,
                    )
                }
                "upsert_grid" => {
                    let grid = crate::world_sim::MapGrid {
                        id: opt_str(args, "grid_id")
                            .or_else(|| opt_str(args, "id"))
                            .unwrap_or_default(),
                        name: req_str(args, "name")?,
                        scale_kind: opt_str(args, "scale_kind")
                            .unwrap_or_else(|| "region".to_string()),
                        parent_place_id: opt_str(args, "parent_place_id"),
                        width: args.get("width").and_then(|v| v.as_u64()).unwrap_or(16) as u32,
                        height: args.get("height").and_then(|v| v.as_u64()).unwrap_or(12) as u32,
                        cell_scale_label: opt_str(args, "cell_scale_label")
                            .unwrap_or_else(|| "5 km".to_string()),
                        default_terrain: opt_str(args, "default_terrain")
                            .unwrap_or_else(|| "wilderness".to_string()),
                        description: opt_str(args, "description").unwrap_or_default(),
                        updated_at_world_time: String::new(),
                    };
                    let (saved, ev) = engine.upsert_map_grid(grid)?;
                    Ok(json!({ "event_seq": ev.seq, "summary": ev.summary, "grid": saved }))
                }
                "list_grids" => engine.list_map_grids_overview(),
                "get_grid" => {
                    let gid = req_str(args, "grid_id").or_else(|_| req_str(args, "id"))?;
                    let cx = args.get("center_x").and_then(|v| v.as_i64()).map(|n| n as i32);
                    let cy = args.get("center_y").and_then(|v| v.as_i64()).map(|n| n as i32);
                    let center = match (cx, cy) {
                        (Some(x), Some(y)) => Some((x, y)),
                        _ => None,
                    };
                    let radius = args.get("radius").and_then(|v| v.as_i64()).map(|n| n as i32);
                    let include_gm = allow_gm_secrets(args);
                    let compact_if_large = args
                        .get("compact")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(true);
                    engine.get_map_grid_snapshot_ex(
                        &gid,
                        center,
                        radius,
                        include_gm,
                        compact_if_large,
                    )
                }
                "set_cell" => {
                    let gid = req_str(args, "grid_id").or_else(|_| req_str(args, "id"))?;
                    let reason = opt_str(args, "reason").unwrap_or_default();
                    let cells_vec: Vec<crate::world_sim::MapGridCell> =
                        if let Some(arr) = args.get("cells").and_then(|v| v.as_array()) {
                            let mut out = Vec::new();
                            for (i, item) in arr.iter().enumerate() {
                                let x = item.get("x").and_then(|v| v.as_i64()).ok_or_else(|| {
                                    anyhow!("cells[{i}] requires integer 'x'")
                                })? as i32;
                                let y = item.get("y").and_then(|v| v.as_i64()).ok_or_else(|| {
                                    anyhow!("cells[{i}] requires integer 'y'")
                                })? as i32;
                                validate_cell_saturation(item)
                                    .map_err(|e| anyhow!("cells[{i}]: {e}"))?;
                                out.push(parse_map_cell(&gid, x, y, item));
                            }
                            out
                        } else {
                            let x = args
                                .get("x")
                                .and_then(|v| v.as_i64())
                                .ok_or_else(|| anyhow!("set_cell requires integer 'x' (or 'cells' array)"))?
                                as i32;
                            let y = args
                                .get("y")
                                .and_then(|v| v.as_i64())
                                .ok_or_else(|| anyhow!("set_cell requires integer 'y' (or 'cells' array)"))?
                                as i32;
                            validate_cell_saturation(args)?;
                            vec![parse_map_cell(&gid, x, y, args)]
                        };
                    engine.upsert_map_cells(&gid, cells_vec, &reason)
                }
                "clear_cell" => {
                    let gid = req_str(args, "grid_id").or_else(|_| req_str(args, "id"))?;
                    let x = args
                        .get("x")
                        .and_then(|v| v.as_i64())
                        .ok_or_else(|| anyhow!("clear_cell requires integer 'x'"))?
                        as i32;
                    let y = args
                        .get("y")
                        .and_then(|v| v.as_i64())
                        .ok_or_else(|| anyhow!("clear_cell requires integer 'y'"))?
                        as i32;
                    engine.clear_map_cell(&gid, x, y)
                }
                "auto_layout_grid" => {
                    let gid = req_str(args, "grid_id").or_else(|_| req_str(args, "id"))?;
                    engine.auto_layout_places_on_grid(&gid)
                }
                // ---------------------------------------------------------
                // Vector grid editor actions
                // ---------------------------------------------------------
                "draw_grid" => {
                    let gid = req_str(args, "grid_id").or_else(|_| req_str(args, "id"))?;
                    let reason = opt_str(args, "reason").unwrap_or_default();
                    let ops = parse_draw_ops(args)?;
                    engine.draw_on_grid(&gid, ops, &reason)
                }
                "erase_grid" => {
                    // Convenience wrapper: builds erase ops from explicit geometry
                    // (type: point|line|rect_fill|disc|floodfill) or clears by tile/feature.
                    let gid = req_str(args, "grid_id").or_else(|_| req_str(args, "id"))?;
                    let reason = opt_str(args, "reason").unwrap_or_default();
                    let mode = opt_str(args, "mode")
                        .unwrap_or_else(|| "erase".to_string())
                        .trim()
                        .to_ascii_lowercase();
                    let mut op = crate::world_sim::DrawOp::default();
                    match mode.as_str() {
                        "erase_tile" | "erase_feature" => {
                            op.op_type = mode.clone();
                            op.value = opt_str(args, "value").or_else(|| opt_str(args, "tile"));
                        }
                        _ => {
                            op.op_type = "erase".to_string();
                        }
                    }
                    op.x = opt_bounded_i64(args, "x", -1_000_000, 1_000_000)?.unwrap_or(0) as i32;
                    op.y = opt_bounded_i64(args, "y", -1_000_000, 1_000_000)?.unwrap_or(0) as i32;
                    op.x2 = opt_bounded_i64(args, "x2", -1_000_000, 1_000_000)?.map(|v| v as i32);
                    op.y2 = opt_bounded_i64(args, "y2", -1_000_000, 1_000_000)?.map(|v| v as i32);
                    op.radius = opt_bounded_i64(args, "radius", 0, 1000)?.map(|v| v as i32);
                    op.brush_size = opt_bounded_i64(args, "brush_size", 1, 8)?.unwrap_or(1) as i32;
                    op.brush_shape = opt_str(args, "brush_shape").unwrap_or_default();
                    {
                        let s = op.brush_shape.trim().to_ascii_lowercase();
                        if !s.is_empty() && s != "square" && s != "disc" && s != "cross" {
                            bail!("'brush_shape' must be square, disc, or cross (got '{s}')");
                        }
                    }
                    engine.draw_on_grid(&gid, vec![op], &reason)
                }
                "render_grid" => {
                    let gid = req_str(args, "grid_id").or_else(|_| req_str(args, "id"))?;
                    let cx = args.get("center_x").and_then(|v| v.as_i64()).map(|n| n as i32);
                    let cy = args.get("center_y").and_then(|v| v.as_i64()).map(|n| n as i32);
                    let center = match (cx, cy) {
                        (Some(x), Some(y)) => Some((x, y)),
                        _ => None,
                    };
                    let radius = args.get("radius").and_then(|v| v.as_i64()).map(|n| n as i32);
                    let include_gm = allow_gm_secrets(args);
                    let mode = opt_str(args, "mode").unwrap_or_default();
                    engine.render_grid_ascii(&gid, center, radius, include_gm, &mode)
                }
                "delete_grid" => {
                    let gid = req_str(args, "grid_id").or_else(|_| req_str(args, "id"))?;
                    let force = args
                        .get("force")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false);
                    engine.delete_map_grid_checked(&gid, force)
                }
                "grid_markers" => {
                    let gid = req_str(args, "grid_id").or_else(|_| req_str(args, "id"))?;
                    let mop = opt_str(args, "marker_op")
                        .or_else(|| opt_str(args, "op"))
                        .or_else(|| opt_str(args, "sub_op"))
                        .unwrap_or_else(|| "list".to_string());
                    let marker = if mop.eq_ignore_ascii_case("add")
                        || mop.eq_ignore_ascii_case("update")
                    {
                        Some(parse_grid_marker(args)?)
                    } else {
                        None
                    };
                    let marker_id = opt_str(args, "marker_id")
                        .or_else(|| marker.as_ref().map(|m| m.id.clone()));
                    let include_gm = allow_gm_secrets(args);
                    engine.manage_grid_markers(
                        &gid,
                        &mop,
                        marker,
                        marker_id.as_deref(),
                        include_gm,
                    )
                }
                "tiles" => {
                    let top = opt_str(args, "tile_op")
                        .or_else(|| opt_str(args, "op"))
                        .unwrap_or_else(|| "list".to_string());
                    let tile = if top.eq_ignore_ascii_case("upsert") {
                        Some(parse_tile_def(args)?)
                    } else {
                        None
                    };
                    let slug_owned = opt_str(args, "slug");
                    let slug = slug_owned.as_deref();
                    engine.manage_tiles(&top, tile, slug)
                }
                other => Err(anyhow!(
                    "Unknown manage_travel_and_exploration action '{other}'. Expected: upsert_route, list_routes, update_spatial, calculate, advance, explore, upsert_grid, list_grids, get_grid, set_cell, clear_cell, auto_layout_grid, draw_grid, erase_grid, render_grid, delete_grid, grid_markers, tiles."
                )),
            }
    }
}

/// Handler for the `manage_economy` tool (moved verbatim from the former
/// `mcp.rs` monolith dispatcher).
#[allow(unused_variables)]
pub(crate) fn tool_manage_economy(
    engine: &CampaignEngine,
    name: &str,
    args: &Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    {
        let action = req_str(args, "action")?.to_lowercase();
        match action.as_str() {
                "set_item_weight" | "set_item_economics" => {
                    let econ: ItemEconomics = serde_json::from_value(args.clone())?;
                    let saved = engine.set_item_economics(econ)?;
                    Ok(json!({ "item_economics": saved }))
                }
                "check_encumbrance" => {
                    let cid = req_str(args, "character_id")?;
                    let rep = engine.check_character_encumbrance(&cid)?;
                    Ok(serde_json::to_value(rep)?)
                }
                "get_balances" => {
                    let oid = slugify(&req_str(args, "owner_id")?);
                    let balances = engine.db().list_currency_balances(&oid)?;
                    Ok(json!({ "owner_id": oid, "balances": balances }))
                }
                "set_balance" => {
                    let oid = req_str(args, "owner_id")?;
                    let curr = opt_str(args, "currency").unwrap_or_else(|| "copper_cash".to_string());
                    let amt = args
                        .get("amount")
                        .and_then(|v| v.as_i64())
                        .ok_or_else(|| anyhow!("Missing integer 'amount'"))?;
                    let reason = opt_str(args, "reason")
                        .or_else(|| opt_str(args, "notes"))
                        .unwrap_or_default();
                    let (bal, ev) = engine.set_currency_balance(&oid, &curr, amt, &reason)?;
                    Ok(json!({ "event_seq": ev.seq, "balance": bal, "currency": curr }))
                }
                "transfer_currency" => {
                    let from = req_str(args, "from_id")?;
                    let to = req_str(args, "to_id")?;
                    let amt = args
                        .get("amount")
                        .and_then(|v| v.as_i64())
                        .ok_or_else(|| anyhow!("Missing integer 'amount'"))?;
                    let curr = opt_str(args, "currency").unwrap_or_else(|| "copper_cash".to_string());
                    let reason = opt_str(args, "reason").unwrap_or_default();
                    let (fb, tb, ev) = engine.transfer_currency(&from, &to, amt, &curr, &reason)?;
                    Ok(json!({
                        "event_seq": ev.seq,
                        "summary": ev.summary,
                        "from_balance": fb,
                        "to_balance": tb,
                        "currency": curr
                    }))
                }
                "execute_transaction" => {
                    let kind = opt_str(args, "kind").unwrap_or_else(|| "purchase".to_string());
                    let buyer = req_str(args, "buyer_id").or_else(|_| req_str(args, "from_id"))?;
                    let seller = req_str(args, "seller_id").or_else(|_| req_str(args, "to_id"))?;
                    let amt = args
                        .get("amount")
                        .and_then(|v| v.as_i64())
                        .ok_or_else(|| anyhow!("Missing integer 'amount'"))?;
                    let curr = opt_str(args, "currency").unwrap_or_else(|| "copper_cash".to_string());
                    let tax = args.get("tax_rate_pct").and_then(|v| v.as_i64()).unwrap_or(0);
                    let tax_to = opt_str(args, "tax_recipient_id");
                    let item_name = opt_str(args, "item_name");
                    let qty = args
                        .get("quantity")
                        .or_else(|| args.get("item_quantity"))
                        .and_then(|v| v.as_i64())
                        .unwrap_or(1);
                    let notes = opt_str(args, "notes").unwrap_or_default();
                    let (mut res, _) = engine.execute_transaction(
                        &kind,
                        &buyer,
                        &seller,
                        amt,
                        &curr,
                        tax,
                        tax_to.as_deref(),
                        item_name.as_deref(),
                        qty,
                        &notes,
                    )?;
                    // Cohesive 1st- & 2nd-order purchase cascades: enrich delivered item metadata,
                    // sync item_economics (weight_kg & unit price), optional catalog record,
                    // equip_on_buy, garment fit & live encumbrance in ONE call.
                    if let Some(ref iname) = item_name {
                        let mut cascades = Vec::new();
                        let unit_price = args
                            .get("base_value")
                            .or_else(|| args.get("unit_value"))
                            .and_then(|v| v.as_i64())
                            .or_else(|| Some((amt / qty.max(1)).max(1)));
                        let weight_kg = args.get("weight_kg").and_then(|v| v.as_f64());
                        let volume_liters = args.get("volume_liters").and_then(|v| v.as_f64());
                        let slot = opt_str(args, "slot");
                        let tags = opt_str_vec(args, "tags");
                        let desc = opt_str(args, "description").unwrap_or_default();
                        let durability = opt_str(args, "durability");
                        let garment_cut = opt_str(args, "garment_cut").unwrap_or_default();
                        let garment_taper = opt_str(args, "garment_taper").unwrap_or_default();
                        let equip_on_buy = args
                            .get("equip_on_buy")
                            .and_then(|v| v.as_bool())
                            .unwrap_or(false);
                        let mut garment_measurements = std::collections::BTreeMap::new();
                        if let Some(obj) =
                            args.get("garment_measurements").and_then(|v| v.as_object())
                        {
                            for (k, v) in obj {
                                let s = v
                                    .as_str()
                                    .map(|x| x.trim().to_string())
                                    .unwrap_or_else(|| v.to_string());
                                garment_measurements.insert(k.trim().to_string(), s);
                            }
                        }
                        let has_extra_item_meta = slot.is_some()
                            || !tags.is_empty()
                            || !desc.is_empty()
                            || durability.is_some()
                            || !garment_measurements.is_empty()
                            || !garment_cut.is_empty()
                            || !garment_taper.is_empty()
                            || equip_on_buy;
                        let buyer_slug = slugify(&buyer);
                        if has_extra_item_meta
                            && engine.db().get_character_baseline(&buyer_slug).ok().flatten().is_some()
                        {
                            let patch_item = Item {
                                name: iname.clone(),
                                slot: slot.clone(),
                                quantity: 0,
                                equipped: equip_on_buy,
                                durability: durability.clone(),
                                tags: tags.clone(),
                                description: desc.clone(),
                                garment_measurements: garment_measurements.clone(),
                                garment_cut: garment_cut.clone(),
                                garment_taper: garment_taper.clone(),
                            };
                            if engine.add_item(&buyer_slug, patch_item, "Transaction item metadata").is_ok() {
                                cascades.push(format!(
                                    "Applied structured metadata to purchased item '{}' (equip={})",
                                    iname, equip_on_buy
                                ));
                            }
                        }
                        if args.get("catalog_item").and_then(|v| v.as_bool()).unwrap_or(false) {
                            let cat = CatalogItem {
                                id: String::new(),
                                name: iname.clone(),
                                item_type: opt_str(args, "item_type").unwrap_or_else(|| "gear".to_string()),
                                rarity_or_tier: String::new(),
                                slot,
                                quantity: qty.max(1),
                                equipped: equip_on_buy,
                                condition_or_durability: durability.unwrap_or_else(|| "New".to_string()),
                                origin_and_maker: format!("Purchased from {seller}"),
                                previous_owners: vec![slugify(&seller)],
                                current_holder_id: Some(buyer_slug.clone()),
                                significance: String::new(),
                                properties_and_effects: String::new(),
                                description: desc,
                                linked_text_id: None,
                                gm_notes: String::new(),
                                keywords: Vec::new(),
                                tags,
                                related_ids: Vec::new(),
                                garment_measurements,
                                garment_cut,
                                garment_taper,
                                created_at_world_time: String::new(),
                                updated_at_world_time: String::new(),
                            };
                            if let Ok((saved_cat, _)) = engine.upsert_catalog_item(cat, &notes) {
                                cascades.push(format!("Registered catalog item '{}'", saved_cat.id));
                            }
                        }
                        let (eq_cascades, enc_val) = engine.cascade_after_equipment_change(
                            &buyer_slug,
                            iname,
                            "acquire",
                            weight_kg,
                            unit_price,
                            Some(&curr),
                            volume_liters,
                        );
                        cascades.extend(eq_cascades);
                        if let Some(obj) = res.as_object_mut() {
                            if let Some(ev) = enc_val {
                                obj.insert("encumbrance".to_string(), ev);
                            }
                            if !cascades.is_empty() {
                                obj.insert("_cascades".to_string(), json!(cascades));
                            }
                        }
                    }
                    Ok(res)
                }
                "upsert_market" => {
                    let mkt: SettlementMarket = serde_json::from_value(args.clone())?;
                    let (saved, ev) = engine.upsert_market(mkt)?;
                    Ok(json!({
                        "event_seq": ev.seq,
                        "doc_path": engine.docs_dir().join("economy").join("markets.md").display().to_string(),
                        "market": saved
                    }))
                }
                "get_market_prices" => {
                    let pid = req_str(args, "place_id")?;
                    let report = engine.get_market_prices(&pid)?;
                    Ok(serde_json::to_value(report)?)
                }
                "update_market_supply" => {
                    let pid = req_str(args, "place_id")?;
                    let comm = req_str(args, "commodity")?;
                    let s_delta = args.get("supply_delta").and_then(|v| v.as_i64()).unwrap_or(0);
                    let d_delta = args.get("demand_delta").and_then(|v| v.as_i64()).unwrap_or(0);
                    let reason = opt_str(args, "reason").unwrap_or_default();
                    let (report, ev) =
                        engine.update_market_supply(&pid, &comm, s_delta, d_delta, &reason)?;
                    Ok(json!({ "event_seq": ev.seq, "market_prices": report }))
                }
                other => Err(anyhow!(
                    "Unknown manage_economy action '{other}'. Expected: set_item_weight, check_encumbrance, get_balances, set_balance, transfer_currency, execute_transaction, upsert_market, get_market_prices, update_market_supply."
                )),
            }
    }
}

/// Handler for the `manage_law_and_reputation` tool (moved verbatim from the former
/// `mcp.rs` monolith dispatcher).
#[allow(unused_variables)]
pub(crate) fn tool_manage_law_and_reputation(
    engine: &CampaignEngine,
    name: &str,
    args: &Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    {
        let action = req_str(args, "action")?.to_lowercase();
        match action.as_str() {
                "upsert_jurisdiction" => {
                    let j: JurisdictionRecord = serde_json::from_value(args.clone())?;
                    let (saved, ev) = engine.upsert_jurisdiction(j)?;
                    Ok(json!({ "event_seq": ev.seq, "jurisdiction": saved }))
                }
                "check_jurisdiction" => {
                    let pid = opt_str(args, "place_id").map(|p| slugify(&p));
                    let all = engine.db().list_jurisdictions()?;
                    let matched: Vec<_> = match pid {
                        Some(ref p) => all
                            .into_iter()
                            .filter(|j| j.place_ids.contains(p) || j.id == *p)
                            .collect(),
                        None => all,
                    };
                    let crimes = engine.db().list_crimes(
                        opt_str(args, "suspect_id").map(|s| slugify(&s)).as_deref(),
                        matched.first().map(|j| j.id.as_str()),
                    )?;
                    Ok(json!({ "jurisdictions": matched, "crimes": crimes }))
                }
                "record_crime" => {
                    let c: CrimeRecord = serde_json::from_value(args.clone())?;
                    let (saved, ev) = engine.record_crime(c)?;
                    Ok(json!({ "event_seq": ev.seq, "crime": saved }))
                }
                "update_warrant" => {
                    let cid = slugify(&req_str(args, "crime_id")?);
                    let mut c = engine
                        .db()
                        .get_crime(&cid)?
                        .ok_or_else(|| anyhow!("Crime record '{cid}' not found"))?;
                    if let Some(st) = opt_str(args, "warrant_status") {
                        c.warrant_status = st;
                    }
                    if let Some(b) = args.get("bounty").and_then(|v| v.as_i64()) {
                        c.bounty = b;
                    }
                    if let Some(n) = opt_str(args, "notes") {
                        c.notes = n;
                    }
                    let (saved, ev) = engine.record_crime(c)?;
                    Ok(json!({ "event_seq": ev.seq, "crime": saved }))
                }
                "modify_reputation" => {
                    let eid = req_str(args, "entity_id")?;
                    let tid = req_str(args, "target_group_id")?;
                    let delta = args
                        .get("delta")
                        .and_then(|v| v.as_i64())
                        .ok_or_else(|| anyhow!("Missing integer 'delta'"))?;
                    let notes = opt_str(args, "notes").unwrap_or_default();
                    let (rep, ev) = engine.modify_reputation(&eid, &tid, delta, &notes)?;
                    Ok(json!({ "event_seq": ev.seq, "reputation": rep }))
                }
                "remove_reputation" => {
                    let eid = req_str(args, "entity_id")?;
                    let tid = req_str(args, "target_group_id")?;
                    let notes = opt_str(args, "notes")
                        .or_else(|| opt_str(args, "reason"))
                        .unwrap_or_default();
                    let (removed, ev) = engine.remove_reputation(&eid, &tid, &notes)?;
                    Ok(json!({ "event_seq": ev.seq, "removed": removed, "entity_id": eid, "target_group_id": tid }))
                }
                "get_reputation" => {
                    let eid = opt_str(args, "entity_id").map(|s| slugify(&s));
                    let tid = opt_str(args, "target_group_id").map(|s| slugify(&s));
                    let list = engine.db().list_reputations(eid.as_deref(), tid.as_deref())?;
                    Ok(json!({ "count": list.len(), "standings": list }))
                }
                "upsert_obligation" => {
                    let ob = crate::world_sim::ObligationRecord {
                        id: opt_str(args, "obligation_id")
                            .or_else(|| opt_str(args, "id"))
                            .unwrap_or_default(),
                        creditor_id: req_str(args, "creditor_id")?,
                        debtor_id: req_str(args, "debtor_id")?,
                        kind: opt_str(args, "kind").unwrap_or_else(|| "favor".to_string()),
                        weight: args.get("weight").and_then(|v| v.as_i64()).unwrap_or(30),
                        summary: req_str(args, "summary")?,
                        visibility: opt_str(args, "visibility")
                            .unwrap_or_else(|| "public".to_string()),
                        status: opt_str(args, "status").unwrap_or_else(|| "open".to_string()),
                        due_world_hours: args.get("due_world_hours").and_then(|v| v.as_u64()),
                        notes: opt_str(args, "notes").unwrap_or_default(),
                        created_at_world_time: String::new(),
                        updated_at_world_time: String::new(),
                    };
                    let (saved, ev) = engine.upsert_obligation(ob)?;
                    Ok(json!({ "event_seq": ev.seq, "obligation": saved }))
                }
                "resolve_obligation" => {
                    let oid = opt_str(args, "obligation_id")
                        .or_else(|| opt_str(args, "id"))
                        .ok_or_else(|| anyhow!("Missing 'obligation_id'"))?;
                    let st = opt_str(args, "status").unwrap_or_else(|| "fulfilled".to_string());
                    let notes = opt_str(args, "notes").unwrap_or_default();
                    let (saved, ev) = engine.resolve_obligation(&oid, &st, &notes)?;
                    Ok(json!({ "event_seq": ev.seq, "obligation": saved }))
                }
                "list_obligations" => {
                    let eid = opt_str(args, "entity_id").map(|s| slugify(&s));
                    let cid = opt_str(args, "creditor_id").map(|s| slugify(&s));
                    let did = opt_str(args, "debtor_id").map(|s| slugify(&s));
                    let st = opt_str(args, "status");
                    let inc_gm = args
                        .get("include_gm_secrets")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(true);
                    let list = engine.db().list_obligations(
                        eid.as_deref(),
                        cid.as_deref(),
                        did.as_deref(),
                        st.as_deref(),
                        inc_gm,
                    )?;
                    Ok(json!({ "count": list.len(), "obligations": list }))
                }
                other => Err(anyhow!(
                    "Unknown manage_law_and_reputation action '{other}'. Expected: upsert_jurisdiction, check_jurisdiction, record_crime, update_warrant, modify_reputation, remove_reputation, get_reputation, upsert_obligation, resolve_obligation, list_obligations."
                )),
            }
    }
}

/// Handler for the `manage_health_and_downtime` tool (moved verbatim from the former
/// `mcp.rs` monolith dispatcher).
#[allow(unused_variables)]
pub(crate) fn tool_manage_health_and_downtime(
    engine: &CampaignEngine,
    name: &str,
    args: &Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    {
        let action = req_str(args, "action")?.to_lowercase();
        match action.as_str() {
                "apply_injury" => {
                    let inj = InjuryRecord {
                        id: opt_str(args, "injury_id").unwrap_or_default(),
                        character_id: req_str(args, "character_id")?,
                        name: req_str(args, "name")?,
                        severity: opt_str(args, "severity").unwrap_or_else(|| "moderate".to_string()),
                        body_location: opt_str(args, "body_location").unwrap_or_default(),
                        complications: opt_str_vec(args, "complications"),
                        treated: false,
                        recovery_days_total: args.get("recovery_days").and_then(|v| v.as_i64()).unwrap_or(0),
                        recovery_days_remaining: args.get("recovery_days").and_then(|v| v.as_i64()).unwrap_or(0),
                        status: "active".to_string(),
                        source_event_id: args.get("source_event_id").and_then(|v| v.as_i64()),
                        notes: opt_str(args, "notes").unwrap_or_default(),
                        inflicted_at_world_time: String::new(),
                        updated_at_world_time: String::new(),
                    };
                    let (saved, ev) = engine.apply_injury(inj)?;
                    Ok(json!({ "event_seq": ev.seq, "injury": saved }))
                }
                "treat_injury" => {
                    let iid = req_str(args, "injury_id")?;
                    let notes = opt_str(args, "notes").unwrap_or_default();
                    let reduced = args.get("days_reduced").and_then(|v| v.as_i64()).unwrap_or(1);
                    let (saved, ev) = engine.treat_injury(&iid, &notes, reduced)?;
                    Ok(json!({ "event_seq": ev.seq, "injury": saved }))
                }
                "advance_recovery" => {
                    let cid = req_str(args, "character_id")?;
                    let days = args.get("days").and_then(|v| v.as_i64()).unwrap_or(1);
                    let updated = engine.advance_injury_recovery(&cid, days)?;
                    Ok(json!({ "count": updated.len(), "injuries": updated }))
                }
                "list_injuries" => {
                    let cid = opt_str(args, "character_id").map(|s| slugify(&s));
                    let active_only = args.get("active_only").and_then(|v| v.as_bool()).unwrap_or(true);
                    let list = engine.db().list_injuries(cid.as_deref(), active_only)?;
                    Ok(json!({ "count": list.len(), "injuries": list }))
                }
                "resolve_downtime" => {
                    let cid = req_str(args, "character_id")?;
                    let activity = req_str(args, "activity")?;
                    let days = args.get("days").and_then(|v| v.as_u64()).unwrap_or(1);
                    let (_, _, tev) = engine.advance_time(
                        days * 1440,
                        None,
                        Some(format!("Downtime ({days}d) for {cid}: {activity}")),
                    )?;
                    let mut check_opt = None;
                    if let Some(dc) = args.get("difficulty").and_then(|v| v.as_i64()) {
                        check_opt = Some(engine.resolve_check(CheckRequest {
                            actor_id: Some(cid.clone()),
                            action: format!("Downtime: {activity}"),
                            profile: opt_str(args, "profile"),
                            stat: opt_str(args, "stat"),
                            skill: opt_str(args, "skill"),
                            technique: opt_str(args, "technique"),
                            progression_track: opt_str(args, "progression_track"),
                            equipment: vec![],
                            difficulty: dc,
                            dc_tier: opt_str(args, "dc_tier"),
                            dc_factors: vec![],
                            modifier: args.get("modifier").and_then(|v| v.as_i64()).unwrap_or(0),
                            situational_modifiers: vec![],
                            advantage: "none".to_string(),
                            dice_override: None,
                            auto_hydrate: Some(true),
                            award_skill_xp: None,
                            stakes: opt_str(args, "stakes").unwrap_or_default(),
                            seed: opt_seed(args, "seed")?,
                            dry_run: false,
                            strict_validation: false,
                            log_to_ledger: true,
                            causal_event_ids: vec![tev.seq],
                            visibility: "public".to_string(),
                        })?);
                    }
                    let recovered = engine.advance_injury_recovery(&cid, days as i64)?;
                    Ok(json!({
                        "time_event_seq": tev.seq,
                        "days": days,
                        "activity": activity,
                        "check": check_opt,
                        "injuries_updated": recovered
                    }))
                }
                "begin_crafting" => {
                    let proj: CraftingProject = serde_json::from_value(args.clone())?;
                    let (saved, ev) = engine.begin_crafting(proj)?;
                    Ok(json!({ "event_seq": ev.seq, "project": saved }))
                }
                "resolve_crafting" => {
                    let pid = req_str(args, "project_id")?;
                    let hrs = args.get("hours_worked").and_then(|v| v.as_u64()).unwrap_or(4);
                    let prof = opt_str(args, "profile");
                    let seed = opt_seed(args, "seed")?;
                    let (saved, check, ev) =
                        engine.resolve_crafting(&pid, hrs, prof.as_deref(), seed)?;
                    Ok(json!({ "event_seq": ev.seq, "project": saved, "check": check }))
                }
                "resolve_progression" => {
                    // System-agnostic progression check (e.g. cultivation breakthrough, body tempering, rank trial)
                    let cid = req_str(args, "character_id")?;
                    let kind = opt_str(args, "progression_kind")
                        .unwrap_or_else(|| "breakthrough".to_string());
                    let dc = args.get("difficulty").and_then(|v| v.as_i64()).unwrap_or(15);
                    let check = engine.resolve_check(CheckRequest {
                        actor_id: Some(cid.clone()),
                        action: format!("Progression ({kind})"),
                        profile: opt_str(args, "profile"),
                        stat: opt_str(args, "stat"),
                        skill: opt_str(args, "skill"),
                        technique: opt_str(args, "technique"),
                        progression_track: opt_str(args, "progression_track"),
                        equipment: opt_str_vec(args, "equipment"),
                        difficulty: dc,
                        dc_tier: opt_str(args, "dc_tier"),
                        dc_factors: vec![],
                        modifier: args.get("modifier").and_then(|v| v.as_i64()).unwrap_or(0),
                        situational_modifiers: parse_modifier_sources(args.get("situational_modifiers")),
                        advantage: opt_str(args, "advantage").unwrap_or_else(|| "none".to_string()),
                        dice_override: opt_str(args, "dice_override"),
                        auto_hydrate: Some(true),
                        award_skill_xp: None,
                        stakes: opt_str(args, "stakes")
                            .unwrap_or_else(|| "Advancement vs bottleneck / backlash".to_string()),
                        seed: opt_seed(args, "seed")?,
                        dry_run: false,
                        strict_validation: false,
                        log_to_ledger: true,
                        causal_event_ids: opt_i64_vec(args, "causal_event_ids"),
                        visibility: "public".to_string(),
                    })?;
                    let ev = engine.db().append_event_causal(
                        check.location_id.clone(),
                        vec![slugify(&cid)],
                        format!(
                            "Progression [{kind}] for {cid}: {} ({})",
                            check.outcome, check.degree
                        ),
                        EventPayload::ProgressionResolved {
                            actor_id: slugify(&cid),
                            progression_kind: kind,
                            outcome: check.outcome.clone(),
                            notes: check.degree.clone(),
                        },
                        EventCausalMeta {
                            actor_id: Some(slugify(&cid)),
                            causal_event_ids: check.event_id.into_iter().collect(),
                            visibility: "public".to_string(),
                        },
                    )?;
                    Ok(json!({ "event_seq": ev.seq, "check": check }))
                }
                other => Err(anyhow!(
                    "Unknown manage_health_and_downtime action '{other}'. Expected: apply_injury, treat_injury, advance_recovery, list_injuries, resolve_downtime, begin_crafting, resolve_crafting, resolve_progression."
                )),
            }
    }
}

/// Handler for the `manage_weather` tool (moved verbatim from the former
/// `mcp.rs` monolith dispatcher).
#[allow(unused_variables)]
pub(crate) fn tool_manage_weather(
    engine: &CampaignEngine,
    name: &str,
    args: &Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    {
        let action = opt_str(args, "action")
            .unwrap_or_else(|| "advance".to_string())
            .to_lowercase();
        let pid = req_str(args, "place_id")?;
        match action.as_str() {
            "generate" | "advance" => {
                let seed = opt_seed(args, "seed")?;
                let (w, ev) = engine.advance_place_weather(&pid, seed)?;
                Ok(json!({ "event_seq": ev.seq, "place_id": pid, "weather": w }))
            }
            "get" => {
                let pl = engine.get_place(&pid, None)?;
                Ok(json!({
                    "place_id": pl.baseline.id,
                    "season": pl.current.current_season,
                    "climate": pl.baseline.climate,
                    "weather": pl.current.current_weather
                }))
            }
            other => Err(anyhow!(
                "Unknown manage_weather action '{other}'. Expected: generate, advance, get."
            )),
        }
    }
}

/// Handler for the `manage_progression` tool (moved verbatim from the former
/// `mcp.rs` monolith dispatcher).
#[allow(unused_variables)]
pub(crate) fn tool_manage_progression(
    engine: &CampaignEngine,
    name: &str,
    args: &Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    {
        let action = req_str(args, "action")?.to_lowercase();
        match action.as_str() {
                "define_ladder" => {
                    let mut ladder = if let Some(preset) = opt_str(args, "preset") {
                        let mut p = ProgressionLadder::from_preset(
                            &preset,
                            opt_str(args, "ladder_id").or_else(|| opt_str(args, "id")).as_deref(),
                        )?;
                        if let Some(n) = opt_str(args, "name") {
                            p.name = n;
                        }
                        if let Some(d) = opt_str(args, "description") {
                            p.description = d;
                        }
                        if let Some(k) = opt_str(args, "kind") {
                            p.kind = k;
                        }
                        if let Some(st) = opt_str(args, "source_text_id") {
                            p.source_text_id = Some(st);
                        }
                        if let Some(si) = opt_str(args, "source_item_id") {
                            p.source_item_id = Some(si);
                        }
                        if let Some(mt) = opt_str(args, "manual_title") {
                            p.manual_title = mt;
                        }
                        if let Some(mn) = opt_str(args, "manual_notes") {
                            p.manual_notes = mn;
                        }
                        let extra_tags = opt_str_vec(args, "default_check_tags");
                        if !extra_tags.is_empty() {
                            p.default_check_tags = extra_tags;
                        }
                        p
                    } else {
                        let stages: Vec<ProgressionStageDef> = args
                            .get("stages")
                            .map(|v| serde_json::from_value(v.clone()))
                            .transpose()
                            .map_err(|e| anyhow!("Invalid 'stages' array: {e}"))?
                            .ok_or_else(|| {
                                anyhow!(
                                    "define_ladder requires either 'preset' (xianxia_standard, body_tempering, dnd_level_20, scifi_tier) or a 'stages' array"
                                )
                            })?;
                        ProgressionLadder {
                            id: opt_str(args, "ladder_id")
                                .or_else(|| opt_str(args, "id"))
                                .unwrap_or_default(),
                            name: req_str(args, "name")?,
                            kind: opt_str(args, "kind")
                                .unwrap_or_else(|| "realm_ladder".to_string()),
                            description: opt_str(args, "description").unwrap_or_default(),
                            source_text_id: opt_str(args, "source_text_id"),
                            source_item_id: opt_str(args, "source_item_id"),
                            manual_title: opt_str(args, "manual_title").unwrap_or_default(),
                            manual_notes: opt_str(args, "manual_notes").unwrap_or_default(),
                            default_check_tags: opt_str_vec(args, "default_check_tags"),
                            stages,
                            updated_at_world_time: String::new(),
                        }
                    };
                    if ladder.id.trim().is_empty() {
                        ladder.id = slugify(&ladder.name);
                    }
                    let (saved, ev) = engine.define_progression_ladder(ladder)?;
                    Ok(json!({ "event_seq": ev.seq, "summary": ev.summary, "ladder": saved }))
                }
                "list_ladders" => {
                    let ladders = engine.list_progression_ladders()?;
                    Ok(json!({ "count": ladders.len(), "ladders": ladders }))
                }
                "enroll_track" => {
                    let cid = req_str(args, "character_id")?;
                    let reason = opt_str(args, "reason").unwrap_or_default();
                    let ladder_id = opt_str(args, "ladder_id");
                    let name = opt_str(args, "name")
                        .or_else(|| opt_str(args, "track_id"))
                        .or_else(|| ladder_id.clone())
                        .ok_or_else(|| anyhow!("Missing 'name', 'track_id', or 'ladder_id'"))?;
                    let sub_max = args
                        .get("sub_stage_max")
                        .and_then(|v| v.as_u64())
                        .unwrap_or(9) as u32;
                    let sub = args
                        .get("sub_stage")
                        .and_then(|v| v.as_u64())
                        .unwrap_or(1) as u32;
                    let track = CharacterProgressionTrack {
                        character_id: cid,
                        track_id: opt_str(args, "track_id").unwrap_or_else(|| slugify(&name)),
                        name,
                        track_kind: opt_str(args, "track_kind")
                            .unwrap_or_else(|| "primary_realm".to_string()),
                        ladder_id,
                        source_text_id: opt_str(args, "source_text_id"),
                        source_item_id: opt_str(args, "source_item_id"),
                        manual_title: opt_str(args, "manual_title").unwrap_or_default(),
                        manual_notes: opt_str(args, "manual_notes").unwrap_or_default(),
                        major_stage_index: args
                            .get("major_stage_index")
                            .and_then(|v| v.as_u64())
                            .unwrap_or(0) as u32,
                        major_stage_name: opt_str(args, "major_stage_name").unwrap_or_default(),
                        sub_stage: sub,
                        sub_stage_max: sub_max,
                        sub_stage_label: opt_str(args, "sub_stage_label").unwrap_or_default(),
                        current_xp: args
                            .get("current_xp")
                            .and_then(|v| v.as_u64())
                            .unwrap_or(0),
                        xp_to_next: args
                            .get("xp_to_next")
                            .and_then(|v| v.as_u64())
                            .unwrap_or(100),
                        cumulative_xp: args
                            .get("cumulative_xp")
                            .or_else(|| args.get("current_xp"))
                            .and_then(|v| v.as_u64())
                            .unwrap_or(0),
                        at_bottleneck: args
                            .get("at_bottleneck")
                            .and_then(|v| v.as_bool())
                            .unwrap_or(false),
                        bottleneck_reason: opt_str(args, "bottleneck_reason").unwrap_or_default(),
                        halt_conditions: opt_str_vec(args, "halt_conditions"),
                        active_properties: opt_str_vec(args, "active_properties"),
                        check_modifier: args
                            .get("check_modifier")
                            .and_then(|v| v.as_i64())
                            .unwrap_or(0),
                        check_tags: opt_str_vec(args, "check_tags"),
                        status: opt_str(args, "status").unwrap_or_else(|| "active".to_string()),
                        notes: opt_str(args, "notes").unwrap_or_default(),
                        gm_notes: opt_str(args, "gm_notes").unwrap_or_default(),
                        stage_rules: match args.get("stage_rules") {
                            Some(v) if !v.is_null() => serde_json::from_value(v.clone())
                                .map_err(|e| anyhow!("'stage_rules': {e} (expected a JSON object mapping stage keys to StageTransitionRule bundles; nothing was enrolled)"))?,
                            _ => Default::default(),
                        },
                        updated_at_world_time: String::new(),
                    };
                    let (saved, ev) = engine.enroll_progression_track(track, &reason)?;
                    Ok(json!({ "event_seq": ev.seq, "summary": ev.summary, "track": saved }))
                }
                "advance_xp" => {
                    let cid = req_str(args, "character_id")?;
                    let tid = req_str(args, "track_id")?;
                    let xp = args
                        .get("xp")
                        .or_else(|| args.get("add_xp"))
                        .or_else(|| args.get("delta_xp"))
                        .and_then(|v| v.as_i64())
                        .ok_or_else(|| anyhow!("Missing integer 'xp' (or 'add_xp' / 'delta_xp')"))?;
                    let reason = opt_str(args, "reason").unwrap_or_default();
                    let allow_demote = args
                        .get("allow_demote")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(true);
                    if xp >= 0 {
                        let (res, _) =
                            engine.advance_progression_xp(&cid, &tid, xp as u64, &reason)?;
                        Ok(res)
                    } else {
                        let (res, _) = engine.adjust_progression_xp(
                            &cid,
                            &tid,
                            Some(xp),
                            None,
                            None,
                            false,
                            false,
                            allow_demote,
                            &reason,
                        )?;
                        Ok(res)
                    }
                }
                "adjust_xp" | "revert_xp" | "reset_xp" => {
                    let cid = req_str(args, "character_id")?;
                    let tid = req_str(args, "track_id")?;
                    let reason = opt_str(args, "reason").unwrap_or_default();
                    let delta_xp = args
                        .get("delta_xp")
                        .or_else(|| args.get("xp"))
                        .or_else(|| args.get("add_xp"))
                        .and_then(|v| v.as_i64())
                        .map(|d| {
                            if action.eq_ignore_ascii_case("revert_xp") && d > 0 {
                                -d
                            } else {
                                d
                            }
                        });
                    let set_current_xp = args
                        .get("set_current_xp")
                        .or_else(|| args.get("current_xp"))
                        .and_then(|v| v.as_u64());
                    let set_cumulative_xp = args
                        .get("set_cumulative_xp")
                        .or_else(|| args.get("cumulative_xp"))
                        .and_then(|v| v.as_u64());
                    let reset_track = args
                        .get("reset_track")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false);
                    let mut reset_stage_xp = args
                        .get("reset_stage_xp")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false);
                    if action.eq_ignore_ascii_case("reset_xp")
                        && !reset_track
                        && !reset_stage_xp
                        && set_current_xp.is_none()
                        && set_cumulative_xp.is_none()
                        && delta_xp.is_none()
                    {
                        reset_stage_xp = true;
                    }
                    let allow_demote = args
                        .get("allow_demote")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(true);
                    let (res, _) = engine.adjust_progression_xp(
                        &cid,
                        &tid,
                        delta_xp,
                        set_current_xp,
                        set_cumulative_xp,
                        reset_stage_xp,
                        reset_track,
                        allow_demote,
                        &reason,
                    )?;
                    Ok(res)
                }
                "remove_track" => {
                    let cid = req_str(args, "character_id")?;
                    let tid = req_str(args, "track_id")?;
                    let reason = opt_str(args, "reason").unwrap_or_default();
                    let ev = engine.remove_progression_track(&cid, &tid, &reason)?;
                    Ok(json!({ "event_seq": ev.seq, "summary": ev.summary, "removed": true }))
                }
                "attempt_breakthrough" => {
                    let cid = req_str(args, "character_id")?;
                    let tid = req_str(args, "track_id")?;
                    let dc_factors: Vec<DcFactorInput> = args
                        .get("dc_factors")
                        .map(|v| serde_json::from_value(v.clone()))
                        .transpose()
                        .map_err(|e| anyhow!("Invalid 'dc_factors': {e}"))?
                        .unwrap_or_default();
                    let (res, _) = engine.attempt_progression_breakthrough(
                        &cid,
                        &tid,
                        opt_str(args, "profile").as_deref(),
                        opt_str(args, "stat"),
                        opt_str(args, "skill"),
                        args.get("difficulty").and_then(|v| v.as_i64()),
                        opt_str(args, "dc_tier"),
                        dc_factors,
                        args.get("modifier").and_then(|v| v.as_i64()).unwrap_or(0),
                        opt_str(args, "advantage").unwrap_or_else(|| "none".to_string()),
                        opt_str(args, "stakes").unwrap_or_default(),
                        opt_seed(args, "seed")?,
                        opt_str(args, "next_stage_name"),
                    )?;
                    Ok(res)
                }
                "update_track" => {
                    let cid = req_str(args, "character_id")?;
                    let tid = req_str(args, "track_id")?;
                    let reason = opt_str(args, "reason").unwrap_or_default();
                    let (saved, ev) =
                        engine.update_progression_track(&cid, &tid, args, &reason)?;
                    Ok(json!({ "event_seq": ev.seq, "summary": ev.summary, "track": saved }))
                }
                "get_character_progression" => {
                    let allow_secrets = allow_gm_secrets(args);
                    let cid = req_str(args, "character_id")?;
                    let mut tracks = engine.list_character_progressions(&cid)?;
                    let mut has_future_rules = false;
                    for tr in &mut tracks {
                        let cur_m = tr.major_stage_index;
                        let cur_s = tr.sub_stage;
                        if tr
                            .stage_rules
                            .keys()
                            .any(|k| stage_rule_key_is_future(k, cur_m, cur_s))
                        {
                            has_future_rules = true;
                        }
                        if !allow_secrets {
                            tr.stage_rules
                                .retain(|k, _| !stage_rule_key_is_future(k, cur_m, cur_s));
                        }
                    }
                    let mut out = json!({ "character_id": cid, "count": tracks.len(), "tracks": tracks });
                    if allow_secrets && has_future_rules {
                        if let Some(obj) = out.as_object_mut() {
                            obj.insert(
                                "_gm_non_disclosure_seal".to_string(),
                                Value::String(GM_NON_DISCLOSURE_SEAL.to_string()),
                            );
                        }
                    }
                    Ok(out)
                }
                other => Err(anyhow!(
                    "Unknown manage_progression action '{other}'. Expected: define_ladder, list_ladders, enroll_track, advance_xp, adjust_xp, revert_xp, reset_xp, attempt_breakthrough, update_track, remove_track, get_character_progression."
                )),
            }
    }
}

/// Handler for the `advance_world` tool (moved verbatim from the former
/// `mcp.rs` monolith dispatcher).
#[allow(unused_variables)]
pub(crate) fn tool_advance_world(
    engine: &CampaignEngine,
    name: &str,
    args: &Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    {
        let hours = args
            .get("duration_hours")
            .and_then(|v| v.as_u64())
            .or_else(|| {
                args.get("duration_days")
                    .and_then(|v| v.as_u64())
                    .map(|d| d * 24)
            })
            .unwrap_or(24);
        let places = opt_str_vec(args, "place_ids");
        let factions = opt_str_vec(args, "faction_ids");
        let chars = opt_str_vec(args, "character_ids");
        let tick_weather = args
            .get("tick_weather")
            .and_then(|v| v.as_bool())
            .unwrap_or(true);
        let tick_recovery = args
            .get("tick_recovery")
            .and_then(|v| v.as_bool())
            .unwrap_or(true);
        let tick_markets = args
            .get("tick_markets")
            .and_then(|v| v.as_bool())
            .unwrap_or(true);
        let tick_upkeep = args
            .get("tick_upkeep")
            .and_then(|v| v.as_bool())
            .unwrap_or(true);
        let prep_dossiers = args
            .get("prepare_autonomy_dossiers")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let tick_npc_movements = args
            .get("tick_npc_movements")
            .and_then(|v| v.as_bool())
            .unwrap_or(true);
        let seed = opt_seed(args, "seed")?;
        engine.advance_world(
            hours,
            &places,
            &factions,
            &chars,
            tick_weather,
            tick_recovery,
            tick_markets,
            tick_upkeep,
            prep_dossiers,
            tick_npc_movements,
            seed,
        )
    }
}

/// Handler for the `roll_dice` tool (moved verbatim from the former
/// `mcp.rs` monolith dispatcher).
#[allow(unused_variables)]
pub(crate) fn tool_roll_dice(
    engine: &CampaignEngine,
    name: &str,
    args: &Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    {
        let expr = req_str(args, "expression")?;
        let actor_id = opt_str(args, "actor_id");
        let location_id = opt_str(args, "location_id");
        let purpose = opt_str(args, "purpose").unwrap_or_default();
        let log_to_ledger = args
            .get("log_to_ledger")
            .and_then(|v| v.as_bool())
            .unwrap_or(true);
        let seed = opt_seed(args, "seed")?;
        let (res, ev) = engine.roll_and_optionally_log(
            &expr,
            actor_id,
            location_id,
            &purpose,
            log_to_ledger,
            seed,
        )?;
        Ok(json!({
            "roll": res,
            "event_seq": ev.map(|e| e.seq)
        }))
    }
}
