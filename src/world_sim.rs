use crate::models::{slugify, CharacterProjection, PlaceProjection};
use anyhow::{bail, Result};
use rand::rngs::StdRng;
use rand::{Rng, SeedableRng};
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, BinaryHeap};

// ============================================================================
// 1. Connected Geography, Spatial Info & Graph Travel Pathfinding
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct PlaceSpatialExt {
    pub place_id: String,
    #[serde(default)]
    pub coordinates: Option<[f64; 2]>,
    #[serde(default)]
    pub map_region: String,
    #[serde(default)]
    pub ownership: String,
    #[serde(default)]
    pub jurisdiction: String,
    #[serde(default)]
    pub population: Option<u64>,
    #[serde(default)]
    pub infrastructure: Vec<String>,
    #[serde(default)]
    pub services: Vec<String>,
    #[serde(default)]
    pub resource_deposits: Vec<String>,
    #[serde(default)]
    pub customs: Vec<String>,
    #[serde(default)]
    pub updated_at_world_time: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TravelRoute {
    #[serde(default)]
    pub id: String,
    pub from_place_id: String,
    pub to_place_id: String,
    #[serde(default = "default_true")]
    pub bidirectional: bool,
    #[serde(default = "default_distance_km")]
    pub distance_km: f64,
    #[serde(default = "default_terrain")]
    pub terrain: String,
    #[serde(default)]
    pub elevation_gain_m: i64,
    #[serde(default = "default_difficulty")]
    pub difficulty: i64,
    /// Weather sensitivity multiplier (0.5 sheltered road .. 2.0 exposed mountain ridge).
    #[serde(default = "default_one_f64")]
    pub weather_exposure: f64,
    #[serde(default)]
    pub seasonal_multipliers: BTreeMap<String, f64>,
    #[serde(default)]
    pub transport_modes: Vec<String>,
    #[serde(default)]
    pub hazards: Vec<String>,
    #[serde(default)]
    pub jurisdiction: String,
    #[serde(default)]
    pub patrol_presence: String,
    #[serde(default)]
    pub toll_cost: i64,
    #[serde(default = "default_currency")]
    pub toll_currency: String,
    /// "open" | "hazardous" | "blocked" | "destroyed"
    #[serde(default = "default_route_open")]
    pub status: String,
    /// True when distance_km was synthesized from prose travel_time rather than explicitly configured.
    #[serde(default)]
    pub distance_estimated: bool,
    /// Preserved canonical prose travel time (e.g. "Two days on foot") if synthesized from place routes.
    #[serde(default)]
    pub canonical_travel_time: String,
    #[serde(default)]
    pub notes: String,
    #[serde(default)]
    pub updated_at_world_time: String,
}

fn default_true() -> bool {
    true
}
fn default_distance_km() -> f64 {
    15.0
}
fn default_terrain() -> String {
    "road".to_string()
}
fn default_difficulty() -> i64 {
    10
}
fn default_one_f64() -> f64 {
    1.0
}
fn default_currency() -> String {
    "copper_cash".to_string()
}
fn default_route_open() -> String {
    "open".to_string()
}

impl TravelRoute {
    pub fn normalize(mut self) -> Result<Self> {
        self.from_place_id = slugify(&self.from_place_id);
        self.to_place_id = slugify(&self.to_place_id);
        if self.from_place_id == self.to_place_id {
            bail!("Travel route cannot connect a place to itself");
        }
        if self.id.trim().is_empty() {
            self.id = format!("{}-to-{}", self.from_place_id, self.to_place_id);
        } else {
            self.id = slugify(&self.id);
        }
        self.distance_km = self.distance_km.max(0.5);
        self.weather_exposure = self.weather_exposure.clamp(0.25, 3.0);
        self.status = self.status.trim().to_lowercase();
        if self.status.is_empty() {
            self.status = "open".to_string();
        }
        Ok(self)
    }

    pub fn is_passable(&self) -> bool {
        !matches!(self.status.as_str(), "blocked" | "destroyed" | "impassable")
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TravelLeg {
    pub route_id: String,
    pub from_place_id: String,
    pub to_place_id: String,
    pub distance_km: f64,
    pub terrain: String,
    pub status: String,
    pub estimated_hours: f64,
    pub toll_cost: i64,
    pub toll_currency: String,
    pub hazards: Vec<String>,
    pub jurisdiction: String,
    pub patrol_presence: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TravelPlan {
    pub from_place_id: String,
    pub to_place_id: String,
    pub viable: bool,
    pub transport_mode: String,
    pub forced_march: bool,
    pub season: String,
    pub weather: String,
    pub legs: Vec<TravelLeg>,
    pub total_distance_km: f64,
    pub total_travel_hours: f64,
    pub rest_stops_required: u32,
    pub total_elapsed_hours: f64,
    pub rations_required: i64,
    pub tolls_by_currency: BTreeMap<String, i64>,
    pub hazards: Vec<String>,
    pub rerouted_around: Vec<String>,
    pub encumbrance_notes: Vec<String>,
    pub injury_fatigue_notes: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

#[derive(Clone, PartialEq)]
struct PathNode {
    cost_hours: f64,
    place_id: String,
}

impl Eq for PathNode {}

impl Ord for PathNode {
    fn cmp(&self, other: &Self) -> Ordering {
        // Min-heap by cost_hours
        other
            .cost_hours
            .partial_cmp(&self.cost_hours)
            .unwrap_or(Ordering::Equal)
            .then_with(|| self.place_id.cmp(&other.place_id))
    }
}

impl PartialOrd for PathNode {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

pub fn base_speed_kmh(transport_mode: &str) -> f64 {
    match transport_mode.trim().to_lowercase().as_str() {
        "mount" | "horse" | "riding" => 8.0,
        "wheeled" | "carriage" | "coach" | "vehicle" => 7.0,
        "cart" | "wagon" | "caravan" => 4.5,
        "water" | "boat" | "riverboat" | "ship" => 7.0,
        "air" | "flying" | "sword-flight" | "airship" | "shuttle" => 35.0,
        "fast_transit" => 20.0,
        _ => 4.5, // foot
    }
}

pub fn effective_travel_speed_kmh(transport_mode: &str, custom_speed_kmh: Option<f64>) -> f64 {
    custom_speed_kmh
        .filter(|v| v.is_finite() && *v >= 0.5)
        .unwrap_or_else(|| base_speed_kmh(transport_mode))
}

/// Parses a map grid's `cell_scale_label` (e.g. "5 km", "100 m", "10 miles") into kilometers per cell.
/// Returns `None` for non-planetary scales (e.g. "1 AU", "1 parsec").
pub fn grid_cell_scale_km(cell_scale_label: &str) -> Option<f64> {
    let lower = cell_scale_label.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return None;
    }
    let mut num_buf = String::new();
    let mut seen_digit = false;
    for ch in lower.chars() {
        if ch.is_ascii_digit() || (ch == '.' && seen_digit) {
            num_buf.push(ch);
            seen_digit = true;
        } else if seen_digit {
            break;
        }
    }
    let val: f64 = num_buf.parse().ok()?;
    if val <= 0.0 {
        return None;
    }
    if lower.contains("km") || lower.contains("kilometer") || lower.contains("kilometre") {
        Some(val)
    } else if lower.contains("mile") || lower.ends_with(" mi") || lower.contains(" mi ") {
        Some(val * 1.60934)
    } else if lower.contains("league") {
        Some(val * 4.828)
    } else if lower.contains("li") && !lower.contains("mile") {
        Some(val * 0.5)
    } else if lower.contains("ft") || lower.contains("feet") || lower.contains("foot") {
        Some(val * 0.0003048)
    } else if lower.ends_with('m')
        || lower.contains(" m ")
        || lower.contains("meter")
        || lower.contains("metre")
    {
        Some(val / 1000.0)
    } else {
        None
    }
}

pub fn terrain_speed_factor(terrain: &str) -> f64 {
    let t = terrain.to_lowercase();
    if t.contains("imperial") || t.contains("paved") || t.contains("highway") {
        1.15
    } else if t.contains("road") || t.contains("plains") || t.contains("valley") {
        1.0
    } else if t.contains("hill") || t.contains("forest") || t.contains("trail") {
        0.75
    } else if t.contains("mountain")
        || t.contains("ridge")
        || t.contains("swamp")
        || t.contains("marsh")
    {
        0.55
    } else if t.contains("cliff") || t.contains("glacier") || t.contains("dense jungle") {
        0.4
    } else {
        0.85
    }
}

pub fn weather_speed_factor(weather: &str, exposure: f64) -> f64 {
    let w = weather.to_lowercase();
    let raw_penalty = if w.contains("blizzard") || w.contains("typhoon") || w.contains("tempest") {
        0.55
    } else if w.contains("storm")
        || w.contains("heavy rain")
        || w.contains("ice")
        || w.contains("snow")
    {
        0.35
    } else if w.contains("rain") || w.contains("fog") || w.contains("mud") || w.contains("wind") {
        0.15
    } else {
        0.0
    };
    (1.0 - (raw_penalty * exposure).min(0.75)).max(0.25)
}

/// Shortest-path Dijkstra over live `TravelRoute` graph.
/// When `ignore_closures == true`, computes the baseline intact-network shortest path (used to detect
/// detours and compute automatic economic route-disruption surcharges!).
#[allow(clippy::too_many_arguments)]
pub fn compute_shortest_route(
    routes: &[TravelRoute],
    from_id: &str,
    to_id: &str,
    transport_mode: &str,
    season: &str,
    weather: &str,
    speed_multiplier: f64,
    ignore_closures: bool,
) -> Option<(Vec<TravelLeg>, f64, f64)> {
    if from_id == to_id {
        return Some((vec![], 0.0, 0.0));
    }
    let mut adj: BTreeMap<String, Vec<(&TravelRoute, String)>> = BTreeMap::new();
    for r in routes {
        if !ignore_closures && !r.is_passable() {
            continue;
        }
        adj.entry(r.from_place_id.clone())
            .or_default()
            .push((r, r.to_place_id.clone()));
        if r.bidirectional {
            adj.entry(r.to_place_id.clone())
                .or_default()
                .push((r, r.from_place_id.clone()));
        }
    }

    let base_spd = base_speed_kmh(transport_mode) * speed_multiplier.clamp(0.25, 2.0);
    let mut dist: BTreeMap<String, f64> = BTreeMap::new();
    let mut prev: BTreeMap<String, (String, TravelLeg)> = BTreeMap::new();
    let mut heap = BinaryHeap::new();

    dist.insert(from_id.to_string(), 0.0);
    heap.push(PathNode {
        cost_hours: 0.0,
        place_id: from_id.to_string(),
    });

    while let Some(PathNode {
        cost_hours,
        place_id,
    }) = heap.pop()
    {
        if place_id == to_id {
            break;
        }
        if let Some(&best) = dist.get(&place_id) {
            if cost_hours > best + 1e-6 {
                continue;
            }
        }
        if let Some(edges) = adj.get(&place_id) {
            for (route, next_id) in edges {
                let terr_f = terrain_speed_factor(&route.terrain);
                let w_f = weather_speed_factor(weather, route.weather_exposure);
                let seas_f = route
                    .seasonal_multipliers
                    .iter()
                    .find(|(k, _)| k.eq_ignore_ascii_case(season))
                    .map(|(_, v)| (*v).clamp(0.25, 2.0))
                    .unwrap_or(1.0);
                let hazard_f = if route.status == "hazardous" {
                    0.8
                } else {
                    1.0
                };
                let elev_extra_hours = (route.elevation_gain_m.max(0) as f64) / 600.0;
                let eff_spd = (base_spd * terr_f * w_f * seas_f * hazard_f).max(0.5);
                let eff_km = if route.distance_km > 0.0 {
                    route.distance_km
                } else {
                    // Unconfigured synthesized route: use nominal 10 km fallback for graph ordering only
                    10.0
                };
                let leg_hours = ((eff_km / eff_spd) + elev_extra_hours).max(0.25);
                let next_cost = cost_hours + leg_hours;

                let is_better = dist.get(next_id).map(|&c| next_cost < c).unwrap_or(true);
                if is_better {
                    dist.insert(next_id.clone(), next_cost);
                    prev.insert(
                        next_id.clone(),
                        (
                            place_id.clone(),
                            TravelLeg {
                                route_id: route.id.clone(),
                                from_place_id: place_id.clone(),
                                to_place_id: next_id.clone(),
                                distance_km: route.distance_km,
                                terrain: route.terrain.clone(),
                                status: route.status.clone(),
                                estimated_hours: (leg_hours * 10.0).round() / 10.0,
                                toll_cost: route.toll_cost,
                                toll_currency: route.toll_currency.clone(),
                                hazards: route.hazards.clone(),
                                jurisdiction: route.jurisdiction.clone(),
                                patrol_presence: route.patrol_presence.clone(),
                            },
                        ),
                    );
                    heap.push(PathNode {
                        cost_hours: next_cost,
                        place_id: next_id.clone(),
                    });
                }
            }
        }
    }

    if !prev.contains_key(to_id) {
        return None;
    }

    let mut legs = Vec::new();
    let mut cur = to_id.to_string();
    while cur != from_id {
        let (p, leg) = prev.remove(&cur)?;
        legs.push(leg);
        cur = p;
    }
    legs.reverse();
    let total_km: f64 = legs.iter().map(|l| l.distance_km).sum();
    let total_hours: f64 = legs.iter().map(|l| l.estimated_hours).sum();
    Some((
        legs,
        (total_km * 10.0).round() / 10.0,
        (total_hours * 10.0).round() / 10.0,
    ))
}

// ============================================================================
// 2. Economy: Encumbrance, Atomic Multi-Currency, Contracts & Dynamic Markets
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ItemEconomics {
    #[serde(alias = "item_name", alias = "name")]
    pub item_key: String,
    #[serde(default)]
    pub weight_kg: f64,
    #[serde(default, alias = "bulk")]
    pub volume_liters: f64,
    #[serde(default, alias = "base_price", alias = "price")]
    pub unit_value: i64,
    #[serde(default = "default_currency")]
    pub currency: String,
    #[serde(default = "default_true")]
    pub stackable: bool,
    #[serde(default = "default_quality")]
    pub quality: String,
    #[serde(default)]
    pub requirements: String,
}

fn default_quality() -> String {
    "standard".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EncumbranceReport {
    pub character_id: String,
    pub total_weight_kg: f64,
    #[serde(default)]
    pub stored_weight_kg: f64,
    pub carry_capacity_kg: f64,
    pub ratio: f64,
    /// "light" | "moderate" | "heavy" | "overloaded"
    pub load_tier: String,
    pub travel_speed_multiplier: f64,
    pub physical_check_penalty: i64,
    pub item_weights: Vec<(String, f64)>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stored_item_weights: Vec<(String, f64)>,
}

fn has_word(hay: &str, kw: &str) -> bool {
    let hb = hay.as_bytes();
    let kb = kw.as_bytes();
    if kb.is_empty() || kb.len() > hb.len() {
        return false;
    }
    let mut start = 0usize;
    while let Some(rel) = hay[start..].find(kw) {
        let idx = start + rel;
        let left_ok = idx == 0 || !hb[idx - 1].is_ascii_alphanumeric();
        let right_idx = idx + kb.len();
        let right_ok = right_idx >= hb.len() || !hb[right_idx].is_ascii_alphanumeric();
        if left_ok && right_ok {
            return true;
        }
        start = idx + 1;
    }
    false
}

/// Returns true when an unequipped item is marked as stored/stashed (e.g. left at an inn, camp, chest, or vault)
/// so it is excluded from active carried encumbrance while remaining tracked under `stored_weight_kg`.
pub fn is_item_stored(it: &crate::models::Item) -> bool {
    if it.equipped {
        return false;
    }
    if it.tags.iter().any(|t| {
        matches!(
            t.trim().to_ascii_lowercase().as_str(),
            "stored"
                | "stashed"
                | "lodging"
                | "camp-storage"
                | "chest"
                | "vault"
                | "bank"
                | "baggage"
        )
    }) {
        return true;
    }
    let nl = it.description.to_ascii_lowercase();
    nl.contains("[stored]")
        || nl.contains("[stashed]")
        || nl.contains("stored at")
        || nl.contains("stashed at")
        || nl.contains("left at")
}

/// Parses an explicit weight/volume stated in an item's description (e.g. `"6 kg dried meat"`,
/// `"500 g salt"`, `"1.5 kg dried vegetables"`, `"500 ml cooking oil"`, `"approximately 2.2 kg"`).
/// When `quantity > 1` and the description does NOT say `"each"` / `"per"`, divides the total stated
/// weight by `quantity` so `unit_weight * quantity` reproduces the exact stated stack weight.
pub fn parse_explicit_weight_from_description(desc: &str, quantity: i64) -> Option<f64> {
    let lower = desc.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    let per_unit_hint = lower.contains("each") || lower.contains("per ");
    while i < len {
        if bytes[i].is_ascii_digit() {
            // Skip numbers attached to preceding letters (e.g. "m2")
            if i > 0 && bytes[i - 1].is_ascii_alphanumeric() {
                i += 1;
                continue;
            }
            let num_start = i;
            let mut seen_dot = false;
            while i < len && (bytes[i].is_ascii_digit() || (bytes[i] == b'.' && !seen_dot)) {
                if bytes[i] == b'.' {
                    seen_dot = true;
                }
                i += 1;
            }
            let val: f64 = match lower[num_start..i].parse::<f64>() {
                Ok(v) if v > 0.0 && v.is_finite() => v,
                _ => continue,
            };
            let mut u = i;
            while u < len && bytes[u].is_ascii_whitespace() {
                u += 1;
            }
            let u_start = u;
            while u < len && bytes[u].is_ascii_alphabetic() {
                u += 1;
            }
            let unit = &lower[u_start..u];
            let kg_opt = match unit {
                "kg" | "kgs" | "kilogram" | "kilograms" | "kilo" | "kilos" => Some(val),
                "g" | "gm" | "gms" | "gram" | "grams" => Some(val / 1000.0),
                "mg" => Some(val / 1_000_000.0),
                "lb" | "lbs" | "pound" | "pounds" => Some(val * 0.453592),
                "oz" | "ounce" | "ounces" => Some(val * 0.0283495),
                "jin" | "catty" | "catties" => Some(val * 0.5),
                "liang" => Some(val * 0.05),
                "ml" | "milliliter" | "milliliters" | "millilitre" | "millilitres" => {
                    Some(val / 1000.0)
                }
                "l" | "liter" | "liters" | "litre" | "litres" => Some(val),
                _ => None,
            };
            if let Some(total_kg) = kg_opt {
                let qty = quantity.max(1) as f64;
                let unit_kg = if qty > 1.0 && !per_unit_hint {
                    total_kg / qty
                } else {
                    total_kg
                };
                return Some((unit_kg * 1000.0).round() / 1000.0);
            }
        } else {
            i += 1;
        }
    }
    None
}

/// Word-boundary heuristic fallback item weight (in kg) when an item does not have an explicit `ItemEconomics` entry.
/// Honors any explicit weight/volume stated in `it.description` first, then checks light/ammo/cordage/consumable
/// tiers before heavy weapon/armor/ore tiers so tagged items like `Hunting Arrows` or `Tailored Workwear Set` are never misweighed.
#[allow(clippy::if_same_then_else)]
pub fn estimate_item_weight_kg(it: &crate::models::Item) -> f64 {
    if let Some(explicit_kg) = parse_explicit_weight_from_description(&it.description, it.quantity)
    {
        return explicit_kg;
    }
    let mut hay = it.name.to_ascii_lowercase();
    if let Some(ref sl) = it.slot {
        hay.push(' ');
        hay.push_str(&sl.to_ascii_lowercase());
    }
    for t in &it.tags {
        hay.push(' ');
        hay.push_str(&t.to_ascii_lowercase());
    }
    let any = |words: &[&str]| words.iter().any(|w| has_word(&hay, w));

    // 1. Ammunition & projectiles (must precede weapon/bow checks!)
    if any(&[
        "arrow",
        "arrows",
        "bolt",
        "bolts",
        "dart",
        "darts",
        "bullet",
        "bullets",
        "quarrel",
        "quarrels",
        "ammo",
        "ammunition",
        "sling stone",
        "sling stones",
    ]) {
        0.04
    }
    // 2. Cordage, strings, papers, coins & tiny trinkets (must precede bow/gear checks!)
    else if any(&[
        "bowstring",
        "cordage",
        "twine",
        "string",
        "thread",
        "ribbon",
        "coin",
        "cash",
        "tael",
        "scroll",
        "letter",
        "slip",
        "vouch",
        "ring",
        "pill",
        "pills",
        "needle",
        "needles",
        "talisman",
        "talismans",
        "stamp",
        "key",
        "keys",
        "feather",
    ]) {
        0.05
    }
    // 3. Small medical/herbal salves, sachets, powders, bandages, spices & tea
    else if any(&[
        "sachet",
        "salve",
        "ointment",
        "paste",
        "powder",
        "bandage",
        "bandages",
        "spice",
        "spices",
        "seasoning",
        "tea",
        "ginger",
        "mushroom",
        "mushrooms",
        "herb",
        "herbs",
        "packet",
        "vial",
        "potion",
        "medicine",
        "rehydration",
        "salt",
        "dried vegetables",
        "incense",
    ]) {
        0.10
    }
    // 4. Individual buns, cakes, dried rations & roasted beans
    else if any(&[
        "bun",
        "buns",
        "cake",
        "cakes",
        "biscuit",
        "biscuits",
        "jerky",
        "dried meat",
        "roasted beans",
        "bread",
        "fruit",
    ]) {
        0.15
    }
    // 5. Small containers, grain bags, splints, gloves, knives, books & small gear
    else if any(&[
        "cooking oil",
        "oil",
        "flask",
        "canteen",
        "grain",
        "grains",
        "rice",
        "flour",
        "splint",
        "splinting",
        "gloves",
        "belt",
        "pouch",
        "leg-wraps",
        "thin cord",
        "knife",
        "dagger",
        "flint",
        "jade disk",
        "book",
        "handbook",
        "manual",
    ]) {
        0.35
    }
    // 6. Heavy armor & anvils
    else if any(&["plate armor", "full plate", "heavy armor", "anvil"]) {
        18.0
    }
    // 7. Medium armor & timber
    else if any(&["chainmail", "scale mail", "medium armor", "timber", "beam"]) {
        10.0
    }
    // 8. Heavy weapons, ingots & raw ore (word-bounded so "tailored" NEVER matches "ore"!)
    else if any(&[
        "greatsword",
        "halberd",
        "maul",
        "heavy weapon",
        "ingot",
        "ore",
    ]) {
        4.5
    }
    // 9. Light armor, shields & full craft tool kits
    else if any(&[
        "leather armor",
        "brigandine",
        "shield",
        "tool kit",
        "tool roll",
        "carpenter",
    ]) {
        3.5
    }
    // 10. Heavy cookware (iron pots, cauldrons, kettles)
    else if any(&[
        "iron pot",
        "cooking pot",
        "cauldron",
        "kettle",
        "skillet",
        "wok",
    ]) {
        2.2
    }
    // 11. Full outfits, heavy outerwear, boots & bedding
    else if any(&[
        "clothing set",
        "workwear set",
        "tailored attire",
        "attire",
        "outfit",
        "garment set",
        "uniform",
        "cloak",
        "boots",
        "bedroll",
        "blanket",
    ]) {
        1.4
    }
    // 12. Standard weapons & handheld tools
    else if any(&[
        "sword", "saber", "axe", "hatchet", "spear", "bow", "longbow", "shortbow", "crossbow",
        "rifle", "hammer", "saw", "weapon",
    ]) {
        1.4
    }
    // 13. Individual garments
    else if any(&[
        "jacket", "coat", "robe", "tunic", "trousers", "pants", "clothing", "apparel", "skirt",
        "dress", "shirt", "shoes",
    ]) {
        0.8
    } else {
        0.5
    }
}

pub fn compute_encumbrance(
    proj: &CharacterProjection,
    econ_map: &BTreeMap<String, ItemEconomics>,
) -> EncumbranceReport {
    // Derive base carry capacity from Strength/Body/Physique stat if present:
    // formula = max(15.0, 20.0 + str_stat * 2.5) -> default 45.0 kg at baseline stat 10.
    let str_stat = proj
        .current
        .stats
        .iter()
        .find(|(k, _)| {
            let kl = k.to_lowercase();
            kl.contains("str") || kl.contains("body") || kl.contains("phys") || kl.contains("might")
        })
        .map(|(_, v)| *v)
        .unwrap_or(10);
    let capacity_kg = (20.0 + (str_stat.max(1) as f64) * 2.5).max(15.0);

    let mut total = 0.0f64;
    let mut stored_total = 0.0f64;
    let mut breakdown = Vec::new();
    let mut stored_breakdown = Vec::new();
    for it in &proj.current.equipment {
        let key = slugify(&it.name);
        let unit_w = econ_map
            .get(&key)
            .map(|e| e.weight_kg)
            .unwrap_or_else(|| estimate_item_weight_kg(it));
        let w = (unit_w * it.quantity.max(1) as f64 * 100.0).round() / 100.0;
        if is_item_stored(it) {
            stored_total += w;
            stored_breakdown.push((format!("{} x{}", it.name, it.quantity), w));
        } else {
            total += w;
            breakdown.push((format!("{} x{}", it.name, it.quantity), w));
        }
    }
    total = (total * 100.0).round() / 100.0;
    stored_total = (stored_total * 100.0).round() / 100.0;
    let ratio = ((total / capacity_kg) * 100.0).round() / 100.0;
    let (tier, spd, pen) = if ratio <= 0.5 {
        ("light", 1.0, 0)
    } else if ratio <= 0.85 {
        ("moderate", 0.9, -1)
    } else if ratio <= 1.15 {
        ("heavy", 0.7, -2)
    } else {
        ("overloaded", 0.4, -4)
    };
    EncumbranceReport {
        character_id: proj.baseline.id.clone(),
        total_weight_kg: total,
        stored_weight_kg: stored_total,
        carry_capacity_kg: capacity_kg,
        ratio,
        load_tier: tier.to_string(),
        travel_speed_multiplier: spd,
        physical_check_penalty: pen,
        item_weights: breakdown,
        stored_item_weights: stored_breakdown,
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MarketCommodity {
    pub name: String,
    #[serde(default)]
    pub category: String,
    pub base_price: i64,
    #[serde(default = "default_currency")]
    pub currency: String,
    /// Current local stock (units)
    #[serde(default = "default_supply")]
    pub supply: i64,
    /// Local baseline demand (units)
    #[serde(default = "default_supply")]
    pub demand: i64,
    #[serde(default)]
    pub daily_production: i64,
    #[serde(default)]
    pub daily_consumption: i64,
    /// External place IDs supplying this commodity (used for live broken-route ripple!).
    #[serde(default)]
    pub imported_from: Vec<String>,
    #[serde(default)]
    pub seasonal_multipliers: BTreeMap<String, f64>,
    #[serde(default)]
    pub monopoly_surcharge_pct: i64,
}

fn default_supply() -> i64 {
    100
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SettlementMarket {
    pub place_id: String,
    pub name: String,
    #[serde(default)]
    pub political_modifier_pct: i64,
    #[serde(default)]
    pub tax_rate_pct: i64,
    #[serde(default)]
    pub supply_origins: Vec<String>,
    #[serde(default)]
    pub commodities: Vec<MarketCommodity>,
    #[serde(default)]
    pub notes: String,
    #[serde(default)]
    pub updated_at_world_time: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ComputedCommodityPrice {
    pub name: String,
    pub category: String,
    pub currency: String,
    pub base_price: i64,
    pub live_price: i64,
    pub supply: i64,
    pub demand: i64,
    pub supply_demand_multiplier: f64,
    pub seasonal_multiplier: f64,
    pub route_disruption_multiplier: f64,
    pub disrupted_routes: Vec<String>,
    pub tax_and_political_pct: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MarketPriceReport {
    pub place_id: String,
    pub market_name: String,
    pub season: String,
    pub weather: String,
    pub commodities: Vec<ComputedCommodityPrice>,
    pub disrupted_supply_lines: Vec<String>,
}

/// Computes live dynamic market prices, automatically reflecting supply/demand, season,
/// taxes/monopolies, AND live broken/destroyed bridges or blocked trade routes!
pub fn evaluate_market_prices(
    market: &SettlementMarket,
    routes: &[TravelRoute],
    season: &str,
    weather: &str,
) -> MarketPriceReport {
    let mut all_disrupted = BTreeSet::new();
    let mut prices = Vec::new();

    for c in &market.commodities {
        let sd_ratio = (c.demand.max(1) as f64) / (c.supply.max(1) as f64);
        let sd_mult = sd_ratio.powf(0.55).clamp(0.55, 2.50);
        let seas_mult = c
            .seasonal_multipliers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(season))
            .map(|(_, v)| (*v).clamp(0.5, 3.0))
            .unwrap_or(1.0);

        // Compute live route-disruption surcharge from imported_from (or market.supply_origins)
        let origins: &[String] = if !c.imported_from.is_empty() {
            &c.imported_from
        } else {
            &market.supply_origins
        };
        let mut route_mult = 1.0f64;
        let mut disrupted = Vec::new();
        if !origins.is_empty() {
            let mut sum_mult = 0.0f64;
            for orig in origins {
                let baseline = compute_shortest_route(
                    routes,
                    orig,
                    &market.place_id,
                    "cart",
                    season,
                    "Clear",
                    1.0,
                    true,
                );
                let live = compute_shortest_route(
                    routes,
                    orig,
                    &market.place_id,
                    "cart",
                    season,
                    weather,
                    1.0,
                    false,
                );
                match (baseline, live) {
                    (Some((base_legs, base_km, _)), Some((_, live_km, _))) => {
                        if live_km > base_km + 0.5 {
                            let ratio = (live_km / base_km.max(1.0)).clamp(1.0, 3.0);
                            let surcharge = 1.0 + (ratio - 1.0) * 0.65;
                            sum_mult += surcharge;
                            let broken: Vec<String> = base_legs
                                .iter()
                                .filter(|l| !matches!(l.status.as_str(), "open" | "hazardous"))
                                .map(|l| format!("{} ({})", l.route_id, l.status))
                                .collect();
                            let msg = format!(
                                "Supply line from '{orig}' detoured ({base_km:.1}km -> {live_km:.1}km; disrupted: {})",
                                if broken.is_empty() {
                                    "closure".to_string()
                                } else {
                                    broken.join(", ")
                                }
                            );
                            disrupted.push(msg.clone());
                            all_disrupted.insert(msg);
                        } else {
                            sum_mult += 1.0;
                        }
                    }
                    (Some((base_legs, _, _)), None) => {
                        // Completely cut off!
                        sum_mult += 1.75;
                        let broken: Vec<String> = base_legs
                            .iter()
                            .filter(|l| !matches!(l.status.as_str(), "open" | "hazardous"))
                            .map(|l| format!("{} ({})", l.route_id, l.status))
                            .collect();
                        let msg = format!(
                            "Supply line from '{orig}' CUT OFF (no passable route; blocked: {})",
                            broken.join(", ")
                        );
                        disrupted.push(msg.clone());
                        all_disrupted.insert(msg);
                    }
                    _ => {
                        sum_mult += 1.0;
                    }
                }
            }
            route_mult = (sum_mult / origins.len() as f64).clamp(1.0, 3.0);
        }

        let extra_pct =
            market.political_modifier_pct + market.tax_rate_pct + c.monopoly_surcharge_pct;
        let extra_mult = (1.0 + (extra_pct as f64 / 100.0)).max(0.25);
        let live_price = ((c.base_price as f64) * sd_mult * seas_mult * route_mult * extra_mult)
            .round()
            .max(1.0) as i64;

        prices.push(ComputedCommodityPrice {
            name: c.name.clone(),
            category: c.category.clone(),
            currency: c.currency.clone(),
            base_price: c.base_price,
            live_price,
            supply: c.supply,
            demand: c.demand,
            supply_demand_multiplier: (sd_mult * 100.0).round() / 100.0,
            seasonal_multiplier: (seas_mult * 100.0).round() / 100.0,
            route_disruption_multiplier: (route_mult * 100.0).round() / 100.0,
            disrupted_routes: disrupted,
            tax_and_political_pct: extra_pct,
        });
    }

    MarketPriceReport {
        place_id: market.place_id.clone(),
        market_name: market.name.clone(),
        season: season.to_string(),
        weather: weather.to_string(),
        commodities: prices,
        disrupted_supply_lines: all_disrupted.into_iter().collect(),
    }
}

// ============================================================================
// 3. Law, Jurisdictions, Crime & Reputation
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JurisdictionRecord {
    #[serde(default)]
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub controlling_faction_id: Option<String>,
    #[serde(default)]
    pub place_ids: Vec<String>,
    #[serde(default)]
    pub laws: Vec<String>,
    #[serde(default)]
    pub tax_rate_pct: i64,
    #[serde(default)]
    pub enforcement_strength: String,
    #[serde(default)]
    pub notes: String,
    #[serde(default)]
    pub updated_at_world_time: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CrimeRecord {
    #[serde(default)]
    pub id: String,
    pub jurisdiction_id: String,
    pub suspect_id: String,
    pub offense: String,
    #[serde(default = "default_crime_severity")]
    pub severity: String,
    /// "reported" | "investigating" | "warrant_issued" | "captured" | "resolved" | "pardoned"
    #[serde(default = "default_warrant_status")]
    pub warrant_status: String,
    #[serde(default)]
    pub bounty: i64,
    #[serde(default = "default_currency")]
    pub bounty_currency: String,
    #[serde(default)]
    pub witnesses: Vec<String>,
    #[serde(default)]
    pub source_event_id: Option<i64>,
    #[serde(default)]
    pub notes: String,
    #[serde(default)]
    pub recorded_at_world_time: String,
}

fn default_crime_severity() -> String {
    "moderate".to_string()
}
fn default_warrant_status() -> String {
    "reported".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ObligationRecord {
    #[serde(default)]
    pub id: String,
    /// Entity who holds the favor, debt, oath, or leverage.
    pub creditor_id: String,
    /// Entity who owes the favor, debt, oath, or is under leverage.
    pub debtor_id: String,
    /// "favor" | "debt" | "oath" | "leverage" | "blackmail" | "sect_duty"
    #[serde(default = "default_obligation_kind")]
    pub kind: String,
    /// Importance/weight (1..=100).
    #[serde(default = "default_obligation_weight")]
    pub weight: i64,
    pub summary: String,
    /// "public" | "gm_secret"
    #[serde(default = "default_obligation_visibility")]
    pub visibility: String,
    /// "open" | "fulfilled" | "broken" | "forgiven"
    #[serde(default = "default_obligation_status")]
    pub status: String,
    /// Optional deadline in world-clock total hours (triggers OBLIGATION_OVERDUE signal in advance_world).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub due_world_hours: Option<u64>,
    #[serde(default)]
    pub notes: String,
    #[serde(default)]
    pub created_at_world_time: String,
    #[serde(default)]
    pub updated_at_world_time: String,
}

fn default_obligation_kind() -> String {
    "favor".to_string()
}
fn default_obligation_weight() -> i64 {
    30
}
fn default_obligation_visibility() -> String {
    "public".to_string()
}
fn default_obligation_status() -> String {
    "open".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReputationStanding {
    pub entity_id: String,
    pub target_group_id: String,
    pub score: i64,
    pub tier: String,
    #[serde(default)]
    pub notes: String,
    #[serde(default)]
    pub updated_at_world_time: String,
}

pub fn reputation_tier_label(score: i64) -> &'static str {
    match score {
        i64::MIN..=-60 => "Despised",
        -59..=-25 => "Hostile",
        -24..=-10 => "Distrusted",
        -9..=9 => "Neutral",
        10..=29 => "Friendly",
        30..=59 => "Respected",
        60..=84 => "Honored",
        _ => "Revered",
    }
}

// ============================================================================
// 4. Phase 4: Persistent Injuries/Recovery, Crafting & Markov Weather
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InjuryRecord {
    pub id: String,
    pub character_id: String,
    pub name: String,
    /// "minor" | "moderate" | "severe" | "critical"
    #[serde(default = "default_injury_severity")]
    pub severity: String,
    #[serde(default)]
    pub body_location: String,
    #[serde(default)]
    pub complications: Vec<String>,
    #[serde(default)]
    pub treated: bool,
    pub recovery_days_total: i64,
    pub recovery_days_remaining: i64,
    /// "active" | "healing" | "healed"
    #[serde(default = "default_injury_status")]
    pub status: String,
    #[serde(default)]
    pub source_event_id: Option<i64>,
    #[serde(default)]
    pub notes: String,
    #[serde(default)]
    pub inflicted_at_world_time: String,
    #[serde(default)]
    pub updated_at_world_time: String,
}

fn default_injury_severity() -> String {
    "moderate".to_string()
}

fn default_injury_status() -> String {
    "active".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CraftingProject {
    #[serde(default)]
    pub id: String,
    pub crafter_id: String,
    pub item_name: String,
    #[serde(default = "default_craft_type")]
    pub item_type: String,
    #[serde(default)]
    pub materials_used: Vec<String>,
    #[serde(default)]
    pub skill_name: String,
    #[serde(default = "default_difficulty")]
    pub difficulty: i64,
    pub required_hours: u64,
    #[serde(default)]
    pub hours_completed: u64,
    /// "in_progress" | "completed" | "failed"
    #[serde(default = "default_craft_status")]
    pub status: String,
    #[serde(default)]
    pub quality: String,
    #[serde(default)]
    pub properties_and_effects: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub started_at_world_time: String,
}

fn default_craft_type() -> String {
    "gear".to_string()
}
fn default_craft_status() -> String {
    "in_progress".to_string()
}

/// Deterministic seasonal Markov weather generator respecting climate & current season.
pub fn generate_seasonal_weather(
    season: &str,
    climate: &str,
    current_weather: &str,
    seed: u64,
) -> String {
    let mut rng = StdRng::seed_from_u64(seed);
    let s = season.to_lowercase();
    let c = climate.to_lowercase();

    // 30% weather persistence so transitions feel natural
    if !current_weather.trim().is_empty() && rng.gen_range(0..100) < 30 {
        return current_weather.to_string();
    }

    let pool: &[(&str, u32)] = if c.contains("desert") || c.contains("arid") {
        &[
            ("Dry Heat", 45),
            ("Clear & Arid", 30),
            ("Dusty Wind", 15),
            ("Sandstorm", 10),
        ]
    } else if s.contains("winter") {
        &[
            ("Freezing Clear", 25),
            ("Overcast & Cold", 25),
            ("Light Snow", 25),
            ("Icy Wind", 15),
            ("Blizzard", 10),
        ]
    } else if s.contains("spring") {
        &[
            ("Mild & Clear", 30),
            ("Morning Mist", 25),
            ("Light Rain", 25),
            ("Heavy Rain", 15),
            ("Spring Storm", 5),
        ]
    } else if s.contains("summer") {
        &[
            ("Warm & Clear", 35),
            ("Humid & Overcast", 25),
            ("Afternoon Rain", 20),
            ("Summer Storm", 15),
            ("Scorching Heat", 5),
        ]
    } else {
        // Autumn / default
        &[
            ("Crisp & Clear", 30),
            ("Cool Wind", 25),
            ("Overcast", 20),
            ("Cold Rain", 15),
            ("Thick Fog", 10),
        ]
    };

    let total: u32 = pool.iter().map(|(_, w)| *w).sum();
    let mut roll = rng.gen_range(1..=total);
    for (label, w) in pool {
        if roll <= *w {
            return (*label).to_string();
        }
        roll -= *w;
    }
    "Clear".to_string()
}

/// Checks if a character has any injury/fatigue conditions affecting overland travel speed.
pub fn travel_injury_factor(proj: &CharacterProjection) -> (f64, Vec<String>) {
    let mut factor = 1.0f64;
    let mut notes = Vec::new();
    for c in &proj.current.conditions {
        let kl = c.kind.to_lowercase();
        let sl = c.severity.to_lowercase();
        if matches!(
            kl.as_str(),
            "injury" | "wound" | "fatigue" | "exhaustion" | "poison"
        ) {
            let pen = match sl.as_str() {
                "critical" => 0.45,
                "severe" => 0.30,
                "moderate" => 0.15,
                _ => 0.08,
            };
            factor *= 1.0 - pen;
            notes.push(format!(
                "{}: {} ({})",
                proj.baseline.name, c.name, c.severity
            ));
        }
    }
    (factor.clamp(0.35, 1.0), notes)
}

/// Helper to build fallback TravelRoutes from legacy `PlaceCurrent.routes` when explicit routes aren't added yet.
/// Parses both numeric and English-word travel durations ("Two days on foot", "1-2 days", "30 km") and
/// explicitly marks synthesized/unconfigured distances with `distance_estimated = true` instead of silently faking 18 km!
pub fn synthesize_routes_from_places(
    places: &BTreeMap<String, PlaceProjection>,
) -> Vec<TravelRoute> {
    let mut out = Vec::new();
    for (pid, pp) in places {
        for r in &pp.current.routes {
            let parsed_km = parse_distance_or_hours_km(&r.travel_time, &r.notes);
            let (km, estimated) = match parsed_km {
                Some((val, est)) => (val.max(0.5), est),
                None => (0.0, true), // Never silently invent 18 km!
            };
            out.push(TravelRoute {
                id: format!("{pid}-to-{}", slugify(&r.destination_id)),
                from_place_id: pid.clone(),
                to_place_id: slugify(&r.destination_id),
                bidirectional: false,
                distance_km: km,
                terrain: if r.terrain_difficulty.is_empty() {
                    pp.baseline.terrain.clone()
                } else {
                    r.terrain_difficulty.clone()
                },
                elevation_gain_m: 0,
                difficulty: 10,
                weather_exposure: 1.0,
                seasonal_multipliers: BTreeMap::new(),
                transport_modes: vec!["foot".to_string(), "mount".to_string(), "cart".to_string()],
                hazards: vec![],
                jurisdiction: String::new(),
                patrol_presence: String::new(),
                toll_cost: 0,
                toll_currency: "copper_cash".to_string(),
                status: r.status.to_lowercase(),
                distance_estimated: estimated,
                canonical_travel_time: r.travel_time.clone(),
                notes: r.notes.clone(),
                updated_at_world_time: String::new(),
            });
        }
    }
    out
}

/// Extracts distance in km from prose travel time/notes (returns `Some((km, is_estimated))` or `None`).
pub fn parse_distance_or_hours_km(travel_time: &str, notes: &str) -> Option<(f64, bool)> {
    let combined = format!("{travel_time} {notes}").to_lowercase();
    if combined.trim().is_empty() {
        return None;
    }

    // 1. Check for explicit distance units (km / li / miles)
    if let Some(val) = extract_number_before_unit(&combined, &["km", "kilometer", "kilometre"]) {
        return Some((val, false));
    }
    if let Some(val) = extract_number_before_unit(&combined, &["mile", "miles", "mi"]) {
        return Some(((val * 1.609 * 10.0).round() / 10.0, false));
    }
    if let Some(val) = extract_number_before_unit(&combined, &["li"]) {
        return Some(((val * 0.5 * 10.0).round() / 10.0, false));
    }

    // 2. Parse duration (days, weeks, hours, minutes) including English number words & ranges!
    let hours = parse_hours_hint(travel_time).or_else(|| parse_hours_hint(notes))?;
    // 1 standard walking hour ≈ 4.5 km (8 walking hours/day = 36 km/day)
    Some((((hours * 4.5) * 10.0).round() / 10.0, true))
}

fn extract_number_before_unit(text: &str, units: &[&str]) -> Option<f64> {
    let bytes = text.as_bytes();
    for unit in units {
        let ulen = unit.len();
        if ulen == 0 {
            continue;
        }
        let mut search_from = 0usize;
        while let Some(rel) = text[search_from..].find(unit) {
            let pos = search_from + rel;
            let end = pos + ulen;
            search_from = pos + 1;

            // Enforce ASCII word boundaries around the unit so e.g. "mi" never matches
            // "minutes" / "min" / "middle" and "li" never matches "militia" / "split".
            let prev_is_alpha = pos > 0 && bytes[pos - 1].is_ascii_alphabetic();
            let next_is_alpha = end < bytes.len() && bytes[end].is_ascii_alphabetic();
            if prev_is_alpha || next_is_alpha {
                continue;
            }

            let prefix = text[..pos].trim_end();
            if let Some(tok) = prefix
                .split(|c: char| !c.is_ascii_alphanumeric() && c != '.' && c != '-')
                .rfind(|s| !s.is_empty())
            {
                if let Some(n) = parse_word_or_number(tok) {
                    return Some(n);
                }
            }
        }
    }
    None
}

pub fn parse_hours_hint(s: &str) -> Option<f64> {
    let lower = s.to_lowercase();
    let cleaned: String = lower
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' || c == '-' {
                c
            } else {
                ' '
            }
        })
        .collect();
    let tokens: Vec<&str> = cleaned.split_whitespace().collect();
    if tokens.is_empty() {
        return None;
    }

    // Detect unit multiplier (hours per unit)
    let unit_hours = if lower.contains("fortnight") {
        14.0 * 8.0
    } else if lower.contains("week") {
        7.0 * 8.0
    } else if lower.contains("day") {
        8.0 // 8 marching hours per travel day
    } else if lower.contains("hour") || lower.contains("hr") {
        1.0
    } else if lower.contains("min") {
        1.0 / 60.0
    } else {
        return None;
    };

    // Collect numeric/word quantities (handling ranges like "1-2 days" or "two to three days")
    let mut nums = Vec::new();
    for tok in &tokens {
        if let Some((a, b)) = tok.split_once('-') {
            if let (Some(na), Some(nb)) = (parse_word_or_number(a), parse_word_or_number(b)) {
                nums.push((na + nb) / 2.0);
                continue;
            }
        }
        if let Some(n) = parse_word_or_number(tok) {
            nums.push(n);
        }
    }

    let qty = if nums.is_empty() {
        // Phrases like "half a day", "a day", "an hour", "several days"
        if lower.contains("half") {
            0.5
        } else if lower.contains("several") || lower.contains("few") {
            3.0
        } else if lower.contains("couple") {
            2.0
        } else {
            1.0
        }
    } else if nums.len() >= 2 && (lower.contains(" to ") || lower.contains(" or ")) {
        (nums[0] + nums[1]) / 2.0
    } else {
        nums[0]
    };

    Some(qty * unit_hours)
}

fn parse_word_or_number(tok: &str) -> Option<f64> {
    if let Ok(n) = tok.parse::<f64>() {
        return Some(n);
    }
    match tok {
        "half" => Some(0.5),
        "quarter" => Some(0.25),
        "one" | "single" => Some(1.0),
        "two" | "couple" => Some(2.0),
        "three" | "few" => Some(3.0),
        "four" => Some(4.0),
        "five" => Some(5.0),
        "six" => Some(6.0),
        "seven" => Some(7.0),
        "eight" => Some(8.0),
        "nine" => Some(9.0),
        "ten" => Some(10.0),
        "eleven" => Some(11.0),
        "twelve" | "dozen" => Some(12.0),
        "fifteen" => Some(15.0),
        "twenty" => Some(20.0),
        "thirty" => Some(30.0),
        _ => None,
    }
}

// ============================================================================
// 7. Stateful Progression System (Xianxia Realms 1-9, Parallel Manuals,
//    Sci-Fi Tiers, D&D Levels, Bottlenecks & Breakthroughs)
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProgressionStageDef {
    /// Display name of this major realm, tier, or level bracket (e.g. "Qi Condensation", "Level 5", "Psionic Grade II").
    pub name: String,
    /// Number of sub-stages inside this major stage (e.g. 9 for Xianxia Layers 1..=9, 1 for flat D&D levels).
    #[serde(default = "default_sub_stages")]
    pub sub_stages: u32,
    /// Prefix for sub-stage formatting (e.g. "Layer", "Stage", "Grade"; empty omits sub-stage label when sub_stages == 1).
    #[serde(default = "default_sub_stage_prefix")]
    pub sub_stage_prefix: String,
    /// Optional explicit names for each sub-stage (e.g. ["Early", "Mid", "Late", "Peak"]).
    #[serde(default)]
    pub sub_stage_names: Vec<String>,
    /// XP required per sub-stage (used when `xp_thresholds` is empty).
    #[serde(default = "default_xp_per_sub")]
    pub xp_per_sub_stage: u64,
    /// Optional per-sub-stage XP costs (length == sub_stages) for non-linear curves.
    #[serde(default)]
    pub xp_thresholds: Vec<u64>,
    /// When true, advancing past the final sub-stage stops at a bottleneck until `attempt_breakthrough` succeeds!
    #[serde(default = "default_true_ws")]
    pub breakthrough_required_at_peak: bool,
    /// Grounded DC tier for breakthrough (e.g. "moderate", "hard", "very_hard", "nearly_impossible").
    #[serde(default)]
    pub breakthrough_dc_tier: Option<String>,
    /// Optional explicit breakthrough DC (overrides tier if set).
    #[serde(default)]
    pub breakthrough_dc: Option<i64>,
    /// Mechanical check modifier granted at this major stage (e.g. +1, +2, +4).
    #[serde(default)]
    pub passive_modifier: i64,
    /// Optional lifespan benchmark (for cultivation realms / longevity settings).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lifespan_years: Option<u32>,
    /// Narrative/mechanical properties unlocked upon entering this stage.
    #[serde(default)]
    pub properties: Vec<String>,
    /// Binding halt-conditions or prerequisites for this stage (e.g. Pavilion check-ins, tribulations, cyberware tolerances).
    #[serde(default)]
    pub halt_conditions: Vec<String>,
    /// Optional declarative state-machine bundle executed automatically when entering sub_stage 1 of this major stage.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stage_rule: Option<crate::routines::StageTransitionRule>,
    /// Optional per-sub-stage (1-based) declarative rules executed automatically when entering each minor layer/grade.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub sub_stage_rules: BTreeMap<u32, crate::routines::StageTransitionRule>,
}

fn default_sub_stages() -> u32 {
    9
}

fn default_sub_stage_prefix() -> String {
    "Layer".to_string()
}

fn default_xp_per_sub() -> u64 {
    100
}

fn default_true_ws() -> bool {
    true
}

impl ProgressionStageDef {
    pub fn xp_for_sub_stage(&self, sub_stage_1based: u32) -> u64 {
        let idx = sub_stage_1based.saturating_sub(1) as usize;
        if let Some(&v) = self.xp_thresholds.get(idx) {
            return v.max(1);
        }
        self.xp_per_sub_stage.max(1)
    }

    pub fn format_sub_stage(&self, sub_stage: u32) -> String {
        if self.sub_stages <= 1 {
            return String::new();
        }
        let idx = sub_stage.saturating_sub(1) as usize;
        if let Some(custom) = self.sub_stage_names.get(idx) {
            return custom.clone();
        }
        if self.sub_stage_prefix.trim().is_empty() {
            format!("{sub_stage}/{}", self.sub_stages)
        } else {
            format!("{} {sub_stage}/{}", self.sub_stage_prefix, self.sub_stages)
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProgressionLadder {
    #[serde(default)]
    pub id: String,
    pub name: String,
    /// e.g. "realm_ladder", "parallel_manual", "body_refinement", "character_level", "scifi_tier"
    #[serde(default = "default_ladder_kind")]
    pub kind: String,
    #[serde(default)]
    pub description: String,
    /// Optional linked StoryText ID if this ladder belongs to a specific cultivation manual / codex.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_text_id: Option<String>,
    /// Optional linked CatalogItem ID if this manual is tracked as a physical carryable relic/tome.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_item_id: Option<String>,
    /// Auto-resolved human-readable title of the linked manual/scroll.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub manual_title: String,
    /// Canonical notes about cultivating this manual (meridian paths, affinity, incompatibilities, quirks).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub manual_notes: String,
    /// Skills/tags where tracks on this ladder automatically contribute their `check_modifier`.
    #[serde(default)]
    pub default_check_tags: Vec<String>,
    pub stages: Vec<ProgressionStageDef>,
    #[serde(default)]
    pub updated_at_world_time: String,
}

fn default_ladder_kind() -> String {
    "realm_ladder".to_string()
}

impl ProgressionLadder {
    pub fn from_preset(preset: &str, custom_id: Option<&str>) -> anyhow::Result<Self> {
        let now = String::new();
        match preset.trim().to_lowercase().as_str() {
            "xianxia_standard" | "xianxia" | "cultivation" => Ok(Self {
                id: custom_id.unwrap_or("qi-cultivation").to_string(),
                name: "Orthodox Qi Cultivation Ladder (1-9 Layers)".to_string(),
                kind: "realm_ladder".to_string(),
                description: "Standard xianxia major realms with 9 minor layers each, bottleneck breakthroughs at Layer 9, and non-spendable cumulative Cultivation XP.".to_string(),
                source_text_id: None,
                source_item_id: None,
                manual_title: String::new(),
                manual_notes: String::new(),
                default_check_tags: vec!["qi-sense".into(), "meditation".into(), "cultivation".into(), "formation".into()],
                stages: vec![
                    ProgressionStageDef {
                        name: "Mortal".into(),
                        sub_stages: 1,
                        sub_stage_prefix: String::new(),
                        sub_stage_names: vec!["Unawakened".into()],
                        xp_per_sub_stage: 50,
                        xp_thresholds: vec![],
                        breakthrough_required_at_peak: true,
                        breakthrough_dc_tier: Some("moderate".into()),
                        breakthrough_dc: None,
                        passive_modifier: 0,
                        lifespan_years: Some(80),
                        properties: vec!["Mortal meridians (unopened)".into()],
                        halt_conditions: vec!["Must sense ambient qi and open initiating meridians".into()],
                        stage_rule: None,
                        sub_stage_rules: BTreeMap::new(),
                    },
                    ProgressionStageDef {
                        name: "Qi Condensation".into(),
                        sub_stages: 9,
                        sub_stage_prefix: "Layer".into(),
                        sub_stage_names: vec![],
                        xp_per_sub_stage: 100,
                        xp_thresholds: vec![100, 150, 200, 300, 400, 550, 750, 1000, 1300],
                        breakthrough_required_at_peak: true,
                        breakthrough_dc_tier: Some("hard".into()),
                        breakthrough_dc: None,
                        passive_modifier: 1,
                        lifespan_years: Some(120),
                        properties: vec!["Qi Sensing & Meridian Circulation".into(), "Basic Spiritual Sense".into()],
                        halt_conditions: vec!["Layer 9 peak requires Foundation Establishment breakthrough".into()],
                        stage_rule: None,
                        sub_stage_rules: BTreeMap::new(),
                    },
                    ProgressionStageDef {
                        name: "Foundation Establishment".into(),
                        sub_stages: 9,
                        sub_stage_prefix: "Layer".into(),
                        sub_stage_names: vec![],
                        xp_per_sub_stage: 1500,
                        xp_thresholds: vec![1500, 2000, 2500, 3200, 4000, 5000, 6200, 7600, 9200],
                        breakthrough_required_at_peak: true,
                        breakthrough_dc_tier: Some("very_hard".into()),
                        breakthrough_dc: None,
                        passive_modifier: 3,
                        lifespan_years: Some(220),
                        properties: vec!["Liquefied True Qi".into(), "Artifact Resonance & Short Flight".into()],
                        halt_conditions: vec!["Layer 9 peak requires Golden Core condensation".into()],
                        stage_rule: None,
                        sub_stage_rules: BTreeMap::new(),
                    },
                    ProgressionStageDef {
                        name: "Golden Core".into(),
                        sub_stages: 9,
                        sub_stage_prefix: "Layer".into(),
                        sub_stage_names: vec![],
                        xp_per_sub_stage: 12000,
                        xp_thresholds: vec![],
                        breakthrough_required_at_peak: true,
                        breakthrough_dc_tier: Some("very_hard".into()),
                        breakthrough_dc: Some(26),
                        passive_modifier: 5,
                        lifespan_years: Some(500),
                        properties: vec!["Crystallized Golden Core".into(), "Extended Spiritual Sense & Aerial Mastery".into()],
                        halt_conditions: vec!["Layer 9 peak requires Nascent Soul formation".into()],
                        stage_rule: None,
                        sub_stage_rules: BTreeMap::new(),
                    },
                    ProgressionStageDef {
                        name: "Nascent Soul".into(),
                        sub_stages: 9,
                        sub_stage_prefix: "Layer".into(),
                        sub_stage_names: vec![],
                        xp_per_sub_stage: 50000,
                        xp_thresholds: vec![],
                        breakthrough_required_at_peak: true,
                        breakthrough_dc_tier: Some("nearly_impossible".into()),
                        breakthrough_dc: None,
                        passive_modifier: 7,
                        lifespan_years: Some(1000),
                        properties: vec!["Manifest Nascent Soul".into(), "Domain Projection & Instant Teleportation".into()],
                        halt_conditions: vec![],
                        stage_rule: None,
                        sub_stage_rules: BTreeMap::new(),
                    },
                ],
                updated_at_world_time: now,
            }),
            "body_tempering" | "body_refinement" => Ok(Self {
                id: custom_id.unwrap_or("body-tempering").to_string(),
                name: "Parallel Body Tempering Discipline (1-9 Layers)".to_string(),
                kind: "body_refinement".to_string(),
                description: "Parallel physical refinement track practiced alongside qi cultivation; enhances physical resilience and exertion without replacing the main qi ladder.".to_string(),
                source_text_id: None,
                source_item_id: None,
                manual_title: String::new(),
                manual_notes: String::new(),
                default_check_tags: vec!["athletics".into(), "physical-exertion".into(), "body-tempering".into(), "endurance".into()],
                stages: vec![
                    ProgressionStageDef {
                        name: "Skin & Sinew Conditioning".into(),
                        sub_stages: 9,
                        sub_stage_prefix: "Layer".into(),
                        sub_stage_names: vec![],
                        xp_per_sub_stage: 80,
                        xp_thresholds: vec![40, 60, 90, 140, 210, 320, 480, 720, 1080],
                        breakthrough_required_at_peak: true,
                        breakthrough_dc_tier: Some("moderate".into()),
                        breakthrough_dc: None,
                        passive_modifier: 1,
                        lifespan_years: None,
                        properties: vec!["Hardened fascia & reduced fatigue".into()],
                        halt_conditions: vec!["Over-training without restorative diet causes strain injury".into()],
                        stage_rule: None,
                        sub_stage_rules: BTreeMap::new(),
                    },
                    ProgressionStageDef {
                        name: "Bone & Marrow Forging".into(),
                        sub_stages: 9,
                        sub_stage_prefix: "Layer".into(),
                        sub_stage_names: vec![],
                        xp_per_sub_stage: 250,
                        xp_thresholds: vec![150, 225, 340, 510, 760, 1140, 1710, 2560, 3840],
                        breakthrough_required_at_peak: true,
                        breakthrough_dc_tier: Some("hard".into()),
                        breakthrough_dc: None,
                        passive_modifier: 2,
                        lifespan_years: None,
                        properties: vec!["Dense skeletal frame & high impact tolerance".into()],
                        halt_conditions: vec![],
                        stage_rule: None,
                        sub_stage_rules: BTreeMap::new(),
                    },
                    ProgressionStageDef {
                        name: "Viscera & Blood Purification".into(),
                        sub_stages: 9,
                        sub_stage_prefix: "Layer".into(),
                        sub_stage_names: vec![],
                        xp_per_sub_stage: 800,
                        xp_thresholds: vec![500, 750, 1125, 1690, 2530, 3800, 5700, 8550, 12800],
                        breakthrough_required_at_peak: true,
                        breakthrough_dc_tier: Some("very_hard".into()),
                        breakthrough_dc: None,
                        passive_modifier: 4,
                        lifespan_years: None,
                        properties: vec!["High toxin resistance & rapid natural recovery".into()],
                        halt_conditions: vec![],
                        stage_rule: None,
                        sub_stage_rules: BTreeMap::new(),
                    },
                ],
                updated_at_world_time: now,
            }),
            "dnd_level_20" | "dnd5e" | "level_20" => {
                let xp_table: [u64; 20] = [
                    300, 600, 1800, 3800, 7500, 9000, 11000, 14000, 16000, 21000,
                    15000, 20000, 20000, 25000, 30000, 30000, 40000, 40000, 50000, 50000,
                ];
                let stages = (1u32..=20)
                    .map(|lvl| {
                        let prof = 2 + ((lvl - 1) / 4) as i64;
                        let asi_rule = if matches!(lvl, 4 | 8 | 12 | 16 | 19) {
                            Some(crate::routines::StageTransitionRule {
                                unspent_stat_points_delta: 2,
                                narrative_directive: format!(
                                    "Reached Level {lvl} Ability Score Improvement (+2 unspent stat points unlocked)."
                                ),
                                ..Default::default()
                            })
                        } else {
                            None
                        };
                        ProgressionStageDef {
                            name: format!("Level {lvl}"),
                            sub_stages: 1,
                            sub_stage_prefix: String::new(),
                            sub_stage_names: vec![],
                            xp_per_sub_stage: xp_table[(lvl - 1) as usize],
                            xp_thresholds: vec![],
                            breakthrough_required_at_peak: false,
                            breakthrough_dc_tier: None,
                            breakthrough_dc: None,
                            passive_modifier: prof,
                            lifespan_years: None,
                            properties: vec![format!("Proficiency Tier +{prof}")],
                            halt_conditions: vec![],
                            stage_rule: asi_rule,
                            sub_stage_rules: BTreeMap::new(),
                        }
                    })
                    .collect();
                Ok(Self {
                    id: custom_id.unwrap_or("character-level").to_string(),
                    name: "Standard RPG Character Level (1-20)".to_string(),
                    kind: "character_level".to_string(),
                    description: "Classic 1-20 level progression with automatic level-ups and scaling proficiency (+2 to +6).".to_string(),
                    source_text_id: None,
                    source_item_id: None,
                    manual_title: String::new(),
                    manual_notes: String::new(),
                    default_check_tags: vec![],
                    stages,
                    updated_at_world_time: now,
                })
            }
            "scifi_tier" | "scifi" | "cyberpunk" => Ok(Self {
                id: custom_id.unwrap_or("scifi-tier").to_string(),
                name: "Sci-Fi Operational / Neural Tier Ladder (Grades 1-5)".to_string(),
                kind: "scifi_tier".to_string(),
                description: "Modular sci-fi progression for psionic grades, neural-link clearance, or operative tiers with 5 sub-grades per tier.".to_string(),
                source_text_id: None,
                source_item_id: None,
                manual_title: String::new(),
                manual_notes: String::new(),
                default_check_tags: vec!["hacking".into(), "piloting".into(), "psionics".into(), "engineering".into()],
                stages: (1u32..=5)
                    .map(|tier| ProgressionStageDef {
                        name: format!("Tier {tier}"),
                        sub_stages: 5,
                        sub_stage_prefix: "Grade".into(),
                        sub_stage_names: vec![],
                        xp_per_sub_stage: 200 * (tier as u64),
                        xp_thresholds: vec![],
                        breakthrough_required_at_peak: true,
                        breakthrough_dc_tier: Some(match tier {
                            1 => "easy",
                            2 => "moderate",
                            3 => "hard",
                            4 => "very_hard",
                            _ => "nearly_impossible",
                        }.into()),
                        breakthrough_dc: None,
                        passive_modifier: tier as i64,
                        lifespan_years: None,
                        properties: vec![format!("Tier {tier} neural/clearance bandwidth unlocked")],
                        halt_conditions: vec![format!("Requires Tier {} certification/integration check at Grade 5", tier + 1)],
                        stage_rule: None,
                        sub_stage_rules: BTreeMap::new(),
                    })
                    .collect(),
                updated_at_world_time: now,
            }),
            other => anyhow::bail!(
                "Unknown progression ladder preset '{other}'. Supported: xianxia_standard, body_tempering, dnd_level_20, scifi_tier"
            ),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CharacterProgressionTrack {
    pub character_id: String,
    pub track_id: String,
    pub name: String,
    /// e.g. "primary_realm" | "parallel_manual" | "body_refinement" | "level" | "discipline"
    #[serde(default = "default_track_kind")]
    pub track_kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ladder_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_text_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_item_id: Option<String>,
    /// Auto-resolved human-readable title of the linked cultivation manual/scroll.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub manual_title: String,
    /// Notes specific to the particular manual being cultivated (breathing rhythm, meridian notes, incompatibilities, comprehension insights).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub manual_notes: String,
    #[serde(default)]
    pub major_stage_index: u32,
    pub major_stage_name: String,
    #[serde(default = "default_sub_one")]
    pub sub_stage: u32,
    #[serde(default = "default_sub_stages")]
    pub sub_stage_max: u32,
    #[serde(default)]
    pub sub_stage_label: String,
    #[serde(default)]
    pub current_xp: u64,
    #[serde(default = "default_xp_per_sub")]
    pub xp_to_next: u64,
    #[serde(default)]
    pub cumulative_xp: u64,
    #[serde(default)]
    pub at_bottleneck: bool,
    #[serde(default)]
    pub bottleneck_reason: String,
    #[serde(default)]
    pub halt_conditions: Vec<String>,
    #[serde(default)]
    pub active_properties: Vec<String>,
    #[serde(default)]
    pub check_modifier: i64,
    #[serde(default)]
    pub check_tags: Vec<String>,
    /// "active" | "stalled" | "halted" | "completed" | "crippled"
    #[serde(default = "default_track_status")]
    pub status: String,
    #[serde(default)]
    pub notes: String,
    #[serde(default)]
    pub gm_notes: String,
    /// Optional per-track declarative stage rules keyed by `"<sub_stage>"` (e.g. `"6"`) or `"<major_idx>:<sub_stage>"` (e.g. `"0:6"`).
    /// Overrides any ladder-wide `ProgressionStageDef` rule for manual-specific transformations or curses!
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub stage_rules: BTreeMap<String, crate::routines::StageTransitionRule>,
    #[serde(default)]
    pub updated_at_world_time: String,
}

fn default_track_kind() -> String {
    "primary_realm".to_string()
}

fn default_sub_one() -> u32 {
    1
}

fn default_track_status() -> String {
    "active".to_string()
}

impl CharacterProgressionTrack {
    pub fn format_stage(&self) -> String {
        if self.sub_stage_max <= 1 {
            self.major_stage_name.clone()
        } else if !self.sub_stage_label.is_empty() {
            format!("{} ({})", self.major_stage_name, self.sub_stage_label)
        } else {
            format!(
                "{} (Layer {}/{})",
                self.major_stage_name, self.sub_stage, self.sub_stage_max
            )
        }
    }
}

// ============================================================================
// 8. Sparse Multi-Scale 2D (x, y) Map Grids & Compass Neighborhood Helpers
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MapGrid {
    #[serde(default)]
    pub id: String,
    pub name: String,
    /// "world" | "region" | "settlement" | "dungeon" | "space_sector" | "tactical"
    #[serde(default = "default_grid_scale_kind")]
    pub scale_kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_place_id: Option<String>,
    #[serde(default = "default_grid_w")]
    pub width: u32,
    #[serde(default = "default_grid_h")]
    pub height: u32,
    /// Human-readable scale per cell (e.g. "5 km", "100 m", "1 AU", "10 ft").
    #[serde(default = "default_cell_scale")]
    pub cell_scale_label: String,
    /// Default biome/terrain inherited by unpainted sparse cells (avoids empty-grid tax!).
    #[serde(default = "default_grid_terrain")]
    pub default_terrain: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub updated_at_world_time: String,
}

fn default_grid_scale_kind() -> String {
    "region".to_string()
}

fn default_grid_w() -> u32 {
    16
}

fn default_grid_h() -> u32 {
    12
}

fn default_cell_scale() -> String {
    "5 km".to_string()
}

fn default_grid_terrain() -> String {
    "wilderness".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MapGridCell {
    pub grid_id: String,
    pub x: i32,
    pub y: i32,
    #[serde(default = "default_grid_terrain")]
    pub terrain: String,
    #[serde(default)]
    pub elevation: i32,
    #[serde(default)]
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub place_id: Option<String>,
    #[serde(default)]
    pub landmark_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub faction_control: Option<String>,
    /// "charted" | "surveyed" | "glimpsed" | "unexplored"
    #[serde(default = "default_fog_status")]
    pub fog_status: String,
    #[serde(default = "default_true")]
    pub passable: bool,
    #[serde(default)]
    pub hazards: Vec<String>,
    /// Overlaid infrastructure & spatial features (e.g. "stone_bridge", "bridge", "canal",
    /// "avenue", "imperial_road", "city_wall", "gate", "water_gate", "wharf", "dock", "market",
    /// "plaza", "garden", "yamen", "warehouse", "watchtower", "shrine", "ferry", "ford").
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub features: Vec<String>,
    /// Optional named district, ward, or zone (e.g. "Dragon Bridge Commercial Ward").
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub district: String,
    /// Genre-agnostic 0..=100 saturation/intensity channels for heatmaps & rich spatial telemetry
    /// (e.g. "prosperity", "density", "security", "spiritual_qi", "foot_traffic", "underworld").
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub saturation: BTreeMap<String, u8>,
    #[serde(default)]
    pub notes: String,
    #[serde(default)]
    pub gm_notes: String,
    #[serde(default)]
    pub updated_at_world_time: String,
}

fn default_fog_status() -> String {
    "charted".to_string()
}

// ============================================================================
// 8b. Vector Grid Editor: Tiles, Markers, Paint & Draw Operations
// ============================================================================
//
// The vector editor rasterizes geometry ops SERVER-SIDE into sparse cells:
// the LLM (or the Web UI) authors small, deterministic `DrawOp`s and never
// has to expand a line or room into dozens of cell writes itself. All
// rasterizers below are pure integer functions of (op, grid, current cells)
// so a draw is reproducible and cap-bounded (nothing partial is committed).

/// Hard caps for a single draw call (all-or-nothing: exceeding is an error,
/// never a silent truncation).
pub const GRID_DRAW_MAX_OPS: usize = 32;
pub const GRID_DRAW_MAX_CELLS: usize = 2048;
/// Max direct `cells[]` in one `set_cell` call.
pub const GRID_SET_CELL_MAX: usize = 128;
/// Max ASCII render window (radius); full window is 61 x 31 characters.
pub const GRID_RENDER_MAX_RADIUS: i32 = 30;
/// Hard cap on grid dimensions accepted by `upsert_grid`.
pub const GRID_MAX_DIMENSION: u32 = 1000;

/// A reusable, genre-agnostic terrain/feature tile definition. Tiles let the
/// narrator (or the Web UI palette) define how a material renders — its ASCII
/// glyph, default terrain string, inherited features and passability — so
/// e.g. drawing a wall always produces impassable `stone_wall` cells without
/// the model having to remember `passable:false` on every stroke.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TileDef {
    #[serde(default)]
    pub slug: String,
    /// Single-character ASCII glyph used by `render_grid` (e.g. '#', '~', '.').
    #[serde(default)]
    pub glyph: String,
    /// Terrain string stamped onto painted cells (e.g. "stone_wall").
    #[serde(default)]
    pub terrain: String,
    /// Features added to painted cells (e.g. ["city_wall", "gate"]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub features: Vec<String>,
    /// Default passability of cells painted with this tile.
    #[serde(default = "default_true")]
    pub passable: bool,
    /// Indoor tiles help renderers / tooling distinguish dungeon interiors.
    #[serde(default)]
    pub indoor: bool,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub updated_at_world_time: String,
}

impl TileDef {
    pub fn default_glyph(&self) -> char {
        self.glyph
            .chars()
            .next()
            .filter(|c| c.is_ascii_graphic() && *c != ' ')
            .unwrap_or('.')
    }
}

/// A first-class, addressable map marker (door, stairs, trap, spawn, POI, custom).
/// Unlike features buried inside cell strings, markers are queryable objects
/// with their own visibility, ready for the GM-secret firewall.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GridMarker {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub grid_id: String,
    pub x: i32,
    pub y: i32,
    /// Single ASCII glyph overlay (defaults from `kind` when empty).
    #[serde(default)]
    pub glyph: String,
    #[serde(default)]
    pub label: String,
    /// Free-form marker vocabulary: "door" | "stairs" | "trap" | "spawn" | "poi" | custom.
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub description: String,
    /// "public" | "gm_secret" — gm_secret markers are stripped from
    /// player-perspective renders and snapshots.
    #[serde(default = "default_marker_visibility")]
    pub visibility: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub linked_place_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub linked_character_id: Option<String>,
    #[serde(default)]
    pub updated_at_world_time: String,
}

fn default_marker_visibility() -> String {
    "public".to_string()
}

impl GridMarker {
    pub fn default_glyph(&self) -> char {
        self.glyph
            .chars()
            .next()
            .filter(|c| c.is_ascii_graphic() && *c != ' ')
            .unwrap_or(match self.kind.to_ascii_lowercase().as_str() {
                "door" => '+',
                "stairs" => '>',
                "stairs_down" => 'v',
                "stairs_up" => '^',
                "trap" => 'x',
                "spawn" => '*',
                "poi" => '!',
                "secret" => 'S',
                _ => 'o',
            })
    }
}

/// Merge-semantics paint applied by every draw op. `None` fields never
/// clobber existing cell state; explicit values override.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CellPaint {
    /// Optional tile slug whose terrain/features/passability seed the paint
    /// (explicit fields below still win).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tile: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terrain: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub elevation: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub passable: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fog_status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub landmark_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub district: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub faction_control: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub add_features: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub remove_features: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub add_hazards: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub remove_hazards: Vec<String>,
    /// Saturation channels to set (0..=100).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub saturation: BTreeMap<String, u8>,
    /// Saturation channels to clear.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub clear_saturation: Vec<String>,
    /// When Some(true), cell notes are replaced by this text; Some("") clears.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gm_notes: Option<String>,
}

/// A door specification for the `room` composite.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DoorSpec {
    /// "n" | "s" | "e" | "w" wall the door sits on.
    pub side: String,
    /// Optional offset (in cells) from the wall's start corner.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offset: Option<i32>,
    /// Explicit `(x, y)` position (overrides side/offset).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<(i32, i32)>,
    /// Optional label — also creates a `door` marker at the position.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// When true, no wall paint is applied at the door position (default true).
    #[serde(default = "default_true")]
    pub open: bool,
}

/// One vector drawing operation. Rasterized server-side into sparse cells;
/// `erase*` ops delete cells instead of painting them.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DrawOp {
    /// "point" | "line" | "path" | "rect_outline" | "rect_fill" | "disc" |
    /// "poly_fill" | "floodfill" | "room" | "corridor" |
    /// "erase" | "erase_tile" | "erase_feature"
    #[serde(rename = "type")]
    pub op_type: String,
    /// Anchor / first corner / line start / disc center.
    #[serde(default)]
    pub x: i32,
    #[serde(default)]
    pub y: i32,
    /// Second corner (rects) or line end.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub x2: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub y2: Option<i32>,
    /// Polyline / polygon vertices as `[x, y]` pairs.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub points: Vec<(i32, i32)>,
    /// Disc radius / floodfill budget override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub radius: Option<i32>,
    /// Corridor width in cells (>= 1).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<i32>,
    /// Doors for the `room` composite.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub doors: Vec<DoorSpec>,
    /// Value semantics for erase ops: terrain slug (`erase_tile`) or feature
    /// name (`erase_feature`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    /// Paint applied to touched cells (ignored by erase ops except that
    /// `erase_feature`/`erase_tile` only match cells with this context).
    #[serde(default)]
    pub paint: CellPaint,
    /// Wall paint for the `room` / `corridor` composites (defaults to `paint`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wall_paint: Option<CellPaint>,
    /// Brush morphology: "" | "square" | "disc" | "cross" (dilates geometry).
    #[serde(default)]
    pub brush_shape: String,
    /// Brush size: 1 = single cell (off), up to 8.
    #[serde(default)]
    pub brush_size: i32,
}

/// Integer Bresenham line points, inclusive of both endpoints.
pub fn line_points(x1: i32, y1: i32, x2: i32, y2: i32) -> Vec<(i32, i32)> {
    let mut points = Vec::new();
    let mut x = x1;
    let mut y = y1;
    let dx = (x2 - x1).abs();
    let dy = -(y2 - y1).abs();
    let sx = if x2 >= x1 { 1 } else { -1 };
    let sy = if y2 >= y1 { 1 } else { -1 };
    let mut err = dx + dy;
    loop {
        points.push((x, y));
        if x == x2 && y == y2 {
            break;
        }
        let e2 = 2 * err;
        if e2 >= dy {
            err += dy;
            x += sx;
        }
        if e2 <= dx {
            err += dx;
            y += sy;
        }
    }
    points
}

fn rect_corners(x: i32, y: i32, x2: i32, y2: i32) -> ((i32, i32), (i32, i32)) {
    ((x.min(x2), y.min(y2)), (x.max(x2), y.max(y2)))
}

/// Rect perimeter points (inclusive outline).
pub fn rect_outline_points(x: i32, y: i32, x2: i32, y2: i32) -> Vec<(i32, i32)> {
    let ((x1, y1), (x2, y2)) = rect_corners(x, y, x2, y2);
    let mut pts = Vec::new();
    for cx in x1..=x2 {
        pts.push((cx, y1));
        if y2 != y1 {
            pts.push((cx, y2));
        }
    }
    for cy in y1 + 1..y2 {
        pts.push((x1, cy));
        if x2 != x1 {
            pts.push((x2, cy));
        }
    }
    pts
}

/// Rect interior + boundary points (filled).
pub fn rect_fill_points(x: i32, y: i32, x2: i32, y2: i32) -> Vec<(i32, i32)> {
    let ((x1, y1), (x2, y2)) = rect_corners(x, y, x2, y2);
    let mut pts = Vec::new();
    for cy in y1..=y2 {
        for cx in x1..=x2 {
            pts.push((cx, cy));
        }
    }
    pts
}

/// Integer disc: all cells with dx*dx + dy*dy <= r*r.
pub fn disc_points(cx: i32, cy: i32, r: i32) -> Vec<(i32, i32)> {
    let r = r.max(0);
    let mut pts = Vec::new();
    for dy in -r..=r {
        for dx in -r..=r {
            if dx * dx + dy * dy <= r * r {
                pts.push((cx + dx, cy + dy));
            }
        }
    }
    pts
}

/// Even-odd scanline polygon fill (boundary via Bresenham segments, unioned).
pub fn poly_fill_points(points: &[(i32, i32)]) -> Vec<(i32, i32)> {
    let mut out: Vec<(i32, i32)> = Vec::new();
    if points.len() < 2 {
        for p in points {
            out.push(*p);
        }
        return out;
    }
    // Boundary.
    for i in 0..points.len() {
        let a = points[i];
        let b = points[(i + 1) % points.len()];
        for p in line_points(a.0, a.1, b.0, b.1) {
            out.push(p);
        }
    }
    let ys = points.iter().map(|p| p.1);
    let (ymin, ymax) = (ys.clone().min().unwrap_or(0), ys.max().unwrap_or(0));
    let xs = points.iter().map(|p| p.0);
    let (xmin, xmax) = (xs.clone().min().unwrap_or(0), xs.max().unwrap_or(0));
    for cy in ymin..=ymax {
        let mut nodes: Vec<i32> = Vec::new();
        for i in 0..points.len() {
            let a = points[i];
            let b = points[(i + 1) % points.len()];
            if (a.1 <= cy && b.1 > cy) || (b.1 <= cy && a.1 > cy) {
                let t = (cy - a.1) as f64 / (b.1 - a.1) as f64;
                let xi = a.0 as f64 + t * (b.0 - a.0) as f64;
                nodes.push(xi.round() as i32);
            }
        }
        nodes.sort_unstable();
        nodes.dedup();
        let mut i = 0;
        while i + 1 < nodes.len() {
            for cx in nodes[i]..=nodes[i + 1] {
                if cx >= xmin && cx <= xmax {
                    out.push((cx, cy));
                }
            }
            i += 2;
        }
    }
    out.sort_unstable();
    out.dedup();
    out
}

/// Dilates a coordinate set by a brush ("square" | "disc" | "cross") of the
/// given size (1 = no dilation).
pub fn apply_brush(points: &[(i32, i32)], shape: &str, size: i32) -> Vec<(i32, i32)> {
    if size <= 1 {
        return points.to_vec();
    }
    let r = (size - 1).max(0);
    let mut set = std::collections::BTreeSet::new();
    for &(x, y) in points {
        for dy in -r..=r {
            for dx in -r..=r {
                let keep = match shape {
                    "square" => true,
                    "cross" => dx.abs() + dy.abs() <= r,
                    _ => dx * dx + dy * dy <= r * r, // "disc" (default)
                };
                if keep {
                    set.insert((x + dx, y + dy));
                }
            }
        }
    }
    set.into_iter().collect()
}

/// Flood fill over sparse cells, bounded by the grid. Absent cells match
/// `default_terrain`. Matching is by terrain string (case-insensitive);
/// `limit` caps the fill and returns an error when exceeded (all-or-nothing
/// at the caller).
pub fn floodfill_points(
    existing: &dyn Fn(i32, i32) -> Option<MapGridCell>,
    default_terrain: &str,
    seed: (i32, i32),
    limit: usize,
    width: i32,
    height: i32,
) -> Result<Vec<(i32, i32)>> {
    if seed.0 < 0 || seed.1 < 0 || seed.0 >= width || seed.1 >= height {
        bail!(
            "Flood fill seed ({}, {}) is outside grid bounds ({}x{})",
            seed.0,
            seed.1,
            width,
            height
        );
    }
    let seed_terrain = |x: i32, y: i32| -> String {
        existing(x, y)
            .map(|c| c.terrain.trim().to_ascii_lowercase())
            .unwrap_or_else(|| default_terrain.trim().to_ascii_lowercase())
    };
    let target = seed_terrain(seed.0, seed.1);
    if target.is_empty() {
        return Ok(vec![seed]);
    }
    let mut visited = std::collections::BTreeSet::new();
    let mut queue = std::collections::VecDeque::new();
    queue.push_back(seed);
    visited.insert(seed);
    let dirs = [
        (0, -1),
        (1, 0),
        (0, 1),
        (-1, 0),
        (1, -1),
        (1, 1),
        (-1, 1),
        (-1, -1),
    ];
    while let Some((x, y)) = queue.pop_front() {
        for (dx, dy) in dirs {
            let n = (x + dx, y + dy);
            if n.0 < 0 || n.1 < 0 || n.0 >= width || n.1 >= height {
                continue;
            }
            if visited.contains(&n) {
                continue;
            }
            if seed_terrain(n.0, n.1) == target {
                visited.insert(n);
                if visited.len() > limit {
                    bail!(
                        "Flood fill from ({}, {}) exceeded the {}-cell cap; refine the seed area",
                        seed.0,
                        seed.1,
                        limit
                    );
                }
                queue.push_back(n);
            }
        }
    }
    Ok(visited.into_iter().collect())
}

/// Merges `paint` (and optional tile defaults) into a cell, in place.
/// `None` paint fields never clobber; tile seeds terrain/features/passable
/// that the paint does not explicitly override.
pub fn apply_paint_to_cell(
    cell: &mut MapGridCell,
    paint: &CellPaint,
    tile: Option<&TileDef>,
    now: &str,
) {
    if let Some(t) = tile {
        if paint.terrain.is_none() && !t.terrain.trim().is_empty() {
            cell.terrain = t.terrain.clone();
        }
        if paint.passable.is_none() {
            cell.passable = t.passable;
        }
        for f in &t.features {
            let nf = f.trim().to_ascii_lowercase().replace(' ', "_");
            if !nf.is_empty() && !cell.features.iter().any(|x| x.eq_ignore_ascii_case(&nf)) {
                cell.features.push(nf);
            }
        }
    }
    if let Some(t) = paint.terrain.as_deref() {
        let t = t.trim();
        if !t.is_empty() {
            cell.terrain = t.to_string();
        }
    }
    if let Some(e) = paint.elevation {
        cell.elevation = e;
    }
    if let Some(p) = paint.passable {
        cell.passable = p;
    }
    if let Some(f) = paint.fog_status.as_deref() {
        let f = f.trim().to_ascii_lowercase();
        if !f.is_empty() {
            cell.fog_status = f;
        }
    }
    if let Some(l) = paint.label.as_deref() {
        cell.label = l.trim().to_string();
    }
    if let Some(l) = paint.landmark_name.as_deref() {
        cell.landmark_name = l.trim().to_string();
    }
    if let Some(d) = paint.district.as_deref() {
        cell.district = d.trim().to_string();
    }
    if let Some(f) = paint.faction_control.as_deref() {
        let f = f.trim();
        cell.faction_control = if f.is_empty() {
            None
        } else {
            Some(f.to_string())
        };
    }
    for f in &paint.add_features {
        let nf = f.trim().to_ascii_lowercase().replace(' ', "_");
        if !nf.is_empty() && !cell.features.iter().any(|x| x.eq_ignore_ascii_case(&nf)) {
            cell.features.push(nf);
        }
    }
    cell.features.retain(|x| {
        !paint
            .remove_features
            .iter()
            .any(|r| x.eq_ignore_ascii_case(r.trim()))
    });
    for h in &paint.add_hazards {
        let nh = h.trim().to_ascii_lowercase().replace(' ', "_");
        if !nh.is_empty() && !cell.hazards.iter().any(|x| x.eq_ignore_ascii_case(&nh)) {
            cell.hazards.push(nh);
        }
    }
    cell.hazards.retain(|x| {
        !paint
            .remove_hazards
            .iter()
            .any(|r| x.eq_ignore_ascii_case(r.trim()))
    });
    for (k, v) in &paint.saturation {
        let nk = k.trim().to_ascii_lowercase().replace(' ', "_");
        if !nk.is_empty() {
            cell.saturation.insert(nk, (*v).min(100));
        }
    }
    for k in &paint.clear_saturation {
        let nk = k.trim().to_ascii_lowercase().replace(' ', "_");
        cell.saturation.remove(&nk);
    }
    if let Some(n) = paint.notes.as_deref() {
        cell.notes = n.to_string();
    }
    if let Some(n) = paint.gm_notes.as_deref() {
        cell.gm_notes = n.to_string();
    }
    cell.updated_at_world_time = now.to_string();
}

/// Computes door cell positions for a room composite (walls first, doors
/// override wall paint afterwards at the same coordinates).
pub fn room_door_positions(
    x1: i32,
    y1: i32,
    x2: i32,
    y2: i32,
    doors: &[DoorSpec],
) -> Vec<((i32, i32), &DoorSpec)> {
    let ((bx1, by1), (bx2, by2)) = rect_corners(x1, y1, x2, y2);
    let mut out = Vec::new();
    for d in doors {
        let pos = if let Some((dx, dy)) = d.at {
            Some((dx, dy))
        } else {
            let off = d.offset.unwrap_or(0).max(0);
            match d.side.trim().to_ascii_lowercase().as_str() {
                "n" | "north" => Some((bx1 + 1 + off, by1)),
                "s" | "south" => Some((bx1 + 1 + off, by2)),
                "w" | "west" => Some((bx1, by1 + 1 + off)),
                "e" | "east" => Some((bx2, by1 + 1 + off)),
                _ => None,
            }
        };
        if let Some(p) = pos {
            if p.0 >= bx1 && p.0 <= bx2 && p.1 >= by1 && p.1 <= by2 {
                out.push((p, d));
            }
        }
    }
    out
}

/// Converts a 2D map offset `(dx, dy)` (with +x = East, +y = South) into an 8-point compass bearing.
pub fn compass_bearing(dx: i32, dy: i32) -> &'static str {
    if dx == 0 && dy == 0 {
        return "HERE";
    }
    let angle = (dy as f64).atan2(dx as f64).to_degrees(); // 0=E, 90=S, -90=N, +-180=W
    if (-22.5..22.5).contains(&angle) {
        "E"
    } else if (22.5..67.5).contains(&angle) {
        "SE"
    } else if (67.5..112.5).contains(&angle) {
        "S"
    } else if (112.5..157.5).contains(&angle) {
        "SW"
    } else if !(-157.5..157.5).contains(&angle) {
        "W"
    } else if (-157.5..-112.5).contains(&angle) {
        "NW"
    } else if (-112.5..-67.5).contains(&angle) {
        "N"
    } else {
        "NE"
    }
}

/// Produces a compact, token-safe compass neighborhood summary around `(cx, cy)` for LLM context & docs.
/// Strictly strips `gm_notes` and conceals `unexplored` cells when `include_gm_secrets == false`.
pub fn format_grid_neighborhood_lines(
    grid: &MapGrid,
    cells: &[MapGridCell],
    cx: i32,
    cy: i32,
    include_gm_secrets: bool,
) -> Vec<String> {
    let mut lines = Vec::new();
    lines.push(format!(
        "**Map Grid:** {} (`{}` | {} | {}x{}, 1 cell = {} | default: {}) — Position `({}, {})`",
        grid.name,
        grid.id,
        grid.scale_kind,
        grid.width,
        grid.height,
        grid.cell_scale_label,
        grid.default_terrain,
        cx,
        cy
    ));

    // 1. Immediate 3x3 adjacent non-empty cells (N, NE, E, SE, S, SW, W, NW)
    let dirs = [
        (0, -1, "N"),
        (1, -1, "NE"),
        (1, 0, "E"),
        (1, 1, "SE"),
        (0, 1, "S"),
        (-1, 1, "SW"),
        (-1, 0, "W"),
        (-1, -1, "NW"),
    ];
    let mut adj = Vec::new();
    for (dx, dy, lbl) in dirs {
        if let Some(c) = cells.iter().find(|c| c.x == cx + dx && c.y == cy + dy) {
            if !include_gm_secrets && c.fog_status.eq_ignore_ascii_case("unexplored") {
                adj.push(format!("{lbl} ({},{}): Unexplored", c.x, c.y));
                continue;
            }
            let mut desc = c.terrain.clone();
            if !c.features.is_empty() {
                desc.push_str(&format!(" ({})", c.features.join(", ")));
            }
            if !c.district.is_empty() {
                desc.push_str(&format!(" {{{}}}", c.district));
            }
            if let Some(ref pid) = c.place_id {
                desc.push_str(&format!(" [Place: `{pid}`]"));
            }
            if !c.landmark_name.is_empty() {
                desc.push_str(&format!(" [Landmark: {}]", c.landmark_name));
            } else if !c.label.is_empty() {
                desc.push_str(&format!(" [{}]", c.label));
            }
            if !c.saturation.is_empty() {
                let sat_str: Vec<String> = c
                    .saturation
                    .iter()
                    .filter(|(_, &v)| v >= 50)
                    .take(3)
                    .map(|(k, v)| format!("{k}:{v}"))
                    .collect();
                if !sat_str.is_empty() {
                    desc.push_str(&format!(" <{}>", sat_str.join(", ")));
                }
            }
            if !c.passable {
                desc.push_str(" (IMPASSABLE)");
            }
            if !c.hazards.is_empty() {
                desc.push_str(&format!(" (Hazards: {})", c.hazards.join(", ")));
            }
            if include_gm_secrets && !c.gm_notes.is_empty() {
                desc.push_str(&format!(" *(GM: {})*", c.gm_notes));
            }
            adj.push(format!("{lbl} ({},{}): {desc}", c.x, c.y));
        }
    }
    if !adj.is_empty() {
        lines.push(format!("- **Adjacent Cells (3x3):** {}", adj.join(" | ")));
    }

    // 2. Nearest placed cities / landmarks on the same grid (beyond immediate cell), deduplicated by name
    let mut distant: Vec<(f64, String, String)> = Vec::new();
    for c in cells {
        if c.x == cx && c.y == cy {
            continue;
        }
        if c.place_id.is_none() && c.landmark_name.is_empty() && c.label.is_empty() {
            continue;
        }
        if !include_gm_secrets && c.fog_status.eq_ignore_ascii_case("unexplored") {
            continue;
        }
        let dx = c.x - cx;
        let dy = c.y - cy;
        let dist = ((dx * dx + dy * dy) as f64).sqrt();
        if dist <= 1.5 {
            continue; // already covered in 3x3 adjacent list
        }
        let bearing = compass_bearing(dx, dy);
        let dedup_name = if let Some(ref pid) = c.place_id {
            pid.to_ascii_lowercase()
        } else if !c.landmark_name.is_empty() {
            c.landmark_name.trim().to_ascii_lowercase()
        } else {
            c.label.trim().to_ascii_lowercase()
        };
        let name = if let Some(ref pid) = c.place_id {
            if !c.label.is_empty() {
                format!("{} (`{pid}`)", c.label)
            } else {
                format!("`{pid}`")
            }
        } else if !c.landmark_name.is_empty() {
            c.landmark_name.clone()
        } else {
            c.label.clone()
        };
        distant.push((
            dist,
            dedup_name,
            format!("{name} at ({},{}) — {:.1} cells {bearing}", c.x, c.y, dist),
        ));
    }
    distant.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(Ordering::Equal));
    let mut seen_names = BTreeSet::new();
    let mut top = Vec::new();
    for (_, dn, formatted) in distant {
        if seen_names.insert(dn) {
            top.push(formatted);
            if top.len() >= 8 {
                break;
            }
        }
    }
    if !top.is_empty() {
        lines.push(format!(
            "- **Bearings to Nearby Landmarks/Places:** {}",
            top.join(" | ")
        ));
    }
    lines
}

/// Computes compact district summaries, terrain/feature histograms, saturation channel inventory,
/// and high-signal key cells so large high-resolution maps stay token-efficient for LLM contexts.
#[allow(clippy::type_complexity)]
pub fn summarize_grid_metadata(
    cells: &[MapGridCell],
    include_gm_secrets: bool,
) -> (
    BTreeMap<String, usize>,
    BTreeMap<String, usize>,
    Vec<String>,
    Vec<serde_json::Value>,
    Vec<MapGridCell>,
) {
    let mut terrain_counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut feature_counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut sat_channels: BTreeSet<String> = BTreeSet::new();

    struct DistAcc {
        count: usize,
        min_x: i32,
        max_x: i32,
        min_y: i32,
        max_y: i32,
        sat_sums: BTreeMap<String, (u64, usize)>,
    }
    let mut districts_map: BTreeMap<String, DistAcc> = BTreeMap::new();
    let mut key_cells: Vec<MapGridCell> = Vec::new();
    let mut seen_plain_labels: BTreeSet<String> = BTreeSet::new();

    for c in cells {
        if !include_gm_secrets && c.fog_status.eq_ignore_ascii_case("unexplored") {
            continue;
        }
        *terrain_counts
            .entry(c.terrain.to_ascii_lowercase())
            .or_insert(0) += 1;
        for f in &c.features {
            *feature_counts.entry(f.to_ascii_lowercase()).or_insert(0) += 1;
        }
        for k in c.saturation.keys() {
            sat_channels.insert(k.clone());
        }
        if !c.district.trim().is_empty() {
            let entry = districts_map.entry(c.district.clone()).or_insert(DistAcc {
                count: 0,
                min_x: c.x,
                max_x: c.x,
                min_y: c.y,
                max_y: c.y,
                sat_sums: BTreeMap::new(),
            });
            entry.count += 1;
            entry.min_x = entry.min_x.min(c.x);
            entry.max_x = entry.max_x.max(c.x);
            entry.min_y = entry.min_y.min(c.y);
            entry.max_y = entry.max_y.max(c.y);
            for (sk, &sv) in &c.saturation {
                let s = entry.sat_sums.entry(sk.clone()).or_insert((0, 0));
                s.0 += sv as u64;
                s.1 += 1;
            }
        }

        let has_major_infra = c.features.iter().any(|f| {
            matches!(
                f.to_ascii_lowercase().as_str(),
                "bridge"
                    | "stone_bridge"
                    | "drawbridge"
                    | "gate"
                    | "water_gate"
                    | "wharf"
                    | "dock"
                    | "yamen"
                    | "market"
                    | "plaza"
                    | "ferry"
                    | "ford"
                    | "temple"
                    | "shrine"
                    | "academy"
                    | "spaceport"
                    | "watchtower"
            )
        });
        let is_key = c.place_id.is_some()
            || !c.landmark_name.trim().is_empty()
            || !c.hazards.is_empty()
            || has_major_infra
            || (!c.label.trim().is_empty()
                && seen_plain_labels.insert(c.label.trim().to_ascii_lowercase()));
        if is_key {
            let mut kc = c.clone();
            if !include_gm_secrets {
                kc.gm_notes.clear();
            }
            key_cells.push(kc);
        }
    }

    let districts_out: Vec<serde_json::Value> = districts_map
        .into_iter()
        .map(|(name, acc)| {
            let avg_sat: BTreeMap<String, u64> = acc
                .sat_sums
                .into_iter()
                .map(|(k, (sum, cnt))| (k, (sum + (cnt as u64 / 2)) / cnt.max(1) as u64))
                .collect();
            serde_json::json!({
                "name": name,
                "cell_count": acc.count,
                "bounds": [acc.min_x, acc.min_y, acc.max_x, acc.max_y],
                "avg_saturation": avg_sat
            })
        })
        .collect();

    (
        terrain_counts,
        feature_counts,
        sat_channels.into_iter().collect(),
        districts_out,
        key_cells,
    )
}

#[cfg(test)]
mod encumbrance_tests {
    use super::*;
    use crate::models::{CharacterBaseline, CharacterCurrent, CharacterProjection, Item};

    fn mk_item(name: &str, qty: i64, equipped: bool, tags: &[&str], desc: &str) -> Item {
        Item {
            name: name.to_string(),
            quantity: qty,
            equipped,
            slot: None,
            durability: None,
            tags: tags.iter().map(|s| s.to_string()).collect(),
            description: desc.to_string(),
            garment_cut: String::new(),
            garment_taper: String::new(),
            garment_measurements: BTreeMap::new(),
        }
    }

    #[test]
    fn test_word_boundary_item_weight_estimates_and_stored_exclusion() {
        // Arrows tagged "weapon" must NOT weigh 1.4 kg each!
        let arrows = mk_item(
            "Hunting Arrows",
            30,
            false,
            &["arrows", "hunting", "weapon"],
            "",
        );
        assert!((estimate_item_weight_kg(&arrows) - 0.04).abs() < 1e-6);

        // "Tailored" must NOT match "ore" (4.5 kg)!
        let tailored = mk_item(
            "Tailored Workwear Set",
            1,
            true,
            &["clothing", "sized-apparel"],
            "",
        );
        assert!((estimate_item_weight_kg(&tailored) - 1.4).abs() < 1e-6);

        // "Bowstring" must NOT match "bow" (1.4 kg)!
        let bstr = mk_item(
            "Bowstring Cordage",
            1,
            false,
            &["bowstring", "cordage", "gear"],
            "",
        );
        assert!((estimate_item_weight_kg(&bstr) - 0.05).abs() < 1e-6);

        // Small medical sachets, buns, and iron pots get realistic weights
        let salve = mk_item("Cold-relief sachet", 1, false, &["medicine"], "");
        assert!((estimate_item_weight_kg(&salve) - 0.10).abs() < 1e-6);
        let buns = mk_item("Steamed buns", 4, false, &["food", "consumable"], "");
        assert!((estimate_item_weight_kg(&buns) - 0.15).abs() < 1e-6);
        let pot = mk_item(
            "Medium Iron Cooking Pot with Lid",
            1,
            false,
            &["camping", "cooking", "ironware"],
            "",
        );
        assert!((estimate_item_weight_kg(&pot) - 2.2).abs() < 1e-6);
        let raw_ore = mk_item("Raw Iron Ore", 1, false, &["mining"], "");
        assert!((estimate_item_weight_kg(&raw_ore) - 4.5).abs() < 1e-6);

        // Explicit weights in item descriptions must ALWAYS override keyword heuristics!
        let meat = mk_item(
            "Dried meat",
            6,
            false,
            &["food", "ration"],
            "6 kg dried meat purchased from Old Xu.",
        );
        assert!((estimate_item_weight_kg(&meat) - 1.0).abs() < 1e-6);
        let salt = mk_item("Salt", 1, false, &["food", "seasoning"], "500 g salt.");
        assert!((estimate_item_weight_kg(&salt) - 0.5).abs() < 1e-6);
        let veg = mk_item(
            "Dried vegetables",
            1,
            false,
            &["food"],
            "1.5 kg dried vegetables.",
        );
        assert!((estimate_item_weight_kg(&veg) - 1.5).abs() < 1e-6);
        let oil = mk_item("Cooking oil", 1, false, &["food"], "500 ml cooking oil.");
        assert!((estimate_item_weight_kg(&oil) - 0.5).abs() < 1e-6);
        let tea = mk_item("Tea", 1, false, &["food"], "200 g tea.");
        assert!((estimate_item_weight_kg(&tea) - 0.2).abs() < 1e-6);

        // Stored items are excluded from carried load and tracked separately
        let stored_bedroll = mk_item(
            "Bedroll",
            1,
            false,
            &["camping", "stored"],
            "Left at inn room",
        );
        let baseline: CharacterBaseline = serde_json::from_value(serde_json::json!({
            "id": "pc-1",
            "name": "Test PC",
            "kind": "pc"
        }))
        .unwrap();
        let current = CharacterCurrent {
            id: "pc-1".into(),
            name: "Test PC".into(),
            alive_status: "Active".into(),
            current_location: None,
            stats: BTreeMap::from([("Strength".to_string(), 12)]),
            resources: BTreeMap::new(),
            conditions: Vec::new(),
            equipment: vec![tailored, arrows, bstr, stored_bedroll],
            skills: Vec::new(),
            techniques: Vec::new(),
            active_goals: Vec::new(),
            completed_goals: Vec::new(),
            last_event_seq: 0,
            last_world_time: String::new(),
        };
        let proj = CharacterProjection {
            baseline,
            current,
            event_log: Vec::new(),
        };
        let rep = compute_encumbrance(&proj, &BTreeMap::new());
        // Carried: 1.4 (tailored) + 1.2 (30 arrows) + 0.05 (bowstring) = 2.65 kg
        assert!(
            (rep.total_weight_kg - 2.65).abs() < 1e-6,
            "Got carried {}",
            rep.total_weight_kg
        );
        assert!(
            (rep.stored_weight_kg - 1.4).abs() < 1e-6,
            "Got stored {}",
            rep.stored_weight_kg
        );
        assert_eq!(rep.load_tier, "light");
        assert_eq!(rep.physical_check_penalty, 0);
        assert_eq!(rep.stored_item_weights.len(), 1);
    }
}
