//! Small argument-parsing helpers shared by tool handlers.
use super::*;

pub(crate) fn req_str(args: &Value, key: &str) -> Result<String> {
    args.get(key)
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .ok_or_else(|| anyhow!("Missing required string parameter '{key}'"))
}

pub(crate) fn opt_str(args: &Value, key: &str) -> Option<String> {
    args.get(key)
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
}

pub(crate) fn opt_str_vec(args: &Value, key: &str) -> Vec<String> {
    args.get(key)
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|item| item.as_str().map(|s| s.to_string()))
                .collect()
        })
        .unwrap_or_default()
}

pub(crate) const MAX_SAFE_NUMERIC_DELTA: i64 = 1_000_000_000;

pub(crate) fn opt_bounded_i64(args: &Value, key: &str, min: i64, max: i64) -> Result<Option<i64>> {
    let Some(v) = args.get(key) else {
        return Ok(None);
    };
    if v.is_null() {
        return Ok(None);
    }
    let n = v
        .as_i64()
        .ok_or_else(|| anyhow!("Parameter '{key}' must be an integer."))?;
    if n < min || n > max {
        return Err(anyhow!(
            "Parameter '{key}' ({n}) is outside allowed bounds [{min}..={max}]."
        ));
    }
    Ok(Some(n))
}

pub(crate) fn opt_seed(args: &Value, key: &str) -> Result<Option<u64>> {
    let Some(v) = args.get(key) else {
        return Ok(None);
    };
    if v.is_null() {
        return Ok(None);
    }
    v.as_u64()
        .map(Some)
        .ok_or_else(|| anyhow!("Parameter '{key}' must be a non-negative integer (u64); got {v}."))
}

pub(crate) fn opt_i64_vec(args: &Value, key: &str) -> Vec<i64> {
    args.get(key)
        .and_then(|v| v.as_array())
        .map(|arr| arr.iter().filter_map(|item| item.as_i64()).collect())
        .unwrap_or_default()
}

pub(crate) fn parse_map_cell(
    grid_id: &str,
    x: i32,
    y: i32,
    obj: &Value,
) -> crate::world_sim::MapGridCell {
    let features: Vec<String> = opt_str_vec(obj, "features")
        .into_iter()
        .map(|s| s.trim().to_ascii_lowercase().replace(' ', "_"))
        .filter(|s| !s.is_empty())
        .collect();
    let mut saturation = std::collections::BTreeMap::new();
    if let Some(map_obj) = obj.get("saturation").and_then(|v| v.as_object()) {
        for (k, v) in map_obj {
            let nk = k.trim().to_ascii_lowercase().replace(' ', "_");
            if nk.is_empty() {
                continue;
            }
            if let Some(n) = v.as_u64() {
                saturation.insert(nk, n.min(100) as u8);
            } else if let Some(f) = v.as_f64() {
                saturation.insert(nk, f.round().clamp(0.0, 100.0) as u8);
            }
        }
    }
    crate::world_sim::MapGridCell {
        grid_id: grid_id.to_string(),
        x,
        y,
        terrain: opt_str(obj, "terrain").unwrap_or_default(),
        elevation: obj.get("elevation").and_then(|v| v.as_i64()).unwrap_or(0) as i32,
        label: opt_str(obj, "label").unwrap_or_default(),
        place_id: opt_str(obj, "place_id"),
        landmark_name: opt_str(obj, "landmark_name").unwrap_or_default(),
        faction_control: opt_str(obj, "faction_control"),
        fog_status: opt_str(obj, "fog_status").unwrap_or_else(|| "charted".to_string()),
        passable: obj
            .get("passable")
            .and_then(|v| v.as_bool())
            .unwrap_or(true),
        hazards: opt_str_vec(obj, "hazards"),
        features,
        district: opt_str(obj, "district").unwrap_or_default(),
        saturation,
        notes: opt_str(obj, "notes").unwrap_or_default(),
        gm_notes: opt_str(obj, "gm_notes").unwrap_or_default(),
        updated_at_world_time: String::new(),
    }
}

pub(crate) fn with_sub_action_as_action(mut args: Value, fallback_action: Option<&str>) -> Value {
    if let Some(obj) = args.as_object_mut() {
        obj.remove("op");
        obj.remove("operation");
        if let Some(sa) = obj.remove("sub_action") {
            obj.insert("action".to_string(), sa);
        } else if let Some(fb) = fallback_action {
            obj.insert("action".to_string(), Value::String(fb.to_string()));
        }
    }
    args
}

pub(crate) fn extract_op(args: &Value, default_op: &str) -> String {
    opt_str(args, "op")
        .or_else(|| opt_str(args, "operation"))
        .or_else(|| opt_str(args, "action"))
        .unwrap_or_else(|| default_op.to_string())
        .trim()
        .to_ascii_lowercase()
}

// ---------------------------------------------------------------------------
// Vector grid editor: strict parsers (B3 discipline — malformed input is an
// error, never a silent drop)
// ---------------------------------------------------------------------------

/// Strictly parses the `ops` array of a `draw_grid` call.
pub(crate) fn parse_draw_ops(args: &Value) -> Result<Vec<crate::world_sim::DrawOp>> {
    let arr = args
        .get("ops")
        .and_then(|v| v.as_array())
        .ok_or_else(|| anyhow!("draw_grid requires an 'ops' array of draw operations"))?;
    if arr.is_empty() {
        bail!("draw_grid requires a non-empty 'ops' array");
    }
    let mut ops = Vec::with_capacity(arr.len());
    for (i, item) in arr.iter().enumerate() {
        let op: crate::world_sim::DrawOp = serde_json::from_value(item.clone()).map_err(|e| {
            anyhow!("ops[{i}]: {e} (expected {{type, x, y, x2?, y2?, points?, radius?, width?, doors?, value?, paint?, wall_paint?, brush_shape?, brush_size?}})")
        })?;
        if op.op_type.trim().is_empty() {
            bail!("ops[{i}]: missing 'type' (point, line, path, rect_outline, rect_fill, disc, poly_fill, floodfill, room, corridor, erase, erase_tile, erase_feature)");
        }
        ops.push(op);
    }
    Ok(ops)
}

/// Strictly parses a `marker` object for the grid_markers add/update op.
pub(crate) fn parse_grid_marker(args: &Value) -> Result<crate::world_sim::GridMarker> {
    let obj = args
        .get("marker")
        .ok_or_else(|| anyhow!("markers op requires a 'marker' object (label, kind, x, y)"))?;
    serde_json::from_value(obj.clone())
        .map_err(|e| anyhow!("'marker': {e} (expected {{id?, x, y, glyph?, label, kind, description?, visibility?, linked_place_id?, linked_character_id?}})"))
}

/// Strictly parses a `tile` object for the tiles upsert op.
pub(crate) fn parse_tile_def(args: &Value) -> Result<crate::world_sim::TileDef> {
    let obj = args.get("tile").ok_or_else(|| {
        anyhow!("tiles op 'upsert' requires a 'tile' object (slug, glyph, terrain)")
    })?;
    serde_json::from_value(obj.clone())
        .map_err(|e| anyhow!("'tile': {e} (expected {{slug, glyph, terrain, features?, passable?, indoor?, description?}})"))
}

/// Strict saturation validation for direct `set_cell` cells: every value must
/// be numeric (previously non-numeric saturation values were silently
/// dropped — the B3 disease).
pub(crate) fn validate_cell_saturation(item: &Value) -> Result<()> {
    let Some(map_obj) = item.get("saturation") else {
        return Ok(());
    };
    if map_obj.is_null() {
        return Ok(());
    }
    let obj = map_obj.as_object().ok_or_else(|| {
        anyhow!("'saturation' must be an object mapping channel name -> 0..=100 value")
    })?;
    for (k, v) in obj {
        if !v.as_f64().is_some() {
            bail!("saturation channel '{k}' has non-numeric value {v} (expected 0..=100)");
        }
    }
    Ok(())
}
