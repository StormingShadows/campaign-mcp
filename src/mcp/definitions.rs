//! MCP tool schema catalog (`tools/list`, exports, profiles).
use super::*;

pub(crate) fn tool_definitions() -> Value {
    tool_definitions_for_profile(active_tool_profile())
}

pub fn tool_definitions_for_profile(profile: ToolProfile) -> Value {
    let mut list = match profile {
        ToolProfile::Play => unified_domain_tool_definitions(false),
        ToolProfile::CompactFull => unified_domain_tool_definitions(true),
        ToolProfile::Legacy => {
            let mut full = legacy_base_tool_definitions();
            full.extend(extra_rpg_ai_tools());
            full.extend(unified_domain_only_definitions());
            full
        }
    };
    // Attach ChatGPT / MCP standard behavioral annotations to every tool
    for tool in &mut list {
        if let Some(obj) = tool.as_object_mut() {
            let name = obj
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            obj.insert("annotations".to_string(), tool_annotations(&name));
        }
    }
    Value::Array(list)
}

pub(crate) fn legacy_base_tool_definitions() -> Vec<Value> {
    let base: Value = serde_json::from_str(
        r#"[
        {
            "name": "campaign_status",
            "description": "Get campaign overview: world clock, season, session number, character & place summaries, active clocks, and SHA-256 event ledger integrity.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "get_scene_context",
            "description": "Assemble compact, hallucination-proof GM context for a scene: world clock, active place (terrain, season, weather, landmarks, routes), present characters (current status, gear, skills, techniques, recent events), 1-hop knowledge graph, keyword/FTS5 triggered lore, and active clocks. Supports fuzzy names/IDs and compact Markdown output.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "place_id": { "type": "string", "description": "Active place slug or name (optional; inferred from first character if omitted)." },
                    "character_ids": { "type": "array", "items": { "type": "string" }, "description": "Explicit character slugs or names to include in addition to everyone at place_id." },
                    "scene_text": { "type": "string", "description": "Latest player input or scene description used to trigger relevant Lorebook entries." },
                    "recent_events_limit": { "type": "integer", "default": 8 },
                    "include_gm_secrets": { "type": "boolean", "default": true },
                    "perspective": { "type": "string", "description": "Epistemic POV: 'gm' (default, includes NPC blind spots & fenced GM EYES ONLY block), 'player', or a specific character_id (strict hard wall — zero GM secrets, only that character's actual beliefs!)." },
                    "format": { "type": "string", "enum": ["json", "markdown"], "default": "json", "description": "Use 'markdown' for ~40% fewer tokens in LLM prompts." },
                    "max_chars": { "type": "integer", "description": "Optional character budget cap when format is 'markdown'." }
                }
            }
        },
        {
            "name": "advance_time",
            "description": "Advance the in-world calendar by minutes (automatically rolls hours, days, seasons, and years) and optionally update global weather.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "minutes": { "type": "integer", "description": "Minutes to advance (e.g., 60 for 1 hour, 1440 for 1 day)." },
                    "global_weather": { "type": "string" },
                    "reason": { "type": "string" }
                },
                "required": ["minutes"]
            }
        },
        {
            "name": "start_new_session",
            "description": "Start a new roleplay session/chat chapter and log a session marker in the timeline.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "title": { "type": "string" },
                    "summary": { "type": "string" }
                },
                "required": ["title"]
            }
        },
        {
            "name": "create_character",
            "description": "Create a new character with an immutable Initial/Baseline Profile (details, initial stats, resources, equipment, skills, techniques, goals). Automatically compiles docs/characters/<id>.md.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": { "type": "string", "description": "Optional slug; auto-generated from name if omitted." },
                    "name": { "type": "string" },
                    "title": { "type": "string" },
                    "kind": { "type": "string", "description": "pc, npc, companion, or antagonist" },
                    "origin": { "type": "string" },
                    "archetype": { "type": "string" },
                    "faction": { "type": "string" },
                    "appearance": { "type": "string" },
                    "personality": { "type": "string" },
                    "backstory": { "type": "string" },
                    "initial_location": { "type": "string" },
                    "initial_stats": { "type": "object", "additionalProperties": { "type": "integer" } },
                    "initial_resources": { "type": "object", "description": "Map of resource name -> {current, max, unit}" },
                    "initial_equipment": { "type": "array", "items": { "type": "object" } },
                    "initial_skills": { "type": "array", "items": { "type": "object" } },
                    "initial_techniques": { "type": "array", "items": { "type": "object" } },
                    "initial_goals": { "type": "array", "items": { "type": "string" } },
                    "tags": { "type": "array", "items": { "type": "string" } },
                    "notes": { "type": "string" }
                },
                "required": ["name"]
            }
        },
        {
            "name": "get_character",
            "description": "Get full character document data: Initial Baseline, projected Current Status, Knowledge Graph relations, and chronological Event Log (supports time-travel via as_of_seq).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "character_id": { "type": "string" },
                    "as_of_seq": { "type": "integer", "description": "Optional event sequence number to inspect historical state." }
                },
                "required": ["character_id"]
            }
        },
        {
            "name": "move_character",
            "description": "Move a character to another place and log the movement in both the character and place event logs.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "character_id": { "type": "string" },
                    "to_place_id": { "type": "string" },
                    "travel_notes": { "type": "string" }
                },
                "required": ["character_id", "to_place_id"]
            }
        },
        {
            "name": "modify_character_resource",
            "description": "Adjust or set a character resource pool (e.g., HP, Stamina, Qi, Mana, Sanity, Gold).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "character_id": { "type": "string" },
                    "resource": { "type": "string" },
                    "delta": { "type": "integer", "description": "Relative change, e.g., -12 or +15." },
                    "set_current": { "type": "integer" },
                    "set_max": { "type": "integer" },
                    "unit": { "type": "string" },
                    "recharge": { "type": "string", "enum": ["short_rest", "long_rest", "daily", "manual"], "description": "Optional rest recharge cadence honored by rest_characters." },
                    "remove": { "type": "boolean", "default": false, "description": "If true, removes an obsolete resource pool from the character sheet." },
                    "reason": { "type": "string" }
                },
                "required": ["character_id", "resource"]
            }
        },
        {
            "name": "modify_character_stat",
            "description": "Adjust or set a character attribute/stat (e.g., Might, Agility, Spirit).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "character_id": { "type": "string" },
                    "stat": { "type": "string" },
                    "delta": { "type": "integer" },
                    "set_value": { "type": "integer" },
                    "reason": { "type": "string" }
                },
                "required": ["character_id", "stat"]
            }
        },
        {
            "name": "set_character_status",
            "description": "Update a character's overall status (e.g., Active, Injured, Incapacitated, Missing, Deceased).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "character_id": { "type": "string" },
                    "alive_status": { "type": "string" },
                    "reason": { "type": "string" }
                },
                "required": ["character_id", "alive_status"]
            }
        },
        {
            "name": "update_character_condition",
            "description": "Add or remove an active status effect, buff, debuff, injury, or curse on a character. Put a signed modifier (e.g. `-2`) and optional `[scope: strength, brawling, sprint, initiative]` in `notes` to make `resolve_check` auto-apply the modifier ONLY to matching checks!",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "character_id": { "type": "string" },
                    "action": { "type": "string", "enum": ["add", "remove"] },
                    "name": { "type": "string" },
                    "kind": { "type": "string", "description": "buff, debuff, injury, curse, condition" },
                    "severity": { "type": "string" },
                    "duration": { "type": "string" },
                    "source": { "type": "string" },
                    "notes": { "type": "string" },
                    "reason": { "type": "string" }
                },
                "required": ["character_id", "action", "name"]
            }
        },
        {
            "name": "update_character_equipment",
            "description": "Acquire, tailor/update, remove/consume, equip, or unequip an item in a character's gear & inventory. WEARABLE SIZING & TAPER RULE: Whenever creating or acquiring clothes/armor, specify `garment_cut`, `garment_taper`, and dimensional `garment_measurements` (`Shoulders`, `Chest`, `Underbust`, `Waist`, `Hips`, `Thigh`, `Inseam`) based on the garment's intended wearer/cut (e.g. boxy workwear: Shoulders +2 cm, Chest +5 cm, Waist +7 cm, Hips +2 cm; tailored waist/hourglass: Shoulders +1 cm, Chest +4 cm, Waist +3 cm, Hips +3 cm; relaxed robe: +8–12 cm). Equipping a garment smaller than the character's current body beyond tolerance is blocked; baggy, tight, or odd-tapered equipped garments auto-apply DEX/STR/CHA penalties and persistent Apparel Discomfort.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "character_id": { "type": "string" },
                    "action": { "type": "string", "enum": ["acquire", "tailor", "update", "remove", "equip", "unequip"] },
                    "name": { "type": "string" },
                    "quantity": { "type": "integer", "default": 1 },
                    "slot": { "type": "string" },
                    "equipped": { "type": "boolean" },
                    "durability": { "type": "string" },
                    "tags": { "type": "array", "items": { "type": "string" } },
                    "description": { "type": "string" },
                    "garment_measurements": { "type": "object", "additionalProperties": { "type": "string" }, "description": "Optional garment dimensions (e.g. {'Shoulders':'50 cm','Chest':'114 cm','Waist':'96 cm','Hips':'106 cm'}). Keys auto-canonicalize; compared live against character measurements." },
                    "garment_cut": { "type": "string", "description": "Optional cut/stretch profile: 'fitted', 'tailored', 'standard', 'relaxed', 'loose', 'stretch', or 'rigid_armor'." },
                    "garment_taper": { "type": "string", "description": "Optional silhouette/taper cut: 'straight', 'boxy', 'athletic_v', 'tailored_waist', 'hourglass', 'a_line', or 'relaxed_drape'." },
                    "reason": { "type": "string" }
                },
                "required": ["character_id", "action", "name"]
            }
        },
        {
            "name": "upsert_character_skill",
            "description": "Learn a new skill, update its rank/governing_stat/modifier/xp, award or revert activity XP via signed `add_xp` (negative reverts XP & demotes rank cleanly), set exact XP via `set_xp`, or reset skill XP to 0 via `reset_xp: true`.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "character_id": { "type": "string" },
                    "name": { "type": "string" },
                    "rank": { "type": "string" },
                    "governing_stat": { "type": "string", "description": "Optional governing ability/stat (e.g. 'Dexterity', 'Wisdom')." },
                    "proficiency_tier": { "type": "string", "description": "Optional proficiency tier (e.g. 'untrained', 'proficient', 'expertise')." },
                    "xp": { "type": "integer", "description": "Set raw skill XP without auto-recalculating rank." },
                    "set_xp": { "type": "integer", "description": "Set exact skill XP and automatically recalculate rank & modifier from the active XP curve (unless recalc_rank=false)." },
                    "add_xp": { "type": "integer", "description": "Signed activity XP delta: positive awards XP and promotes; negative reverts/deducts XP and recalculates rank downwards." },
                    "reset_xp": { "type": "boolean", "description": "Reset skill XP to 0 and restore baseline rank/modifier from the active XP curve." },
                    "recalc_rank": { "type": "boolean", "default": true, "description": "When reverting/setting/resetting XP, auto-recalculate rank & modifier from the active XP curve." },
                    "profile": { "type": "string", "description": "Optional ruleset profile ID for XP curve lookup." },
                    "category": { "type": "string" },
                    "modifier": { "type": "string" },
                    "description": { "type": "string" },
                    "reason": { "type": "string" }
                },
                "required": ["character_id", "name"]
            }
        },
        {
            "name": "upsert_character_technique",
            "description": "Learn a new technique/ability/spell/cultivation art or update its mastery, tier, cost, cooldown, effect, linked cultivation manual (source_text_id / source_item_id), linked progression track, or manual cultivation notes.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "character_id": { "type": "string" },
                    "name": { "type": "string" },
                    "tier": { "type": "string" },
                    "cost": { "type": "string" },
                    "cooldown": { "type": "string" },
                    "mastery": { "type": "string" },
                    "effect": { "type": "string" },
                    "description": { "type": "string" },
                    "source_text_id": { "type": "string", "description": "Linked StoryText ID or title of the cultivation manual/scroll teaching this technique." },
                    "source_item_id": { "type": "string", "description": "Optional linked CatalogItem ID of the physical manual/relic." },
                    "progression_track_id": { "type": "string", "description": "Optional linked CharacterProgressionTrack ID (e.g. parallel cultivation manual track)." },
                    "manual_title": { "type": "string", "description": "Optional manual display title (auto-resolved from source_text_id if omitted)." },
                    "manual_notes": { "type": "string", "description": "Specific notes on cultivating or practicing this manual technique (breathing rhythm, meridian quirks, incompatibilities, margin notes)." },
                    "reason": { "type": "string" }
                },
                "required": ["character_id", "name"]
            }
        },
        {
            "name": "update_character_goal",
            "description": "Add an active personal goal/objective for a character or mark an existing goal completed.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "character_id": { "type": "string" },
                    "goal": { "type": "string" },
                    "completed": { "type": "boolean", "default": false }
                },
                "required": ["character_id", "goal"]
            }
        },
        {
            "name": "create_place",
            "description": "Create a place document with terrain, climate, seasonal profiles, places of significance (landmarks), connected routes, initial weather, and controlling faction.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": { "type": "string" },
                    "name": { "type": "string" },
                    "place_type": { "type": "string", "description": "continent, region, settlement, district, dungeon, wilderness, building" },
                    "parent_place": { "type": "string" },
                    "terrain": { "type": "string" },
                    "climate": { "type": "string" },
                    "seasonal_profiles": { "type": "object", "additionalProperties": { "type": "string" }, "description": "Map of season name (Spring/Summer/Autumn/Winter) -> terrain & weather effects" },
                    "description": { "type": "string" },
                    "initial_weather": { "type": "string" },
                    "initial_faction": { "type": "string" },
                    "initial_danger_level": { "type": "string" },
                    "places_of_significance": { "type": "array", "items": { "type": "object" } },
                    "routes": { "type": "array", "items": { "type": "object" } },
                    "tags": { "type": "array", "items": { "type": "string" } },
                    "notes": { "type": "string" }
                },
                "required": ["name"]
            }
        },
        {
            "name": "get_place",
            "description": "Get full place data: Baseline Geography & Seasonal Profiles, live Current Status (season, weather, present characters, landmarks, routes), relations, and Event Log.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "place_id": { "type": "string" },
                    "as_of_seq": { "type": "integer" }
                },
                "required": ["place_id"]
            }
        },
        {
            "name": "update_place",
            "description": "Mutate live place state: change weather, add/remove local condition, update controlling faction/danger, update/discover/damage a landmark, or update a route.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "place_id": { "type": "string" },
                    "action": { "type": "string", "enum": ["weather", "add_condition", "remove_condition", "control", "landmark", "route"] },
                    "weather": { "type": "string" },
                    "condition": { "type": "string" },
                    "faction": { "type": "string" },
                    "danger_level": { "type": "string" },
                    "landmark_name": { "type": "string" },
                    "landmark_kind": { "type": "string" },
                    "landmark_status": { "type": "string" },
                    "destination_id": { "type": "string" },
                    "travel_time": { "type": "string" },
                    "terrain_difficulty": { "type": "string" },
                    "route_status": { "type": "string" },
                    "description": { "type": "string" },
                    "tags": { "type": "array", "items": { "type": "string" } },
                    "notes": { "type": "string" }
                },
                "required": ["place_id", "action"]
            }
        },
        {
            "name": "upsert_lore",
            "description": "Create or update a World-Building / Lore reference document (separate from characters & places) with auto-trigger keywords, FTS5 indexing, visibility (public/rumor/gm_secret), and entity cross-references.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": { "type": "string" },
                    "title": { "type": "string" },
                    "category": { "type": "string", "description": "e.g., world, history, magic-system, factions, bestiary, artifacts, culture, cosmology, rules" },
                    "summary": { "type": "string" },
                    "body": { "type": "string" },
                    "keywords": { "type": "array", "items": { "type": "string" }, "description": "Trigger keywords that auto-whisper this lore in get_scene_context." },
                    "tags": { "type": "array", "items": { "type": "string" } },
                    "visibility": { "type": "string", "enum": ["public", "rumor", "gm_secret"], "default": "public" },
                    "always_include": { "type": "boolean", "default": false },
                    "related_ids": { "type": "array", "items": { "type": "string" } },
                    "notes": { "type": "string" }
                },
                "required": ["title", "body"]
            }
        },
        {
            "name": "search_lore",
            "description": "Search World-Building & Lore entries by full-text query, category, visibility (public/rumor/gm_secret), trigger keyword, tag, related entity ID, always_include flag, or exact lore_id.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "lore_id": { "type": "string" },
                    "query": { "type": "string" },
                    "category": { "type": "string" },
                    "visibility": { "type": "string", "enum": ["public", "rumor", "gm_secret"] },
                    "keyword": { "type": "string" },
                    "tag": { "type": "string" },
                    "related_to": { "type": "string", "description": "Find lore linked to a character, place, or lore slug." },
                    "always_include": { "type": "boolean" },
                    "limit": { "type": "integer", "default": 20 }
                }
            }
        },
        {
            "name": "upsert_relation",
            "description": "Add or update a typed Knowledge Graph relationship between any two entities (character, place, lore, faction), supporting multi-dimensional hidden scores (trust, respect, affection, fear, resentment, dependence), directed/mutual flags, visibility (gm_secret hides scores from player POV), provenance origin_event_id, and obligations.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "source_id": { "type": "string" },
                    "source_kind": { "type": "string", "default": "character" },
                    "relation_type": { "type": "string" },
                    "target_id": { "type": "string" },
                    "target_kind": { "type": "string", "default": "character" },
                    "strength": { "type": "integer", "description": "Optional numeric disposition/bond (-100 to +100)." },
                    "dimensions": {
                        "type": "object",
                        "properties": {
                            "trust": { "type": "integer" },
                            "respect": { "type": "integer" },
                            "affection": { "type": "integer" },
                            "fear": { "type": "integer" },
                            "resentment": { "type": "integer" },
                            "dependence": { "type": "integer" }
                        }
                    },
                    "direction": { "type": "string", "enum": ["directed", "mutual"], "default": "directed" },
                    "visibility": { "type": "string", "enum": ["public", "gm_secret"], "description": "Defaults to gm_secret when dimensions are supplied." },
                    "origin_event_id": { "type": "integer" },
                    "obligations": { "type": "array", "items": { "type": "string" } },
                    "notes": { "type": "string" }
                },
                "required": ["source_id", "relation_type", "target_id"]
            }
        },
        {
            "name": "remove_relation",
            "description": "Remove an active Knowledge Graph relationship and log why it ended.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "source_id": { "type": "string" },
                    "relation_type": { "type": "string" },
                    "target_id": { "type": "string" },
                    "reason": { "type": "string" }
                },
                "required": ["source_id", "relation_type", "target_id"]
            }
        },
        {
            "name": "manage_clock",
            "description": "Create, tick, update, delete, or list Progress Clocks (quests, threats, faction schemes, rituals, travel legs, training arcs).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "action": { "type": "string", "enum": ["create", "tick", "update", "delete", "list"] },
                    "clock_id": { "type": "string" },
                    "name": { "type": "string" },
                    "kind": { "type": "string", "description": "quest, threat, faction, ritual, travel, training" },
                    "segments": { "type": "integer", "default": 6 },
                    "filled": { "type": "integer", "default": 0 },
                    "delta": { "type": "integer", "default": 1 },
                    "status": { "type": "string" },
                    "description": { "type": "string" },
                    "related_ids": { "type": "array", "items": { "type": "string" } },
                    "reason": { "type": "string" }
                },
                "required": ["action"]
            }
        },
        {
            "name": "log_event",
            "description": "Record a narrative event or plot beat that affected specific characters, places, or lore entries, with optional actor_id, causal_event_ids (parent event DAG links), and visibility.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "title": { "type": "string" },
                    "details": { "type": "string" },
                    "location_id": { "type": "string" },
                    "actor_id": { "type": "string" },
                    "affected_entities": { "type": "array", "items": { "type": "string" } },
                    "tags": { "type": "array", "items": { "type": "string" } },
                    "causal_event_ids": { "type": "array", "items": { "type": "integer" } },
                    "visibility": { "type": "string", "enum": ["public", "witnessed_only", "gm_secret"], "default": "public" }
                },
                "required": ["title"]
            }
        },
        {
            "name": "roll_dice",
            "description": "Roll RPG dice deterministically (supports NdX, khN keep-highest, klN keep-lowest, +/- modifiers, e.g., '2d20kh1+5', '4d6kh3', '1d100'). Optionally logs the roll to the campaign ledger.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "expression": { "type": "string" },
                    "actor_id": { "type": "string" },
                    "location_id": { "type": "string" },
                    "purpose": { "type": "string" },
                    "log_to_ledger": { "type": "boolean", "default": true },
                    "seed": { "type": "integer" }
                },
                "required": ["expression"]
            }
        },
        {
            "name": "search_history",
            "description": "Search the campaign event ledger by full-text query, entity_id, location_id, event_type, session_number, world_time substring (e.g., 'Autumn'), or sequence range.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string" },
                    "entity_id": { "type": "string" },
                    "location_id": { "type": "string" },
                    "event_type": { "type": "string", "description": "e.g. movement, resource_changed, item_acquired, technique_updated, dice_rolled, landmark_updated, narrative_event" },
                    "session_number": { "type": "integer" },
                    "world_time_contains": { "type": "string", "description": "Filter by season/year/day substring, e.g. 'Autumn' or 'Y412'" },
                    "seq_from": { "type": "integer" },
                    "seq_to": { "type": "integer" },
                    "limit": { "type": "integer", "default": 30 }
                }
            }
        },
        {
            "name": "rollback_to_event",
            "description": "Safely rewind the entire campaign state to event sequence #to_seq (automatically creates a backup DB copy first and recompiles all Markdown documents).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "to_seq": { "type": "integer" }
                },
                "required": ["to_seq"]
            }
        },
        {
            "name": "compile_docs",
            "description": "Force re-compilation of all referencable Markdown documents (INDEX.md, TIMELINE.md, characters/, places/, lore/, texts/, attachments/) from the SQLite event-sourced state.",
            "inputSchema": { "type": "object", "properties": {} }
        }
    ]"#,
    )
    .expect("valid base MCP tool definitions JSON");
    match base {
        Value::Array(v) => v,
        _ => Vec::new(),
    }
}

pub(crate) fn tool_annotations(name: &str) -> Value {
    let read_only = matches!(
        name,
        "query"
            | "campaign_status"
            | "get_scene_context"
            | "get_character"
            | "get_place"
            | "get_text"
            | "get_item"
            | "get_lore"
            | "get_attachment"
            | "read_campaign_file"
            | "search"
            | "fetch"
            | "search_characters"
            | "search_places"
            | "search_lore"
            | "search_texts"
            | "search_items"
            | "search_histories"
            | "search_attachments"
            | "search_history"
            | "search_events"
            | "search_relations"
            | "search_knowledge"
            | "search_all"
            | "diagnose_campaign"
    );
    let destructive = matches!(
        name,
        "admin" | "rollback_to_event" | "remove_relation" | "delete_entity" | "restore_backup"
    );
    let idempotent = read_only || matches!(name, "compile_docs" | "cleanup_campaign");
    json!({
        "readOnlyHint": read_only,
        "destructiveHint": destructive,
        "idempotentHint": idempotent,
        "openWorldHint": false
    })
}

pub(crate) fn extra_rpg_ai_tools() -> Vec<Value> {
    let mut v = Vec::new();
    let parse = |s: &str| serde_json::from_str::<Value>(s).expect("valid extra tool JSON");
    v.push(parse(r#"{
            "name": "search_characters",
            "description": "Multi-dimensional 'Search By' query for Characters: filter by name/text, kind (pc/npc), alive_status, location, faction, owned/equipped item, skill, technique, active condition, tag, minimum stat, or low resource percentage.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string" },
                    "kind": { "type": "string" },
                    "alive_status": { "type": "string" },
                    "location_id": { "type": "string" },
                    "faction": { "type": "string" },
                    "has_item": { "type": "string", "description": "Find characters holding an item matching name or tag." },
                    "equipped_only": { "type": "boolean" },
                    "has_skill": { "type": "string" },
                    "has_technique": { "type": "string" },
                    "has_condition": { "type": "string" },
                    "tag": { "type": "string" },
                    "stat_name": { "type": "string" },
                    "stat_min": { "type": "integer" },
                    "resource_name": { "type": "string" },
                    "resource_below_pct": { "type": "integer", "description": "Find characters whose resource is <= this percentage (0-100)." },
                    "include_full": { "type": "boolean", "default": false },
                    "limit": { "type": "integer", "description": "Max full records when include_full=true (default 20, max 50)." },
                    "recent_events_limit": { "type": "integer", "description": "Max recent events per character when include_full=true (default 5, max 25)." }
                }
            }
        }"#));
    v.push(parse(r#"{
            "name": "search_places",
            "description": "Multi-dimensional 'Search By' query for Places: filter by name/text, place_type, parent_place, terrain, climate, seasonal profile text, current weather, controlling faction, danger_level, landmark name/status, active local condition, present character, connected route, or tag.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string" },
                    "place_type": { "type": "string" },
                    "parent_place": { "type": "string" },
                    "terrain": { "type": "string" },
                    "climate": { "type": "string" },
                    "season_effect": { "type": "string" },
                    "weather": { "type": "string" },
                    "faction": { "type": "string" },
                    "danger_level": { "type": "string" },
                    "has_landmark": { "type": "string" },
                    "landmark_status": { "type": "string" },
                    "has_condition": { "type": "string" },
                    "has_character": { "type": "string" },
                    "connected_to": { "type": "string" },
                    "tag": { "type": "string" },
                    "include_full": { "type": "boolean", "default": false },
                    "limit": { "type": "integer", "description": "Max full records when include_full=true (default 20, max 50)." },
                    "recent_events_limit": { "type": "integer", "description": "Max recent events per place when include_full=true (default 5, max 25)." }
                }
            }
        }"#));
    v.push(parse(r#"{
            "name": "search_relations",
            "description": "Search the Knowledge Graph by entity, source, target, relation_type, disposition strength range, notes query, or multi-hop traversal (1-3 hops).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "entity_id": { "type": "string" },
                    "source_id": { "type": "string" },
                    "target_id": { "type": "string" },
                    "relation_type": { "type": "string" },
                    "min_strength": { "type": "integer" },
                    "max_strength": { "type": "integer" },
                    "query": { "type": "string" },
                    "hops": { "type": "integer", "default": 1, "description": "Traversal depth from entity_id (1, 2, or 3)." }
                }
            }
        }"#));
    v.push(parse(r#"{
            "name": "search_all",
            "description": "Unified omni-search across Characters, Places, Lore, Knowledge Graph Relations, Progress Clocks, and Historical Events in one call.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string" },
                    "limit_per_kind": { "type": "integer", "default": 10 }
                },
                "required": ["query"]
            }
        }"#));
    v.push(parse(r#"{
            "name": "transfer_item",
            "description": "Atomically transfer an item from one character to another (verifies ownership and quantity to prevent duplication).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "from_character_id": { "type": "string" },
                    "to_character_id": { "type": "string" },
                    "item_name": { "type": "string" },
                    "quantity": { "type": "integer", "default": 1 },
                    "reason": { "type": "string" }
                },
                "required": ["from_character_id", "to_character_id", "item_name"]
            }
        }"#));
    v.push(parse(r#"{
            "name": "rest_characters",
            "description": "Perform a Short Rest or Long Rest for one or more characters: advances world time, restores resources (by percentage or to max), and optionally clears temporary conditions.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "character_ids": { "type": "array", "items": { "type": "string" } },
                    "rest_type": { "type": "string", "enum": ["short", "long"], "default": "long" },
                    "advance_minutes": { "type": "integer", "description": "Defaults to 60 for short rest, 480 for long rest." },
                    "restore_percent": { "type": "integer", "description": "Defaults to 50 for short rest, 100 for long rest." },
                    "resources": { "type": "array", "items": { "type": "string" }, "description": "Optional subset of resources to restore; empty = all." },
                    "clear_conditions": { "type": "array", "items": { "type": "string" } },
                    "notes": { "type": "string" }
                },
                "required": ["character_ids"]
            }
        }"#));
    v.push(parse(r#"{
            "name": "commit_turn",
            "description": "Primary one-call turn/beat checkpointer: combine optional elapsed time (`advance_minutes`), state/roll `actions`, and a trailing narrative `log` (`{ title, details, location_id, affected_entities, tags }`) into a single call with auto-linked causality and a concise verified receipt (`world_time`, `event_seqs`, `receipt`). Use after any meaningful decision, deal, discovery, travel, or roll consequence.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "advance_minutes": { "type": "integer", "description": "Optional shorthand to advance world time before running actions/log." },
                    "time_reason": { "type": "string", "description": "Optional reason for `advance_minutes`." },
                    "actions": {
                        "type": "array",
                        "description": "Optional ordered Chronicle tool operations (e.g. resolve_check, move_character, modify_character_resource, update_character_equipment, manage_economy, upsert_relation).",
                        "items": {
                            "type": "object",
                            "properties": {
                                "tool": { "type": "string" },
                                "arguments": { "type": "object" }
                            },
                            "required": ["tool", "arguments"]
                        }
                    },
                    "log": {
                        "type": "object",
                        "description": "Optional shorthand for a trailing `log_event` summarizing this beat's narrative outcome (auto-links causal_event_ids from earlier steps in this commit).",
                        "properties": {
                            "title": { "type": "string" },
                            "details": { "type": "string" },
                            "location_id": { "type": "string" },
                            "affected_entities": { "type": "array", "items": { "type": "string" } },
                            "tags": { "type": "array", "items": { "type": "string" } },
                            "visibility": { "type": "string", "enum": ["public", "witnessed_only", "gm_secret"], "default": "public" }
                        },
                        "required": ["title"]
                    },
                    "narrative_title": { "type": "string", "description": "Flat shorthand alternative to `log.title`." },
                    "narrative_details": { "type": "string", "description": "Flat shorthand alternative to `log.details`." },
                    "compact": {
                        "type": "boolean",
                        "default": true,
                        "description": "Defaults to true: returns concise per-step summaries and key roll/check results instead of bulky nested projections."
                    }
                }
            }
        }"#));
    v.push(parse(r#"{
            "name": "gm_start_session",
            "description": "One-call compact session startup/resume bootstrap (strictly <= 32 KB). Optionally logs a new session marker (start_new_session=true or title given) and returns campaign clock/status, active cover persona, active progress clocks, active Director directives count, recent ledger events, and a compact Markdown scene context brief.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "start_new_session": { "type": "boolean", "default": false, "description": "Set true (or supply title) to advance session_number and log a new session marker." },
                    "title": { "type": "string", "description": "Optional title for starting a new session." },
                    "summary": { "type": "string", "description": "Optional summary for the new session marker." },
                    "place_id": { "type": "string", "description": "Optional active place override (defaults to primary PC's current location)." },
                    "scene_text": { "type": "string", "description": "Optional latest prompt/recap text for Lorebook triggering." },
                    "perspective": { "type": "string", "default": "gm", "description": "'gm' (default), 'player', or '<character_id>'." },
                    "recent_events_limit": { "type": "integer", "default": 15, "description": "Recent ledger events to include (max 40)." },
                    "max_chars": { "type": "integer", "default": 20000, "description": "Scene Markdown budget cap (hard-capped at 26000 so total response stays <= 32 KB)." }
                }
            }
        }"#));
    v.push(parse(r#"{
            "name": "upsert_text",
            "description": "Catalog or update a story-relevant in-world Book, Scroll, Grimoire, Ritual Manual, Tablet, Journal, or Letter that characters can find, carry, read, or decipher to learn world history, spell rituals, or secrets. Automatically compiles docs/texts/<id>.md.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": { "type": "string" },
                    "title": { "type": "string" },
                    "medium": { "type": "string", "description": "book, scroll, grimoire, tablet, journal, letter, ritual-manual, inscription, codex" },
                    "subject": { "type": "string", "description": "history, spell-ritual, prophecy, technique-manual, alchemy, law, correspondence, treatise" },
                    "author": { "type": "string" },
                    "language": { "type": "string", "default": "Common" },
                    "condition": { "type": "string", "default": "Intact" },
                    "read_status": { "type": "string", "enum": ["undiscovered", "discovered_unread", "partially_read", "read", "deciphered"], "default": "undiscovered" },
                    "read_by": { "type": "array", "items": { "type": "string" } },
                    "holder_or_location_id": { "type": "string", "description": "Place slug where the text rests or character slug carrying it." },
                    "summary": { "type": "string", "description": "Outward cover/appearance description visible before reading." },
                    "content": { "type": "string", "description": "Actual readable in-world passages, ritual steps, historical accounts, or chapters (Markdown)." },
                    "mechanics_or_unlocks": { "type": "array", "items": { "type": "string" }, "description": "What reading/deciphering unlocks (rituals, techniques, secrets, clues)." },
                    "gm_notes": { "type": "string", "description": "Hidden GM notes: deciphering DC, curses, missing pages, historical bias." },
                    "keywords": { "type": "array", "items": { "type": "string" } },
                    "tags": { "type": "array", "items": { "type": "string" } },
                    "related_ids": { "type": "array", "items": { "type": "string" } },
                    "notes": { "type": "string" }
                },
                "required": ["title", "content"]
            }
        }"#));
    v.push(parse(r#"{
            "name": "get_text",
            "description": "Retrieve a Book/Scroll/StoryText by ID along with its full readable content, reading status, cross-references, and provenance log.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "text_id": { "type": "string" }
                },
                "required": ["text_id"]
            }
        }"#));
    v.push(parse(r#"{
            "name": "record_text_reading",
            "description": "Record that a character discovered, studied, read, deciphered, or moved a Book/Scroll/Ritual Manual. Updates read_by, read_status, holder_or_location_id, and condition, logging to both the text's provenance log and the reader's event log.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "text_id": { "type": "string" },
                    "reader_id": { "type": "string", "description": "Character slug or name who studied/read it." },
                    "read_status": { "type": "string", "enum": ["undiscovered", "discovered_unread", "partially_read", "read", "deciphered"] },
                    "holder_or_location_id": { "type": "string", "description": "New character carrying it or place storing it." },
                    "condition": { "type": "string" },
                    "notes": { "type": "string" }
                },
                "required": ["text_id"]
            }
        }"#));
    v.push(parse(r#"{
            "name": "search_texts",
            "description": "Multi-dimensional 'Search By' query for Books, Scrolls & Story Texts: filter by full-text query, medium (book/scroll/grimoire), subject (history/spell-ritual), author, language, condition, read_status, read_by (character), holder_or_location_id, keyword, tag, or related_to.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "text_id": { "type": "string" },
                    "query": { "type": "string" },
                    "medium": { "type": "string" },
                    "subject": { "type": "string" },
                    "author": { "type": "string" },
                    "language": { "type": "string" },
                    "condition": { "type": "string" },
                    "read_status": { "type": "string" },
                    "read_by": { "type": "string" },
                    "holder_or_location_id": { "type": "string" },
                    "keyword": { "type": "string" },
                    "tag": { "type": "string" },
                    "related_to": { "type": "string" },
                    "limit": { "type": "integer", "default": 25 }
                }
            }
        }"#));
    v.push(parse(r#"{
            "name": "search",
            "description": "ChatGPT & MCP Connector standard read-only search across all campaign documents (Characters, Places, Books/Scrolls, Lore, Index, Timeline). Returns canonical results with id, title, and url for use with `fetch`.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Search query text across campaign characters, places, books/scrolls, and world lore." }
                },
                "required": ["query"]
            }
        }"#));
    v.push(parse(r#"{
            "name": "fetch",
            "description": "ChatGPT & MCP Connector standard read-only document fetch. Pass an `id` returned by `search` (e.g., character:<slug>, place:<slug>, text:<slug>, lore:<slug>, attachment:<slug>, index:campaign, timeline:campaign) to retrieve the complete compiled Markdown document and metadata.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": { "type": "string", "description": "Unique document ID returned by `search` (or an entity slug)." }
                },
                "required": ["id"]
            }
        }"#));
    v.push(parse(r#"{
            "name": "import_attachment",
            "description": "Copy an attached file relevant to the story (map, handout, PDF, portrait, rules doc, notes, audio) into `<campaign>/docs/attachments/files/` and return a stable addressable reference (`id`, `relative_path`, `absolute_path`, `chronicle://attachments/<id>`) for future chats. Accepts `source_path` (local copy), `text_content` (inline UTF-8/Markdown), or `base64_content` (binary upload).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": { "type": "string", "description": "Optional stable slug; auto-generated from title if omitted." },
                    "title": { "type": "string" },
                    "source_path": { "type": "string", "description": "Local filesystem path of an attached document/file to copy into the campaign folder." },
                    "text_content": { "type": "string", "description": "Inline UTF-8/Markdown/JSON content when no local source_path exists." },
                    "base64_content": { "type": "string", "description": "Base64-encoded binary file content (PNG/PDF/MP3/etc.) when uploading remotely." },
                    "filename": { "type": "string", "description": "Original filename with extension (e.g., 'region-map.png', 'treaty.pdf')." },
                    "category": { "type": "string", "description": "map, handout, portrait, rules, world-doc, notes, audio, other" },
                    "mime_type": { "type": "string" },
                    "summary": { "type": "string", "description": "Concise description of what this document is and why it matters to the campaign." },
                    "extracted_notes": { "type": "string", "description": "Searchable key facts or text excerpt extracted from the file so future chats can recall it via FTS5." },
                    "visibility": { "type": "string", "enum": ["public", "rumor", "gm_secret"], "default": "public" },
                    "keywords": { "type": "array", "items": { "type": "string" } },
                    "tags": { "type": "array", "items": { "type": "string" } },
                    "related_ids": { "type": "array", "items": { "type": "string" } },
                    "notes": { "type": "string" }
                },
                "required": ["title"]
            }
        }"#));
    v.push(parse(r#"{
            "name": "get_attachment",
            "description": "Retrieve an attached reference document's addressable file path (`relative_path`, `absolute_path`, `mcp_uri`), metadata, extracted notes, provenance log, and inline text content (for text/markdown/json files).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "attachment_id": { "type": "string" },
                    "include_text_content": { "type": "boolean", "default": true }
                },
                "required": ["attachment_id"]
            }
        }"#));
    v.push(parse(r#"{
            "name": "search_attachments",
            "description": "Multi-dimensional 'Search By' query for copied/attached campaign docs & media: filter by FTS5 query, category (map/handout/portrait/rules/world-doc/audio), mime_type, visibility, keyword, tag, or related entity ID.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "attachment_id": { "type": "string" },
                    "query": { "type": "string" },
                    "category": { "type": "string" },
                    "mime_type": { "type": "string" },
                    "visibility": { "type": "string", "enum": ["public", "rumor", "gm_secret"] },
                    "keyword": { "type": "string" },
                    "tag": { "type": "string" },
                    "related_to": { "type": "string" },
                    "limit": { "type": "integer", "default": 25 }
                }
            }
        }"#));
    v.push(parse(r#"{
            "name": "create_reference_doc",
            "description": "Create a new reference file (or update/append to an existing one) in `<campaign>/docs/attachments/files/` to store pasted-in reference material, house rules, world-building dumps, or session notes with a stable addressable reference (`attachment:<id>`, `chronicle://attachments/<id>`, `docs/attachments/files/<id>.<ext>`).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": { "type": "string", "description": "Optional stable slug; auto-generated from title if omitted." },
                    "title": { "type": "string" },
                    "filename": { "type": "string", "description": "Optional filename with extension (defaults to '<id>.md')." },
                    "content": { "type": "string", "description": "Pasted-in text/Markdown/JSON/YAML content to write into the file." },
                    "append": { "type": "boolean", "default": false, "description": "If true and the file already exists, append content instead of overwriting." },
                    "category": { "type": "string", "default": "world-doc", "description": "world-doc, rules, notes, handout, map, other" },
                    "summary": { "type": "string" },
                    "extracted_notes": { "type": "string" },
                    "visibility": { "type": "string", "enum": ["public", "rumor", "gm_secret"], "default": "public" },
                    "keywords": { "type": "array", "items": { "type": "string" } },
                    "tags": { "type": "array", "items": { "type": "string" } },
                    "related_ids": { "type": "array", "items": { "type": "string" } },
                    "notes": { "type": "string" }
                },
                "required": ["title", "content"]
            }
        }"#));
    v.push(parse(r#"{
            "name": "upsert_item",
            "description": "Catalog or update a carryable RPG item (clothing, apparel, armor, weapon, tool, artifact, keepsake, book, manual, scroll, record, key, relic) with origin/maker, previous owners, current holder (character or place), significance, mechanics, optional wearable sizing/taper (`garment_measurements`, `garment_cut`, `garment_taper`), and optional linked_text_id. Automatically syncs into the holder character's inventory (preserving garment sizing/taper) and compiles docs/items/<id>.md.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": { "type": "string" },
                    "name": { "type": "string" },
                    "item_type": { "type": "string", "description": "clothing, apparel, armor, weapon, tool, artifact, keepsake, book, manual, scroll, record, relic, key, consumable, gear" },
                    "rarity_or_tier": { "type": "string" },
                    "slot": { "type": "string" },
                    "quantity": { "type": "integer", "default": 1 },
                    "equipped": { "type": "boolean", "default": false },
                    "condition_or_durability": { "type": "string", "default": "Intact" },
                    "origin_and_maker": { "type": "string", "description": "Who forged, tailored, crafted, or authored this item and where." },
                    "previous_owners": { "type": "array", "items": { "type": "string" }, "description": "Chronological list of previous owners." },
                    "current_holder_id": { "type": "string", "description": "Character slug carrying it OR place slug where it rests." },
                    "significance": { "type": "string", "description": "Why this item matters to the story, bloodlines, or sects." },
                    "properties_and_effects": { "type": "string" },
                    "description": { "type": "string" },
                    "garment_measurements": { "type": "object", "additionalProperties": { "type": "string" }, "description": "For clothing/armor: dimensional garment size map ({Shoulders, Chest, Underbust, Waist, Hips, Thigh, Inseam} -> e.g. '49 cm', '108 cm')." },
                    "garment_cut": { "type": "string", "description": "For clothing/armor: 'fitted', 'tailored', 'standard', 'relaxed', 'loose', 'stretch', or 'rigid_armor'." },
                    "garment_taper": { "type": "string", "description": "For clothing/armor: 'straight', 'boxy', 'athletic_v', 'tailored_waist', 'hourglass', 'a_line', or 'relaxed_drape'." },
                    "linked_text_id": { "type": "string", "description": "Optional StoryText slug when this carryable item is a readable book, manual, scroll, or record." },
                    "gm_notes": { "type": "string" },
                    "keywords": { "type": "array", "items": { "type": "string" } },
                    "tags": { "type": "array", "items": { "type": "string" } },
                    "related_ids": { "type": "array", "items": { "type": "string" } },
                    "notes": { "type": "string" }
                },
                "required": ["name"]
            }
        }"#));
    v.push(parse(r#"{
            "name": "get_item",
            "description": "Retrieve a cataloged carryable item's full dossier: ownership chain, significance, historical chronicle, linked book/manual text, relations, and live provenance log.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "item_id": { "type": "string" }
                },
                "required": ["item_id"]
            }
        }"#));
    v.push(parse(r#"{
            "name": "transfer_catalog_item",
            "description": "Transfer a cataloged carryable item (weapon, tool, keepsake, artifact, book, manual, scroll, record) to a new character or place. Automatically appends the former holder to previous_owners, updates character inventories, syncs any linked StoryText holder, and logs what happened to it.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "item_id": { "type": "string" },
                    "to_holder_id": { "type": "string", "description": "New character slug or place slug (omit to mark unclaimed/lost)." },
                    "equipped": { "type": "boolean" },
                    "condition_or_durability": { "type": "string" },
                    "notes": { "type": "string", "description": "What happened during the transfer (looted, gifted, stolen, damaged, repaired)." }
                },
                "required": ["item_id"]
            }
        }"#));
    v.push(parse(r#"{
            "name": "search_items",
            "description": "Multi-dimensional 'Search By' query for cataloged carryable items (weapons, tools, keepsakes, artifacts, books, manuals, records): filter by FTS5 query, item_type, rarity_or_tier, current_holder_id, previous_owner, condition, has_linked_text, keyword, tag, or related_to.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "item_id": { "type": "string" },
                    "query": { "type": "string" },
                    "item_type": { "type": "string" },
                    "rarity_or_tier": { "type": "string" },
                    "current_holder_id": { "type": "string" },
                    "previous_owner": { "type": "string" },
                    "condition": { "type": "string" },
                    "has_linked_text": { "type": "boolean" },
                    "keyword": { "type": "string" },
                    "tag": { "type": "string" },
                    "related_to": { "type": "string" },
                    "limit": { "type": "integer", "default": 25 }
                }
            }
        }"#));
    v.push(parse(r#"{
            "name": "add_entity_history",
            "description": "Record a structured historical chronicle entry for any Place, Establishment (tavern/guild/academy/temple), Sect/Faction, Carryable Item (weapon/tool/keepsake/book/manual/record), Lore entry, or Character. Rendered directly into that entity's compiled Markdown doc under '## Historical Chronicle'.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "entity_id": { "type": "string", "description": "Slug or name of the place, establishment, sect, faction, item, text, or character." },
                    "entity_kind": { "type": "string", "enum": ["place", "establishment", "sect", "faction", "item", "text", "character", "lore"], "default": "place" },
                    "era_or_date": { "type": "string", "description": "Historical era, year, or timeframe (e.g. 'First Age Y12', '300 years ago')." },
                    "sort_order": { "type": "integer", "default": 0, "description": "Chronological ordering integer (lower sorts earlier)." },
                    "title": { "type": "string" },
                    "details": { "type": "string", "description": "What happened historically, who was involved, and its aftermath." },
                    "significance": { "type": "string", "description": "Why this historical event still matters today." },
                    "related_ids": { "type": "array", "items": { "type": "string" } },
                    "visibility": { "type": "string", "enum": ["public", "rumor", "gm_secret"], "default": "public" }
                },
                "required": ["entity_id", "title", "details"]
            }
        }"#));
    v.push(parse(r#"{
            "name": "search_histories",
            "description": "Multi-dimensional 'Search By' query across recorded Historical Chronicles for places, establishments, sects, factions, items, books/manuals, and characters.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string" },
                    "entity_id": { "type": "string" },
                    "entity_kind": { "type": "string", "description": "place, establishment, sect, faction, item, text, character, lore" },
                    "era_or_date": { "type": "string" },
                    "visibility": { "type": "string", "enum": ["public", "rumor", "gm_secret"] },
                    "related_to": { "type": "string" },
                    "limit": { "type": "integer", "default": 40 }
                }
            }
        }"#));
    v.push(parse(r#"{
            "name": "diagnose_campaign",
            "description": "Run a full campaign diagnostic & integrity audit: verifies SHA-256 ledger, detects mislabeled entities placed in the wrong register (e.g., books/items/places/characters/histories filed under lore), finds dangling references, history kind mismatches, unsynced carryable texts/inventories, duplicate names/slugs, missing attachment files, and orphaned compiled .md docs — returning exact suggested_tool + suggested_args fixes.",
            "inputSchema": { "type": "object", "properties": {} }
        }"#));
    v.push(parse(r#"{
            "name": "update_character_baseline",
            "description": "Edit typos or mislabeled profile fields on an existing character baseline (name, title, kind, origin, archetype, faction, appearance, personality, backstory, tags, notes) with full audit logging and automatic Markdown recompilation.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "character_id": { "type": "string" },
                    "name": { "type": "string" },
                    "title": { "type": "string" },
                    "kind": { "type": "string" },
                    "origin": { "type": "string" },
                    "archetype": { "type": "string" },
                    "faction": { "type": "string" },
                    "appearance": { "type": "string" },
                    "personality": { "type": "string" },
                    "backstory": { "type": "string" },
                    "tags": { "type": "array", "items": { "type": "string" } },
                    "notes": { "type": "string" },
                    "reason": { "type": "string" }
                },
                "required": ["character_id"]
            }
        }"#));
    v.push(parse(r#"{
            "name": "update_place_baseline",
            "description": "Edit typos or mislabeled baseline fields on an existing place or establishment (name, place_type, parent_place, terrain, climate, seasonal_profiles, description, tags, notes) with full audit logging and automatic Markdown recompilation.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "place_id": { "type": "string" },
                    "name": { "type": "string" },
                    "place_type": { "type": "string" },
                    "parent_place": { "type": "string" },
                    "terrain": { "type": "string" },
                    "climate": { "type": "string" },
                    "seasonal_profiles": { "type": "object", "additionalProperties": { "type": "string" } },
                    "description": { "type": "string" },
                    "tags": { "type": "array", "items": { "type": "string" } },
                    "notes": { "type": "string" },
                    "reason": { "type": "string" }
                },
                "required": ["place_id"]
            }
        }"#));
    v.push(parse(r#"{
            "name": "update_entity_history",
            "description": "Edit an existing Historical Chronicle entry by history_id: fix mislabeled entity_id, entity_kind, era_or_date, sort_order, title, details, significance, visibility, or related_ids.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "history_id": { "type": "integer" },
                    "entity_id": { "type": "string" },
                    "entity_kind": { "type": "string", "enum": ["place", "establishment", "sect", "faction", "item", "text", "character", "lore"] },
                    "era_or_date": { "type": "string" },
                    "sort_order": { "type": "integer" },
                    "title": { "type": "string" },
                    "details": { "type": "string" },
                    "significance": { "type": "string" },
                    "visibility": { "type": "string", "enum": ["public", "rumor", "gm_secret"] },
                    "related_ids": { "type": "array", "items": { "type": "string" } },
                    "reason": { "type": "string" }
                },
                "required": ["history_id"]
            }
        }"#));
    v.push(parse(r#"{
            "name": "reclassify_entity",
            "description": "Move or migrate a mislabeled record to the right Chronicle register (e.g., lore -> text/item/place/character/history, item -> text, text -> lore/item, attachment -> lore/text, history -> lore). Preserves content/tags/keywords/links, removes the old entry (unless keep_source: true), prunes stale .md files, and logs an audit event.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "from_register": { "type": "string", "enum": ["lore", "text", "item", "attachment", "history"] },
                    "entity_id": { "type": "string", "description": "Source slug (or integer string for history)." },
                    "to_register": { "type": "string", "enum": ["lore", "text", "item", "place", "character", "history"] },
                    "new_id": { "type": "string", "description": "Optional new slug in the destination register." },
                    "keep_source": { "type": "boolean", "default": false },
                    "overrides": { "type": "object", "description": "Optional destination fields (e.g. medium, subject, item_type, place_type, target_entity_id, target_entity_kind, era_or_date)." },
                    "reason": { "type": "string" }
                },
                "required": ["from_register", "entity_id", "to_register"]
            }
        }"#));
    v.push(parse(r#"{
            "name": "rename_or_merge_entity",
            "description": "Rename an entity's slug OR merge a duplicate entity (old_id) into a canonical target (new_id, with allow_merge: true) within the same register. Automatically rewrites all cross-references across relations, histories, lore, texts, items, attachments, clocks, routes, factions, and character locations, and prunes stale .md docs.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "register": { "type": "string", "enum": ["character", "place", "lore", "text", "item", "attachment", "faction"] },
                    "old_id": { "type": "string" },
                    "new_id": { "type": "string" },
                    "allow_merge": { "type": "boolean", "default": false },
                    "reason": { "type": "string" }
                },
                "required": ["register", "old_id", "new_id"]
            }
        }"#));
    v.push(parse(r#"{
            "name": "delete_entity",
            "description": "Cleanly delete a miscreated, duplicate, or obsolete record from any register (character, place, lore, text, item, history, attachment, clock, faction), optionally removing dangling Knowledge Graph relations and stale compiled .md docs.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "register": { "type": "string", "enum": ["character", "place", "lore", "text", "item", "history", "attachment", "clock", "faction"] },
                    "entity_id": { "type": "string" },
                    "remove_backing_file": { "type": "boolean", "default": false, "description": "For attachments: also delete the copied file under docs/attachments/files/." },
                    "cleanup_relations": { "type": "boolean", "default": true },
                    "reason": { "type": "string" }
                },
                "required": ["register", "entity_id"]
            }
        }"#));
    v.push(parse(r#"{
            "name": "cleanup_campaign",
            "description": "Run safe automated campaign hygiene: prune orphaned compiled .md docs, sync carryable books/texts into catalog_items & character inventories, deduplicate tags/keywords/links/previous_owners, and normalize visibility/read_status/entity_kind casing. Defaults to dry_run: true for safe preview.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "dry_run": { "type": "boolean", "default": true, "description": "Set false to apply all safe cleanup actions." }
                }
            }
        }"#));
    v.push(parse(r#"{
            "name": "update_campaign_meta",
            "description": "Update campaign-level metadata (name, description, ruleset_notes) and/or world clock settings (era, year, season, day, hour, minute, days_per_season, seasons, global_weather) with audit logging.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "name": { "type": "string" },
                    "description": { "type": "string" },
                    "ruleset_notes": { "type": "string" },
                    "append_ruleset_notes": { "type": "string", "description": "Append a standing protocol/rule to campaign ruleset_notes without overwriting existing notes." },
                    "era": { "type": "string" },
                    "year": { "type": "integer" },
                    "season": { "type": "string" },
                    "day": { "type": "integer" },
                    "hour": { "type": "integer" },
                    "minute": { "type": "integer" },
                    "days_per_season": { "type": "integer" },
                    "seasons": { "type": "array", "items": { "type": "string" } },
                    "global_weather": { "type": "string" },
                    "reason": { "type": "string" }
                }
            }
        }"#));
    v.push(parse(r#"{
            "name": "get_lore",
            "description": "Get a single World-Building / Lore entry by lore_id along with its Historical Chronicle entries, Knowledge Graph relations, and event log.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "lore_id": { "type": "string" }
                },
                "required": ["lore_id"]
            }
        }"#));
    v.push(parse(r#"{
            "name": "update_attachment",
            "description": "Edit metadata on an existing attached reference doc (title, category, summary, extracted_notes, visibility, keywords, tags, related_ids) without re-uploading the backing file.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "attachment_id": { "type": "string" },
                    "title": { "type": "string" },
                    "category": { "type": "string" },
                    "summary": { "type": "string" },
                    "extracted_notes": { "type": "string" },
                    "visibility": { "type": "string", "enum": ["public", "rumor", "gm_secret"] },
                    "keywords": { "type": "array", "items": { "type": "string" } },
                    "tags": { "type": "array", "items": { "type": "string" } },
                    "related_ids": { "type": "array", "items": { "type": "string" } },
                    "reason": { "type": "string" }
                },
                "required": ["attachment_id"]
            }
        }"#));
    v.push(parse(r#"{
            "name": "backup_campaign",
            "description": "Flush SQLite WAL and write a timestamped safety backup copy of campaign.db before performing major reorganizations or edits (also returns available backups).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "label": { "type": "string", "default": "manual", "description": "Short label included in the backup filename (e.g. 'before-reorg')." }
                }
            }
        }"#));
    v.push(parse(r#"{
            "name": "restore_backup",
            "description": "List available campaign.backup-*.db snapshots (when backup_filename is omitted) OR restore the entire campaign database bit-for-bit from a chosen backup snapshot (automatically saves a pre-restore safety backup first, recompiles docs, and prunes stale .md files).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "backup_filename": { "type": "string", "description": "Bare backup filename (e.g. 'campaign.backup-before-audit-20261121.db'). Omit to list all available backups." }
                }
            }
        }"#));
    v.push(parse(r#"{
            "name": "read_campaign_file",
            "description": "Read any campaign attachment (`attachment:<id>`), readable story text (`text:<id>`), lore entry (`lore:<id>`), or compiled Markdown doc (`doc:INDEX.md`, `doc:characters/aria.md`, `doc:attachments/files/...`) VERBATIM in exact UTF-8 character chunks (default 6000 chars/chunk, zero compression or summarization). When `has_more` is true, call again with the returned `next_call` arguments to retrieve the complete file verbatim. Pass `list: true` to list all readable campaign files.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "target": { "type": "string", "description": "Target specifier: 'attachment:<id>', 'text:<id>', 'lore:<id>', 'doc:<relative_path>', or 'list'." },
                    "attachment_id": { "type": "string", "description": "Shorthand for target='attachment:<id>'." },
                    "text_id": { "type": "string", "description": "Shorthand for target='text:<id>'." },
                    "lore_id": { "type": "string", "description": "Shorthand for target='lore:<id>'." },
                    "doc_path": { "type": "string", "description": "Shorthand for target='doc:<relative_path>' inside campaign docs/." },
                    "list": { "type": "boolean", "description": "Set true to list all readable attachments, texts, and docs/ files." },
                    "offset_chars": { "type": "integer", "default": 0, "description": "Zero-based UTF-8 character offset for verbatim pagination." },
                    "chunk_chars": { "type": "integer", "default": 6000, "description": "Exact characters per chunk (500..=16000; default 6000 avoids client redaction/compression)." },
                    "gm_override": { "type": "boolean", "default": false, "description": "For GM-only inspection of unread StoryTexts." }
                }
            }
        }"#));
    v.push(parse(r#"{
            "name": "upsert_ruleset_profile",
            "description": "Define or update a campaign check resolution profile ('roll_over', 'roll_under', 'dice_pool', 'step_dice') with built-in D20/D&D 5e ability-score modifier conversion (`stat_modifier_mode`), standard 18-skill table (`skill_table`), progressive Skill XP curve (`xp_curve`), grounded DC rubric (`dc_rubric`: 5/10/15/20/25/30) + situational DC factors (`dc_factors`), and automatic Skill XP awards (`auto_skill_xp`). Pass `preset: 'dnd5e' | 'cultivation_d20' | 'pbta_2d6' | 'brp_d100'` for one-call setup, or `list: true` to inspect profiles.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "list": { "type": "boolean", "description": "Set true to list all saved ruleset profiles plus the built-in default (including full skill_table, xp_curve, and dc_rubric)." },
                    "preset": { "type": "string", "enum": ["dnd5e", "cultivation_d20", "pbta_2d6", "brp_d100"], "description": "Optional one-call ruleset preset." },
                    "id": { "type": "string", "description": "Profile slug (e.g. 'default', 'mortal-2d6', 'brp-d100')." },
                    "name": { "type": "string" },
                    "description": { "type": "string" },
                    "resolution_mode": { "type": "string", "enum": ["roll_over", "roll_under", "dice_pool", "step_dice"], "default": "roll_over" },
                    "base_dice": { "type": "string", "default": "1d20" },
                    "stat_modifier_mode": { "type": "string", "enum": ["auto_dnd5e", "dnd5e", "direct"], "default": "auto_dnd5e", "description": "How character stat scores convert to modifiers: 'dnd5e' applies floor((score-10)/2); 'auto_dnd5e' converts scores >= 6 via floor((score-10)/2) and uses small modifiers directly; 'direct' uses raw value." },
                    "advantage_dice": { "type": "string" },
                    "disadvantage_dice": { "type": "string" },
                    "crit_success_natural": { "type": "integer" },
                    "crit_failure_natural": { "type": "integer" },
                    "crit_margin": { "type": "integer" },
                    "partial_band_margin": { "type": "integer" },
                    "pbta_full_success_at": { "type": "integer" },
                    "pbta_partial_success_at": { "type": "integer" },
                    "pool_success_threshold": { "type": "integer" },
                    "rank_bonuses": { "type": "object", "additionalProperties": { "type": "integer" } },
                    "condition_penalties": { "type": "object", "additionalProperties": { "type": "integer" } },
                    "skill_table": { "type": "object", "description": "Map of skill slug -> { name, governing_stat, category, description } (defaults to standard 18 D&D skills; add custom campaign skills here)." },
                    "xp_curve": { "type": "array", "description": "Ordered Skill XP thresholds [{ rank, min_xp, bonus }]." },
                    "dc_rubric": { "type": "object", "additionalProperties": { "type": "integer" }, "description": "Grounded difficulty ladder (trivial=5, easy=10, moderate=15, hard=20, very_hard=25, nearly_impossible=30)." },
                    "dc_factors": { "type": "object", "additionalProperties": { "type": "integer" }, "description": "Named situational DC adjustments (rushed=+2, proper_tools=-2, darkness=+3, etc.)." },
                    "auto_skill_xp": { "type": "boolean", "default": true },
                    "auto_hydrate": { "type": "boolean", "default": true },
                    "critical_effect_table": { "type": "string", "description": "Optional random table ID auto-drawn on critical_success." },
                    "fumble_effect_table": { "type": "string", "description": "Optional random table ID auto-drawn on critical_failure." },
                    "fail_forward_table": { "type": "string", "description": "Optional random table ID auto-drawn on ordinary failure for fail-forward complications." }
                }
            }
        }"#));
    v.push(parse(r#"{
            "name": "resolve_check",
            "description": "Resolve a structured action check (e.g. 1d20 + ability modifier + growing skill proficiency + gear/injuries/weather; totals naturally exceed 20). Supply either explicit `difficulty` OR grounded `dc_tier` (trivial/easy/moderate/hard/very_hard/nearly_impossible) + `dc_factors` for an auditable `dc_breakdown`. When `skill` is provided without `stat`, automatically hydrates the skill's governing ability modifier from the ruleset's skill_table and awards difficulty-scaled Skill XP on live checks.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "actor_id": { "type": "string", "description": "Character slug or name performing the action." },
                    "action": { "type": "string", "description": "Concrete action attempted (e.g. 'Pick the magistrate archive lock')." },
                    "difficulty": { "type": "integer", "description": "Explicit target DC (optional if `dc_tier` is provided)." },
                    "dc_tier": { "type": "string", "enum": ["trivial", "easy", "moderate", "hard", "very_hard", "nearly_impossible"], "description": "Grounded difficulty tier from RulesetProfile.dc_rubric (5/10/15/20/25/30) instead of picking an arbitrary DC." },
                    "dc_factors": { "type": "array", "description": "Optional situational DC adjustments: named strings ('rushed', 'improvised_tools', 'darkness', 'proper_tools', 'assisted', 'prepared') or custom { label, delta, reason } objects." },
                    "profile": { "type": "string", "default": "default", "description": "Ruleset profile ID (defaults to campaign 'default')." },
                    "stat": { "type": "string", "description": "Optional stat name (auto-hydrated from skill's governing_stat when omitted; scores convert via floor((score-10)/2))." },
                    "skill": { "type": "string", "description": "Optional skill name (character sheet OR standard ruleset skill_table; untrained skills use governing stat + 0 and still earn practice XP)." },
                    "technique": { "type": "string", "description": "Optional character technique name to auto-hydrate." },
                    "progression_track": { "type": "string", "description": "Optional progression track ID/name (e.g. 'qi-cultivation', 'body-tempering', 'character-level') whose modifier applies to this check." },
                    "equipment": { "type": "array", "items": { "type": "string" }, "description": "Optional specific carried items to factor in (including durability penalties)." },
                    "modifier": { "type": "integer", "default": 0, "description": "Additional manual modifier." },
                    "situational_modifiers": { "type": "array", "items": { "type": "object", "properties": { "source": { "type": "string" }, "value": { "type": "integer" }, "category": { "type": "string" }, "notes": { "type": "string" } }, "required": ["source", "value"] } },
                    "advantage": { "type": "string", "enum": ["none", "advantage", "disadvantage"], "default": "none" },
                    "dice_override": { "type": "string", "description": "Optional override dice expression." },
                    "auto_hydrate": { "type": "boolean" },
                    "award_skill_xp": { "type": "boolean", "description": "Override whether this live skill check awards difficulty-scaled Skill XP (defaults to profile.auto_skill_xp)." },
                    "stakes": { "type": "string", "description": "Explicit stakes at risk on failure/success." },
                    "seed": { "type": "integer", "description": "Optional deterministic RNG seed." },
                    "dry_run": { "type": "boolean", "default": false, "description": "Preview DC breakdown, itemized modifiers, and success odds WITHOUT rolling or logging." },
                    "strict_validation": { "type": "boolean", "default": false },
                    "log_to_ledger": { "type": "boolean", "default": true },
                    "causal_event_ids": { "type": "array", "items": { "type": "integer" } },
                    "visibility": { "type": "string", "enum": ["public", "witnessed_only", "gm_secret"], "default": "public" }
                },
                "required": ["action"]
            }
        }"#));
    v.push(parse(r#"{
            "name": "resolve_contest",
            "description": "Resolve an opposed / contested check between 2+ participants (grappling, stealth vs perception, persuasion vs resistance, pursuit, cultivation contests) with auto-hydrated modifiers, deterministic derived seeds, tie-breakers, margins, and ledger recording.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "action": { "type": "string", "description": "What is being contested (e.g. 'Sneak past camp sentries')." },
                    "profile": { "type": "string", "default": "default" },
                    "participants": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "actor_id": { "type": "string" },
                                "role": { "type": "string" },
                                "stat": { "type": "string" },
                                "skill": { "type": "string" },
                                "technique": { "type": "string" },
                                "equipment": { "type": "array", "items": { "type": "string" } },
                                "modifier": { "type": "integer", "default": 0 },
                                "advantage": { "type": "string", "enum": ["none", "advantage", "disadvantage"], "default": "none" },
                                "auto_hydrate": { "type": "boolean" }
                            },
                            "required": ["actor_id"]
                        }
                    },
                    "initiator": { "type": "object", "description": "Optional shorthand instead of participants[0]." },
                    "defender": { "type": "object", "description": "Optional shorthand instead of participants[1]." },
                    "tie_breaker": { "type": "string", "enum": ["higher_modifier", "defender", "draw"], "default": "higher_modifier" },
                    "stakes": { "type": "string" },
                    "seed": { "type": "integer" },
                    "strict_validation": { "type": "boolean", "default": false, "description": "When true, return an error if any participant references an unknown stat, skill, technique, or equipment item (otherwise returns explicit warnings)." },
                    "log_to_ledger": { "type": "boolean", "default": true },
                    "causal_event_ids": { "type": "array", "items": { "type": "integer" } },
                    "visibility": { "type": "string", "enum": ["public", "witnessed_only", "gm_secret"], "default": "public" }
                },
                "required": ["action"]
            }
        }"#));
    v.push(parse(r#"{
            "name": "upsert_random_table",
            "description": "Create or version-update a persistent random table (loot, encounters, travel, rumors, wilderness, settlement, cultivation, social) supporting weights, dice ranges, context conditions, dynamic weight multipliers, inline dice templates ('{{2d6}} coins'), nested subtables, and loot templates. Pass list=true or get_table_id to inspect tables.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "list": { "type": "boolean" },
                    "get_table_id": { "type": "string" },
                    "id": { "type": "string" },
                    "name": { "type": "string" },
                    "category": { "type": "string", "description": "loot | encounters | travel | rumors | npc_activities | wilderness | settlement | cultivation | social" },
                    "description": { "type": "string" },
                    "context": { "type": "array", "items": { "type": "string" } },
                    "dice": { "type": "string", "description": "Optional dice expression for range-based tables (e.g. '1d100')." },
                    "is_loot_table": { "type": "boolean", "description": "Auto-true when category=='loot'; draws create Staged Discovery Receipts instead of auto-granting items." },
                    "entries": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "id": { "type": "string" },
                                "result": { "type": "string" },
                                "weight": { "type": "integer" },
                                "range": { "type": "array", "items": { "type": "integer" }, "minItems": 2, "maxItems": 2 },
                                "rarity": { "type": "string", "default": "common" },
                                "conditions": { "type": "object" },
                                "weight_multipliers": { "type": "array", "items": { "type": "object" } },
                                "subtable_id": { "type": "string" },
                                "loot_template": { "type": "object" },
                                "notes": { "type": "string" }
                            },
                            "required": ["result"]
                        }
                    }
                }
            }
        }"#));
    v.push(parse(r#"{
            "name": "draw_random_table",
            "description": "Draw 1+ results from a persistent random table using live context filtering (auto-hydrates current season, place weather/type/tags), dynamic weight multipliers, stateful cross-session without-replacement decks, nested subtables, and deterministic seeds. Loot tables create a Staged Discovery Receipt without auto-granting items to any character.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "table_id": { "type": "string" },
                    "context": {
                        "type": "object",
                        "properties": {
                            "location": { "type": "string" },
                            "place_type": { "type": "string" },
                            "season": { "type": "string" },
                            "weather": { "type": "string" },
                            "party": { "type": "array", "items": { "type": "string" } },
                            "tags": { "type": "array", "items": { "type": "string" } },
                            "threat_level": { "type": "integer" },
                            "source_description": { "type": "string", "description": "Specific container/source (e.g. 'Salt merchant cart on Old Imperial Road')." }
                        }
                    },
                    "count": { "type": "integer", "default": 1 },
                    "replacement": { "type": "boolean", "default": true, "description": "Set false for persistent without-replacement deck draws across turns/sessions." },
                    "deck_scope": { "type": "string", "description": "Optional deck scope key (defaults to location or 'global')." },
                    "reset_deck": { "type": "boolean", "default": false },
                    "seed": { "type": "integer" },
                    "stage_discovery": { "type": "boolean", "description": "Force staging a discovery receipt even for non-loot tables." },
                    "log_to_ledger": { "type": "boolean", "default": true },
                    "causal_event_ids": { "type": "array", "items": { "type": "integer" } }
                },
                "required": ["table_id"]
            }
        }"#));
    v.push(parse(r#"{
            "name": "claim_discovery",
            "description": "Atomically claim GM-approved items from a Staged Discovery Receipt (created by draw_random_table on a loot table) into a character's inventory and CatalogItem codex with full provenance. Prevents double-claiming. Pass list_pending=true to view unclaimed discoveries.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "list_pending": { "type": "boolean" },
                    "status": { "type": "string", "enum": ["pending", "partially_claimed", "claimed", "expired"] },
                    "discovery_id": { "type": "string" },
                    "claimant_id": { "type": "string", "description": "Character receiving the claimed items." },
                    "item_indices": { "type": "array", "items": { "type": "integer" }, "description": "Specific item indices from the discovery receipt to claim (omit to claim all remaining unclaimed items)." },
                    "create_catalog_items": { "type": "boolean", "default": true },
                    "notes": { "type": "string" }
                }
            }
        }"#));
    v.push(parse(r#"{
            "name": "manage_encounter",
            "description": "Unified encounter & initiative manager supporting BOTH combat and non-combat encounters (negotiations, pursuits, survival, cultivation contests). Actions: start | act | advance_turn | update_participant | get | list | end. Syncs resource/condition deltas directly to live characters and compiles docs/encounters/<id>.md.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "action": { "type": "string", "enum": ["start", "act", "advance_turn", "update_participant", "morale_check", "get", "list", "end"] },
                    "encounter_id": { "type": "string" },
                    "side": { "type": "string", "description": "Participant side for action='morale_check' (e.g. 'hostile')." },
                    "threshold": { "type": "integer", "description": "2d6 morale threshold (2-12; rolls above this break morale)." },
                    "faction_id": { "type": "string", "description": "Optional faction ID whose morale (0-100) derives the 2d6 morale threshold." },
                    "reason": { "type": "string", "description": "Trigger reason for morale_check (e.g. 'Leader defeated')." },
                    "title": { "type": "string" },
                    "encounter_type": { "type": "string", "default": "combat", "description": "combat | negotiation | pursuit | survival | cultivation_contest | stealth" },
                    "location_id": { "type": "string" },
                    "participants": { "type": "array", "items": { "type": "object" } },
                    "participant": { "type": "object", "description": "Used with action='update_participant'." },
                    "initiative_dice": { "type": "string", "description": "Optional dice expression to auto-roll initiative added to each participant's base initiative (e.g. '1d20')." },
                    "zones": { "type": "array", "items": { "type": "string" } },
                    "environmental_notes": { "type": "string" },
                    "actor_id": { "type": "string" },
                    "action_type": { "type": "string", "enum": ["action", "reaction", "movement", "free"], "default": "action" },
                    "description": { "type": "string" },
                    "target_ids": { "type": "array", "items": { "type": "string" } },
                    "new_position": { "type": "string" },
                    "new_range_band": { "type": "string" },
                    "resource_deltas": { "type": "array", "items": { "type": "object", "properties": { "character_id": { "type": "string" }, "resource": { "type": "string" }, "delta": { "type": "integer" } } } },
                    "add_conditions": { "type": "array", "items": { "type": "object" } },
                    "remove_conditions": { "type": "array", "items": { "type": "object" } },
                    "advance_turn": { "type": "boolean", "default": false },
                    "advance_world_minutes": { "type": "integer" },
                    "causal_event_ids": { "type": "array", "items": { "type": "integer" } },
                    "status": { "type": "string" },
                    "outcome": { "type": "string" },
                    "aftermath": { "type": "string" },
                    "seed": { "type": "integer" }
                },
                "required": ["action"]
            }
        }"#));
    v.push(parse(r#"{
            "name": "update_character_profile",
            "description": "Set or merge structured Identity, Physical (constitution, body_tempering, disabilities, AND nested avatar fields: avatar_summary, appearance_stage, height, weight, baseline_height, baseline_weight, body_type_or_build, silhouette, posture_and_gait, proportions_summary, clothing_fit, measurements, baseline_measurements, face_shape_and_features, eyes, skin_tone_and_texture, hair, facial_hair, voice_and_speech, scent_or_aura, visual_prompt_anchor, record_checkpoint), Psychological/Autonomy drivers, and prioritized structured_goals. STYLE RULE: Write live observable avatar fields in concise, concrete, absolute present-tense (stranger's-eye view, ZERO comparative phrases like 'formerly' or 'relative to Day-1'); store starting numbers in `baseline_measurements` and current numbers in `measurements` so Chronicle auto-computes deltas in GM POV. Pass get_only=true to read.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "character_id": { "type": "string" },
                    "get_only": { "type": "boolean" },
                    "aliases": { "type": "array", "items": { "type": "string" } },
                    "age_or_birthdate": { "type": "string" },
                    "occupation": { "type": "string" },
                    "social_class": { "type": "string" },
                    "body_constitution": { "type": "string" },
                    "body_tempering": { "type": "string" },
                    "avatar": { "type": "object", "description": "Optional partial nested AvatarProfile object (deep-merged without wiping unpassed fields)." },
                    "avatar_summary": { "type": "string", "description": "Concise, concrete, absolute present-tense stranger's-eye appearance (no comparative history)." },
                    "appearance_stage": { "type": "string", "description": "Optional progression stage tag for transforming bodies (e.g. 'Layer 5/9 — Low-Gradient Flow')." },
                    "height": { "type": "string" },
                    "weight": { "type": "string" },
                    "baseline_height": { "type": "string" },
                    "baseline_weight": { "type": "string" },
                    "body_type_or_build": { "type": "string" },
                    "silhouette": { "type": "string" },
                    "posture_and_gait": { "type": "string" },
                    "proportions_summary": { "type": "string" },
                    "clothing_fit": { "type": "string", "description": "Concise present-tense observation of how current clothing sits and drapes." },
                    "perceived_change_note": { "type": "string", "description": "Optional 1-sentence player-safe subjective note of ongoing physical drift (shown in Player/PC & GM POVs, hidden from strangers/NPCs; zero GM spoilers)." },
                    "transformation_trajectory": { "type": "string", "description": "Optional GM-only active transformation vector & next-stage trigger/recipe (shown ONLY in GM POV and echoed automatically when manage_progression advances a stage)." },
                    "measurements": { "type": "object", "additionalProperties": { "type": "string" }, "description": "CURRENT measurements map (canonical keys -> clean scalar values like '88 cm'; set '' to delete or pass replace_measurements=true)." },
                    "replace_measurements": { "type": "boolean" },
                    "baseline_measurements": { "type": "object", "additionalProperties": { "type": "string" }, "description": "BASELINE (Day-1 / pre-transformation) measurements map for auto-computed deltas." },
                    "replace_baseline_measurements": { "type": "boolean" },
                    "record_checkpoint": { "type": "object", "description": "Optional transformation checkpoint snapshot ({stage, world_time?, summary, height?, weight?, measurements?})." },
                    "face_shape_and_features": { "type": "string" },
                    "eyes": { "type": "string" },
                    "skin_tone_and_texture": { "type": "string" },
                    "hair": { "type": "string" },
                    "facial_hair": { "type": "string" },
                    "voice_and_speech": { "type": "string" },
                    "scent_or_aura": { "type": "string" },
                    "visual_prompt_anchor": { "type": "string" },
                    "temperament": { "type": "string" },
                    "long_term_motivations": { "type": "array", "items": { "type": "string" } },
                    "values_and_principles": { "type": "array", "items": { "type": "string" } },
                    "fears": { "type": "array", "items": { "type": "string" } },
                    "loyalties": { "type": "array", "items": { "type": "string" } },
                    "ambitions": { "type": "array", "items": { "type": "string" } },
                    "commitments": { "type": "array", "items": { "type": "string" } },
                    "secrets": { "type": "array", "items": { "type": "string" } },
                    "habits": { "type": "array", "items": { "type": "string" } },
                    "quirks": { "type": "array", "items": { "type": "string" }, "description": "Observable quirks, tells, or speech/body mannerisms." },
                    "likes": { "type": "array", "items": { "type": "string" }, "description": "Personal tastes, favorite foods/teas/crafts, or pleasures." },
                    "dislikes": { "type": "array", "items": { "type": "string" }, "description": "Pet peeves, aversions, or sensory/social irritants." },
                    "risk_tolerance": { "type": "string", "enum": ["cautious", "measured", "bold", "reckless"] },
                    "stress": { "type": "integer" },
                    "morale": { "type": "integer" },
                    "current_plans": { "type": "array", "items": { "type": "string" } },
                    "upsert_goal": { "type": "object", "description": "Upsert a single StructuredGoal ({goal_id, description, priority, progress, target, deadline, resources_required, known_to, status, notes})." },
                    "structured_goals": { "type": "array", "items": { "type": "object" } }
                },
                "required": ["character_id"]
            }
        }"#));
    v.push(parse(r#"{
            "name": "record_knowledge",
            "description": "Record a world fact, rumor, or secret in the Epistemic Knowledge Graph along with per-actor beliefs (stance: observed|testimony|documented|rumor|inferred|suspected|disbelieved|misinformed|concealing; confidence 0..100; optional perceived_claim for partial/distorted observation!). Supports supersedes_claim_id to automatically flag outdated beliefs.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "claim_id": { "type": "string" },
                    "subject": { "type": "string", "description": "Entity ID or topic this claim is about." },
                    "claim": { "type": "string", "description": "Canonical statement of the fact or circulating rumor." },
                    "truth_status": { "type": "string", "enum": ["true", "false", "partial", "unverified"], "default": "true" },
                    "visibility": { "type": "string", "enum": ["public", "local", "restricted", "gm_secret"], "default": "restricted" },
                    "source": { "type": "string" },
                    "source_event_id": { "type": "integer" },
                    "supersedes_claim_id": { "type": "string", "description": "Marks an older claim outdated for actors who have not learned this update." },
                    "known_by": { "type": "array", "items": { "type": "string" }, "description": "Shorthand list of actor IDs who hold this claim." },
                    "disbelieved_by": { "type": "array", "items": { "type": "string" } },
                    "stance": { "type": "string", "enum": ["observed", "testimony", "documented", "rumor", "inferred", "suspected", "disbelieved", "misinformed", "concealing"], "default": "observed" },
                    "confidence": { "type": "integer", "default": 80 },
                    "perceived_claim": { "type": "string", "description": "Partial or distorted version actually believed by known_by actors." },
                    "concealing": { "type": "boolean", "default": false },
                    "beliefs": { "type": "array", "items": { "type": "object" }, "description": "Explicit per-actor ActorBelief records for fine-grained mixed stances/partial truths." },
                    "tags": { "type": "array", "items": { "type": "string" } },
                    "related_ids": { "type": "array", "items": { "type": "string" } },
                    "causal_event_ids": { "type": "array", "items": { "type": "integer" } }
                },
                "required": ["subject", "claim"]
            }
        }"#));
    v.push(parse(r#"{
            "name": "propagate_knowledge",
            "description": "Spread a knowledge claim from a source actor (or rumor mill) to recipient actors with confidence decay, optional distortion, and deception tracking. Enforces epistemic honesty: a source actor cannot truthfully spread a claim they do not know (unless deceptive=true).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "claim_id": { "type": "string" },
                    "from_actor_id": { "type": "string" },
                    "to_actor_ids": { "type": "array", "items": { "type": "string" } },
                    "stance": { "type": "string" },
                    "confidence_decay": { "type": "integer", "default": 15 },
                    "distorted_claim": { "type": "string", "description": "Optional drift/distortion as the rumor passes along." },
                    "deceptive": { "type": "boolean", "default": false },
                    "notes": { "type": "string" }
                },
                "required": ["claim_id", "to_actor_ids"]
            }
        }"#));
    v.push(parse(r#"{
            "name": "search_knowledge",
            "description": "Query the Epistemic Knowledge Graph: what a specific actor knows (actor_id), what they do NOT know yet (not_known_by blind-spot finder!), by subject, stance, truth_status, visibility, min_confidence, or FTS5 query.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string" },
                    "actor_id": { "type": "string" },
                    "not_known_by": { "type": "string", "description": "Return claims this actor does NOT know (blind-spot query)." },
                    "subject": { "type": "string" },
                    "stance": { "type": "string" },
                    "truth_status": { "type": "string" },
                    "visibility": { "type": "string" },
                    "min_confidence": { "type": "integer" },
                    "include_outdated": { "type": "boolean", "default": true },
                    "limit": { "type": "integer", "default": 30 }
                }
            }
        }"#));
    v.push(parse(r#"{
            "name": "manage_faction",
            "description": "Dedicated first-class Factions & Institutions register (separate from lore). Actions: create | update | get | list | add_member | remove_member | modify_resource | promote_from_lore. Tracks baseline identity, capacity_tier, roster/ranks, territory, resource pools, reputation, structured objectives, morale, and internal conflicts; compiles docs/factions/<id>.md.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "action": { "type": "string", "enum": ["create", "update", "get", "list", "add_member", "remove_member", "modify_resource", "promote_from_lore"] },
                    "id": { "type": "string" },
                    "faction_id": { "type": "string" },
                    "name": { "type": "string" },
                    "faction_type": { "type": "string" },
                    "capacity_tier": { "type": "string", "description": "Realistic scale, e.g. 'micro-band (9 mortals)', 'local-guild', 'regional-sect'." },
                    "origins": { "type": "string" },
                    "leadership_model": { "type": "string" },
                    "ideology": { "type": "string" },
                    "leader_id": { "type": "string" },
                    "members": { "type": "array", "items": { "type": "object" } },
                    "territory": { "type": "array", "items": { "type": "string" } },
                    "resources": { "type": "object", "additionalProperties": { "type": "integer" } },
                    "reputation": { "type": "object", "additionalProperties": { "type": "integer" } },
                    "objectives": { "type": "array", "items": { "type": "object" } },
                    "internal_conflicts": { "type": "array", "items": { "type": "string" } },
                    "morale": { "type": "integer", "default": 60 },
                    "character_id": { "type": "string" },
                    "rank": { "type": "string" },
                    "role": { "type": "string" },
                    "loyalty_note": { "type": "string" },
                    "resource": { "type": "string" },
                    "delta": { "type": "integer" },
                    "allow_debt": { "type": "boolean", "default": false },
                    "lore_id": { "type": "string" },
                    "remove_old_lore": { "type": "boolean", "default": false },
                    "reason": { "type": "string" }
                },
                "required": ["action"]
            }
        }"#));
    v.push(parse(r#"{
            "name": "simulate_autonomy",
            "description": "Two-Phase Constrained Agency Sandbox + Living World Prominent Figure Mobility, Covert Roaming (Patron/Rival/Fixer/Hunter/Wanderer), Data-Driven Conveyances & Networking. Modes: 'prepare', 'commit', 'auto_mechanical', 'configure_mobility' (visibility: public|gm_secret, narrative_role: patron|rival|fixer|hunter|wanderer, roam_strategy: circuit|weighted_random|map_roam, roam_grid_id, roam_terrains, wild_roam_chance, pc_proximity_bias, gm_convergence_alert, convergence_radius_km, incognito_alias, conveyance: {label, speed_kmh, offroad_capable, signature}), 'dispatch_trip' (place, target_grid_pos, or uncharted_label), 'tick_movements', and 'list_movements'.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "mode": { "type": "string", "enum": ["prepare", "commit", "auto_mechanical", "configure_mobility", "dispatch_trip", "tick_movements", "list_movements"], "default": "prepare" },
                    "scope_type": { "type": "string", "enum": ["npc", "group", "faction"], "default": "npc" },
                    "character_id": { "type": "string", "description": "For configure_mobility / dispatch_trip." },
                    "prominent": { "type": "boolean" },
                    "mobility_mode": { "type": "string", "enum": ["auto", "stationary", "local_commuter", "business_circuit", "networking_envoy", "inspector", "wanderer"] },
                    "visibility": { "type": "string", "enum": ["public", "gm_secret"], "description": "Use 'gm_secret' for covert/incognito roamers hidden from Player POV." },
                    "narrative_role": { "type": "string", "enum": ["", "patron", "rival", "fixer", "hunter", "wanderer"], "description": "Recurring narrative role for GM convergence signals & autonomous flavor." },
                    "roam_strategy": { "type": "string", "enum": ["circuit", "weighted_random", "map_roam"], "description": "How destinations are picked: deterministic circuit, weighted_random, or map_roam (cities + wilderness grid cells + uncharted frontier)." },
                    "roam_grid_id": { "type": "string", "description": "Optional 2D regional map grid ID for map-aware wilderness roaming & km convergence radar." },
                    "roam_terrains": { "type": "array", "items": { "type": "string" }, "description": "Eligible terrain types for wilderness forays (e.g. ['forest','mountain','plains','road'])." },
                    "wild_roam_chance": { "type": "integer", "description": "0..=100 chance an excursion targets a wilderness grid cell or uncharted frontier instead of a named hub." },
                    "pc_proximity_bias": { "type": "integer", "description": "0..=100 soft narrative gravity biasing excursions toward the PC's general region without teleportation." },
                    "gm_convergence_alert": { "type": "boolean", "description": "When true, emits GM-secret NPC_CONVERGENCE_OPPORTUNITY alarms when this figure nears a PC." },
                    "convergence_radius_km": { "type": "number", "description": "Regional map km radius for GM convergence radar (default 25)." },
                    "incognito_alias": { "type": "string", "description": "Optional cover identity when roaming covertly." },
                    "conveyance": { "type": "object", "properties": { "label": { "type": "string" }, "speed_kmh": { "type": "number" }, "offroad_capable": { "type": "boolean" }, "signature": { "type": "string", "enum": ["conspicuous", "discreet", "clandestine"] } }, "description": "Data-driven travel style / conveyance (e.g. carried sedan, hover-limo, coach, courier skiff)." },
                    "target_grid_pos": { "type": "object", "properties": { "grid_id": { "type": "string" }, "x": { "type": "integer" }, "y": { "type": "integer" }, "terrain": { "type": "string" }, "label": { "type": "string" } }, "description": "Optional wilderness map coordinate for dispatch_trip." },
                    "uncharted_label": { "type": "string", "description": "Optional off-map/uncharted frontier description for dispatch_trip (never fabricates canon map places)." },
                    "include_gm_secrets": { "type": "boolean", "default": true },
                    "home_place_id": { "type": "string" },
                    "destination_place_id": { "type": "string", "description": "Target place for dispatch_trip." },
                    "preferred_destinations": { "type": "array", "items": { "type": "string" } },
                    "purposes": { "type": "array", "items": { "type": "string" } },
                    "purpose": { "type": "string", "description": "Trip purpose for dispatch_trip (business, networking, diplomacy, inspection, procurement)." },
                    "details": { "type": "string" },
                    "trip_cadence_days": { "type": "integer", "default": 7 },
                    "stay_duration_days": { "type": "integer", "default": 3 },
                    "travel_speed_mode": { "type": "string", "enum": ["foot", "mount", "wheeled", "cart", "carriage", "water", "boat", "air", "flying", "fast_transit"], "default": "mount" },
                    "entourage_ids": { "type": "array", "items": { "type": "string" } },
                    "auto_include_prominent": { "type": "boolean", "default": true },
                    "seed": { "type": "integer" },
                    "faction_id": { "type": "string" },
                    "actor_ids": { "type": "array", "items": { "type": "string" } },
                    "location_id": { "type": "string" },
                    "duration_hours": { "type": "integer", "default": 24 },
                    "duration_days": { "type": "integer" },
                    "actions": { "type": "array", "items": { "type": "object", "properties": { "actor_id": { "type": "string" }, "action": { "type": "string" }, "outcome_summary": { "type": "string" }, "relied_on_claim_ids": { "type": "array", "items": { "type": "string" } } }, "required": ["actor_id", "action"] } },
                    "faction_resource_deltas": { "type": "array", "items": { "type": "object", "properties": { "resource": { "type": "string" }, "delta": { "type": "integer" } } } },
                    "character_resource_deltas": { "type": "array", "items": { "type": "object", "properties": { "character_id": { "type": "string" }, "resource": { "type": "string" }, "delta": { "type": "integer" } } } },
                    "goal_updates": { "type": "array", "items": { "type": "object" } },
                    "morale_delta": { "type": "integer" },
                    "add_internal_conflicts": { "type": "array", "items": { "type": "string" } },
                    "resolve_internal_conflicts": { "type": "array", "items": { "type": "string" } },
                    "allow_debt": { "type": "boolean", "default": false },
                    "advance_world_clock": { "type": "boolean", "default": false },
                    "summary": { "type": "string" },
                    "causal_event_ids": { "type": "array", "items": { "type": "integer" } }
                }
            }
        }"#));
    v.push(parse(r#"{
            "name": "manage_travel_and_exploration",
            "description": "Connected geography, graph pathfinding (Dijkstra), travel execution, grounded exploration, AND the Vector 2D Map Grid Editor (genre-universal: world/region/settlement/dungeon/space_sector/tactical). Actions: upsert_route | list_routes | update_spatial | calculate | advance | explore | upsert_grid | list_grids | get_grid (windowed center_x/center_y/radius + compass neighborhood + markers) | set_cell (single x,y or batch cells[], max 128) | clear_cell | auto_layout_grid | draw_grid (vector ops: point/line/path/rect_outline/rect_fill/disc/poly_fill/floodfill/room/corridor/erase/erase_tile/erase_feature with brushes, tiles & paint; caps: 32 ops / 2048 cells per call) | erase_grid (geometry or by tile/feature) | render_grid (token-cheap ASCII render with rulers & legend; mode='channel:<name>' for saturation heatmaps) | delete_grid (reference-checked, force=true overrides) | grid_markers (add/update/remove/list addressable door/stairs/trap/spawn/POI markers with gm_secret visibility) | tiles (upsert/remove/list the campaign's terrain tile registry). All grid mutations are event-sourced with before-images and fully rollback-safe.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "action": { "type": "string", "enum": ["upsert_route", "list_routes", "update_spatial", "calculate", "advance", "explore", "upsert_grid", "list_grids", "get_grid", "set_cell", "clear_cell", "auto_layout_grid", "draw_grid", "erase_grid", "render_grid", "delete_grid", "grid_markers", "tiles"] },
                    "id": { "type": "string" },
                    "grid_id": { "type": "string", "description": "Map grid ID/slug for 2D grid actions." },
                    "name": { "type": "string" },
                    "scale_kind": { "type": "string", "enum": ["world", "region", "settlement", "dungeon", "space_sector", "tactical"] },
                    "parent_place_id": { "type": "string" },
                    "width": { "type": "integer", "default": 16 },
                    "height": { "type": "integer", "default": 12 },
                    "cell_scale_label": { "type": "string", "description": "Scale per cell (e.g. '5 km', '100 m', '1 AU', '10 ft')." },
                    "default_terrain": { "type": "string", "default": "wilderness" },
                    "description": { "type": "string" },
                    "x": { "type": "integer" },
                    "y": { "type": "integer" },
                    "center_x": { "type": "integer" },
                    "center_y": { "type": "integer" },
                    "radius": { "type": "integer" },
                    "elevation": { "type": "integer" },
                    "label": { "type": "string" },
                    "landmark_name": { "type": "string" },
                    "faction_control": { "type": "string" },
                    "fog_status": { "type": "string", "enum": ["charted", "surveyed", "glimpsed", "unexplored"] },
                    "passable": { "type": "boolean", "default": true },
                    "gm_notes": { "type": "string" },
                    "include_gm_secrets": { "type": "boolean", "default": true },
                    "cells": { "type": "array", "description": "Optional batch array of {x, y, terrain, label, place_id, landmark_name, faction_control, fog_status, passable, hazards, notes, gm_notes} for set_cell." },
                    "ops": { "type": "array", "description": "Vector draw ops for draw_grid: [{type: point|line|path|rect_outline|rect_fill|disc|poly_fill|floodfill|room|corridor|erase|erase_tile|erase_feature, x, y, x2?, y2?, points?: [[x,y]...], radius?, width?, doors?: [{side, offset?, at?, label?}], value?, paint: {tile?, terrain?, elevation?, passable?, fog_status?, label?, landmark_name?, district?, faction_control?, add_features?, remove_features?, add_hazards?, remove_hazards?, saturation?, clear_saturation?, notes?, gm_notes?}, wall_paint?, brush_shape?: square|disc|cross, brush_size?: 1-8}]. Caps: 32 ops / 2048 cells per call (all-or-nothing).", "items": { "type": "object" } },
                    "mode": { "type": "string", "description": "erase_grid: erase|erase_tile|erase_feature. render_grid: '' (terrain glyphs) or 'channel:<name>' (saturation digit heatmap)." },
                    "value": { "type": "string", "description": "erase_grid value: terrain slug (erase_tile) or feature name (erase_feature)." },
                    "x2": { "type": "integer" },
                    "y2": { "type": "integer" },
                    "brush_shape": { "type": "string", "enum": ["square", "disc", "cross"] },
                    "brush_size": { "type": "integer", "minimum": 1, "maximum": 8 },
                    "force": { "type": "boolean", "description": "delete_grid: override the reference check (NPC mobility / positioned places)." },
                    "marker_op": { "type": "string", "enum": ["add", "update", "remove", "list"], "description": "grid_markers sub-op." },
                    "marker": { "type": "object", "description": "Marker for grid_markers add/update: {x, y, label, kind: door|stairs|trap|spawn|poi|custom, glyph?, id?, description?, visibility?: public|gm_secret, linked_place_id?, linked_character_id?}." },
                    "marker_id": { "type": "string", "description": "Marker id for grid_markers remove/update." },
                    "tile_op": { "type": "string", "enum": ["upsert", "remove", "list"], "description": "tiles sub-op." },
                    "tile": { "type": "object", "description": "Tile for tiles upsert: {slug, glyph (single ASCII char), terrain, features?, passable?, indoor?, description?}." },
                    "slug": { "type": "string", "description": "Tile slug for tiles remove." },
                    "reason": { "type": "string" },
                    "from_place_id": { "type": "string" },
                    "to_place_id": { "type": "string" },
                    "place_id": { "type": "string" },
                    "bidirectional": { "type": "boolean", "default": true },
                    "distance_km": { "type": "number" },
                    "terrain": { "type": "string" },
                    "elevation_gain_m": { "type": "integer" },
                    "weather_exposure": { "type": "number" },
                    "toll_cost": { "type": "integer" },
                    "toll_currency": { "type": "string" },
                    "status": { "type": "string", "enum": ["open", "hazardous", "blocked", "destroyed"] },
                    "hazards": { "type": "array", "items": { "type": "string" } },
                    "jurisdiction": { "type": "string" },
                    "patrol_presence": { "type": "string" },
                    "character_ids": { "type": "array", "items": { "type": "string" } },
                    "actor_id": { "type": "string" },
                    "transport_mode": { "type": "string", "enum": ["foot", "mount", "cart", "boat", "flying"], "default": "foot" },
                    "forced_march": { "type": "boolean", "default": false },
                    "pay_tolls_from": { "type": "string" },
                    "hazard_table_id": { "type": "string" },
                    "mode": { "type": "string", "description": "For explore: scout | search | track | forage | survey." },
                    "skill": { "type": "string" },
                    "difficulty": { "type": "integer" },
                    "table_id": { "type": "string" },
                    "coordinates": { "type": "array", "items": { "type": "number" } },
                    "population": { "type": "integer" },
                    "resource_deposits": { "type": "array", "items": { "type": "string" } },
                    "services": { "type": "array", "items": { "type": "string" } },
                    "seed": { "type": "integer" },
                    "notes": { "type": "string" }
                },
                "required": ["action"]
            }
        }"#));
    v.push(parse(r#"{
            "name": "manage_economy",
            "description": "Encumbrance, atomic multi-currency ledger, transactions, and dynamic supply/demand markets (automatically spikes commodity prices when connected bridges/supply routes are destroyed!). Actions: set_item_weight | check_encumbrance | get_balances | set_balance | transfer_currency | execute_transaction | upsert_market | get_market_prices | update_market_supply.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "action": { "type": "string", "enum": ["set_item_weight", "check_encumbrance", "get_balances", "set_balance", "transfer_currency", "execute_transaction", "upsert_market", "get_market_prices", "update_market_supply"] },
                    "item_key": { "type": "string" },
                    "weight_kg": { "type": "number" },
                    "unit_value": { "type": "integer" },
                    "character_id": { "type": "string" },
                    "owner_id": { "type": "string" },
                    "from_id": { "type": "string" },
                    "to_id": { "type": "string" },
                    "buyer_id": { "type": "string" },
                    "seller_id": { "type": "string" },
                    "kind": { "type": "string", "default": "purchase" },
                    "amount": { "type": "integer" },
                    "currency": { "type": "string", "default": "copper_cash" },
                    "tax_rate_pct": { "type": "integer" },
                    "tax_recipient_id": { "type": "string" },
                    "item_name": { "type": "string" },
                    "quantity": { "type": "integer", "default": 1 },
                    "place_id": { "type": "string" },
                    "name": { "type": "string" },
                    "supply_origins": { "type": "array", "items": { "type": "string" } },
                    "commodities": { "type": "array", "items": { "type": "object" } },
                    "commodity": { "type": "string" },
                    "supply_delta": { "type": "integer" },
                    "demand_delta": { "type": "integer" },
                    "reason": { "type": "string" },
                    "notes": { "type": "string" }
                },
                "required": ["action"]
            }
        }"#));
    v.push(parse(r#"{
            "name": "manage_law_and_reputation",
            "description": "Track jurisdictions, laws, crimes, warrants, bounties, faction/regional reputation standings, AND structured social obligations (favors, debts, oaths, leverage/blackmail with overdue signals). Actions: upsert_jurisdiction | check_jurisdiction | record_crime | update_warrant | modify_reputation | get_reputation | upsert_obligation | resolve_obligation | list_obligations.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "action": { "type": "string", "enum": ["upsert_jurisdiction", "check_jurisdiction", "record_crime", "update_warrant", "modify_reputation", "remove_reputation", "get_reputation", "upsert_obligation", "resolve_obligation", "list_obligations"] },
                    "id": { "type": "string" },
                    "obligation_id": { "type": "string" },
                    "creditor_id": { "type": "string", "description": "Entity holding the favor, debt, oath, or leverage." },
                    "debtor_id": { "type": "string", "description": "Entity owing the favor, debt, oath, or under leverage." },
                    "kind": { "type": "string", "enum": ["favor", "debt", "oath", "leverage", "blackmail", "sect_duty"] },
                    "weight": { "type": "integer", "description": "Obligation importance/weight (1-100)." },
                    "summary": { "type": "string" },
                    "visibility": { "type": "string", "enum": ["public", "gm_secret"] },
                    "status": { "type": "string", "enum": ["open", "fulfilled", "broken", "forgiven"] },
                    "due_world_hours": { "type": "integer", "description": "Optional world-clock total-hours deadline (triggers OBLIGATION_OVERDUE signal)." },
                    "include_gm_secrets": { "type": "boolean" },
                    "name": { "type": "string" },
                    "controlling_faction_id": { "type": "string" },
                    "place_id": { "type": "string" },
                    "place_ids": { "type": "array", "items": { "type": "string" } },
                    "laws": { "type": "array", "items": { "type": "string" } },
                    "tax_rate_pct": { "type": "integer" },
                    "enforcement_strength": { "type": "string" },
                    "crime_id": { "type": "string" },
                    "jurisdiction_id": { "type": "string" },
                    "suspect_id": { "type": "string" },
                    "offense": { "type": "string" },
                    "severity": { "type": "string" },
                    "warrant_status": { "type": "string", "enum": ["reported", "investigating", "warrant_issued", "captured", "resolved", "pardoned"] },
                    "bounty": { "type": "integer" },
                    "bounty_currency": { "type": "string" },
                    "witnesses": { "type": "array", "items": { "type": "string" } },
                    "entity_id": { "type": "string" },
                    "target_group_id": { "type": "string" },
                    "delta": { "type": "integer" },
                    "notes": { "type": "string" }
                },
                "required": ["action"]
            }
        }"#));
    v.push(parse(r#"{
            "name": "manage_health_and_downtime",
            "description": "Persistent injuries & recovery (synced with live StatusConditions), downtime activities, multi-hour crafting projects, and system-agnostic progression/breakthrough checks (cultivation, body-tempering, rank trials). Actions: apply_injury | treat_injury | advance_recovery | list_injuries | resolve_downtime | begin_crafting | resolve_crafting | resolve_progression.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "action": { "type": "string", "enum": ["apply_injury", "treat_injury", "advance_recovery", "list_injuries", "resolve_downtime", "begin_crafting", "resolve_crafting", "resolve_progression"] },
                    "character_id": { "type": "string" },
                    "crafter_id": { "type": "string" },
                    "injury_id": { "type": "string" },
                    "project_id": { "type": "string" },
                    "name": { "type": "string" },
                    "item_name": { "type": "string" },
                    "item_type": { "type": "string" },
                    "severity": { "type": "string", "enum": ["minor", "moderate", "severe", "critical"] },
                    "body_location": { "type": "string" },
                    "complications": { "type": "array", "items": { "type": "string" } },
                    "recovery_days": { "type": "integer" },
                    "days_reduced": { "type": "integer" },
                    "days": { "type": "integer" },
                    "hours_worked": { "type": "integer" },
                    "required_hours": { "type": "integer" },
                    "activity": { "type": "string" },
                    "progression_kind": { "type": "string", "description": "e.g. 'cultivation_breakthrough', 'body_tempering', 'rank_trial'." },
                    "profile": { "type": "string" },
                    "stat": { "type": "string" },
                    "skill": { "type": "string" },
                    "skill_name": { "type": "string" },
                    "technique": { "type": "string" },
                    "difficulty": { "type": "integer" },
                    "modifier": { "type": "integer" },
                    "active_only": { "type": "boolean" },
                    "seed": { "type": "integer" },
                    "notes": { "type": "string" }
                },
                "required": ["action"]
            }
        }"#));
    v.push(parse(r#"{
            "name": "manage_weather",
            "description": "Generate, advance, or inspect seasonal Markov weather for a place (respecting its climate and active season, updating live PlaceCurrent weather so checks and travel immediately respond). Actions: generate | advance | get.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "action": { "type": "string", "enum": ["generate", "advance", "get"], "default": "advance" },
                    "place_id": { "type": "string" },
                    "seed": { "type": "integer" }
                },
                "required": ["place_id"]
            }
        }"#));
    v.push(parse(r#"{
            "name": "advance_world",
            "description": "Bounded-scope world simulation tick: advances world clock by duration_hours/duration_days and orchestrates regional weather, injury recovery, market production/consumption drift, routine faction ration upkeep, prominent figure business/networking travel & engagements (route-aware via Dijkstra), and optional leak-proof autonomy dossiers.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "duration_hours": { "type": "integer" },
                    "duration_days": { "type": "integer" },
                    "place_ids": { "type": "array", "items": { "type": "string" } },
                    "faction_ids": { "type": "array", "items": { "type": "string" } },
                    "character_ids": { "type": "array", "items": { "type": "string" } },
                    "tick_weather": { "type": "boolean", "default": true },
                    "tick_recovery": { "type": "boolean", "default": true },
                    "tick_markets": { "type": "boolean", "default": true },
                    "tick_upkeep": { "type": "boolean", "default": true },
                    "tick_npc_movements": { "type": "boolean", "default": true, "description": "Simulate prominent figure business circuits, networking travel, arrivals, and organic rumor exchange along open routes." },
                    "prepare_autonomy_dossiers": { "type": "boolean", "default": false },
                    "seed": { "type": "integer" }
                }
            }
        }"#));
    v.push(parse(r#"{
            "name": "manage_progression",
            "description": "Stateful, genre-agnostic progression engine for Xianxia cultivation realms (1-9 sub-stages per major realm + parallel manual/body-tempering tracks with unique properties, halt-conditions, and bottlenecks), D&D levels (1-20), or Sci-Fi/Cyberpunk operational/psionic tiers. Tracks auto-compile onto character sheets, surface in get_scene_context (with POV-safe gm_notes), and auto-hydrate modifiers into resolve_check.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": [
                            "define_ladder",
                            "list_ladders",
                            "enroll_track",
                            "advance_xp",
                            "adjust_xp",
                            "revert_xp",
                            "reset_xp",
                            "attempt_breakthrough",
                            "update_track",
                            "remove_track",
                            "get_character_progression"
                        ]
                    },
                    "preset": { "type": "string", "enum": ["xianxia_standard", "body_tempering", "dnd_level_20", "scifi_tier"], "description": "For define_ladder: one-call genre ladder preset." },
                    "ladder_id": { "type": "string" },
                    "name": { "type": "string" },
                    "kind": { "type": "string", "description": "e.g. realm_ladder, parallel_manual, body_refinement, character_level, scifi_tier." },
                    "description": { "type": "string" },
                    "source_text_id": { "type": "string", "description": "Linked StoryText ID or title (e.g. a cultivation manual/scroll in Books & Scrolls)." },
                    "source_item_id": { "type": "string", "description": "Optional linked CatalogItem ID for a physical manual/relic." },
                    "manual_title": { "type": "string", "description": "Optional manual title override (auto-resolved from source_text_id/source_item_id if omitted)." },
                    "manual_notes": { "type": "string", "description": "Notes specific to the cultivation manual being practiced (breathing cadence, meridian pathway, affinities, incompatibilities, personal annotations)." },
                    "default_check_tags": { "type": "array", "items": { "type": "string" } },
                    "stages": { "type": "array", "description": "For custom define_ladder: [{ name, sub_stages (e.g. 9), sub_stage_prefix, xp_per_sub_stage, xp_thresholds, breakthrough_required_at_peak, breakthrough_dc_tier, passive_modifier, lifespan_years, properties, halt_conditions }]." },
                    "character_id": { "type": "string" },
                    "track_id": { "type": "string" },
                    "track_kind": { "type": "string", "enum": ["primary_realm", "parallel_manual", "body_refinement", "level", "discipline"], "default": "primary_realm" },
                    "major_stage_index": { "type": "integer", "default": 0 },
                    "major_stage_name": { "type": "string" },
                    "sub_stage": { "type": "integer", "default": 1 },
                    "sub_stage_max": { "type": "integer", "default": 9 },
                    "sub_stage_label": { "type": "string" },
                    "xp": { "type": "integer", "description": "Signed XP delta for advance_xp/adjust_xp/revert_xp (negative reverts awarded XP, stepping back sub-stages if allow_demote=true)." },
                    "delta_xp": { "type": "integer", "description": "Alias for signed XP delta on adjust_xp/revert_xp." },
                    "set_current_xp": { "type": "integer", "description": "Set exact current stage XP directly (for adjust_xp)." },
                    "set_cumulative_xp": { "type": "integer", "description": "Set exact cumulative XP directly (for adjust_xp)." },
                    "reset_stage_xp": { "type": "boolean", "description": "Reset current stage XP to 0 and clear peak bottleneck (for adjust_xp/reset_xp)." },
                    "reset_track": { "type": "boolean", "description": "Full track reset back to Stage 0, Sub-stage 1, 0 XP (for adjust_xp/reset_xp)." },
                    "allow_demote": { "type": "boolean", "default": true, "description": "When reverting XP past 0 on the current sub-stage, step back sub-stages/major stages cleanly." },
                    "current_xp": { "type": "integer" },
                    "xp_to_next": { "type": "integer" },
                    "cumulative_xp": { "type": "integer" },
                    "at_bottleneck": { "type": "boolean" },
                    "bottleneck_reason": { "type": "string" },
                    "halt_conditions": { "type": "array", "items": { "type": "string" } },
                    "active_properties": { "type": "array", "items": { "type": "string" } },
                    "add_properties": { "type": "array", "items": { "type": "string" } },
                    "check_modifier": { "type": "integer" },
                    "check_tags": { "type": "array", "items": { "type": "string" } },
                    "status": { "type": "string", "enum": ["active", "stalled", "halted", "completed", "crippled"] },
                    "notes": { "type": "string" },
                    "gm_notes": { "type": "string", "description": "GM-only progression notes (stripped from player POV)." },
                    "profile": { "type": "string" },
                    "stat": { "type": "string" },
                    "skill": { "type": "string" },
                    "difficulty": { "type": "integer" },
                    "dc_tier": { "type": "string" },
                    "dc_factors": { "type": "array" },
                    "modifier": { "type": "integer" },
                    "advantage": { "type": "string", "enum": ["none", "advantage", "disadvantage"] },
                    "stakes": { "type": "string" },
                    "seed": { "type": "integer" },
                    "next_stage_name": { "type": "string" },
                    "reason": { "type": "string" }
                },
                "required": ["action"]
            }
        }"#));
    v.push(parse(r#"{
            "name": "manage_player_character",
            "description": "Dedicated Player Character (PC) sheet manager (defaults to primary PC when character_id is omitted). Manages: Avatar & Body description with dedicated BASELINE vs. CURRENT measurements (auto-computing numeric deltas), Appearance Stage, Clothing Fit, Transformation Checkpoints, height/weight/lifespan, build/silhouette/proportions, face/eyes/skin/hair/voice/aura, permanent scars/tattoos/marks, modular wardrobe & active outfit, portrait attachment, AI visual prompt anchor, Titles & Epithets, Innate Traits/Physique/Spirit Roots, and PROPERLY SEGREGATED XP pools (Stat Training XP, Job/Class XP, Formal Proficiencies). STYLE RULE: Keep live avatar prose fields concise, concrete, and strictly present-tense (stranger's-eye view — ZERO comparative phrasing like 'formerly' or 'relative to Day-1'); put starting numbers in `baseline_measurements` and current numbers in `measurements` so Chronicle auto-computes deltas for GM / returning-NPC reference.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": [
                            "get_sheet",
                            "update_avatar",
                            "upsert_marker",
                            "remove_marker",
                            "upsert_outfit",
                            "set_active_outfit",
                            "remove_outfit",
                            "upsert_title",
                            "toggle_title",
                            "remove_title",
                            "adjust_stat_xp",
                            "upsert_job",
                            "adjust_job_xp",
                            "remove_job",
                            "upsert_proficiency",
                            "adjust_proficiency_xp",
                            "remove_proficiency",
                            "upsert_trait",
                            "remove_trait",
                            "upsert_persona",
                            "set_active_persona",
                            "reveal_persona",
                            "list_personas",
                            "remove_persona"
                        ]
                    },
                    "character_id": { "type": "string", "description": "Optional character ID/slug (defaults to primary PC when omitted)." },
                    "id": { "type": "string" },
                    "job_id": { "type": "string" },
                    "name": { "type": "string" },
                    "kind": { "type": "string" },
                    "category": { "type": "string" },
                    "role": { "type": "string", "enum": ["primary", "secondary", "occupation", "trade", "sect_role"] },
                    "avatar_summary": { "type": "string", "description": "Concise, concrete, absolute present-tense stranger's-eye description of the PC's current physical presence (no comparative history)." },
                    "appearance_stage": { "type": "string", "description": "Optional stage tag for a transforming body (e.g. 'Still Water Layer 5/9 — Low-Gradient Flow')." },
                    "height": { "type": "string" },
                    "weight": { "type": "string" },
                    "baseline_height": { "type": "string", "description": "Original Day-1 / pre-transformation height for auto-delta tracking." },
                    "baseline_weight": { "type": "string", "description": "Original Day-1 / pre-transformation weight for auto-delta tracking." },
                    "chronological_age": { "type": "string" },
                    "apparent_age": { "type": "string" },
                    "lifespan_years": { "type": "integer" },
                    "body_type_or_build": { "type": "string" },
                    "silhouette": { "type": "string" },
                    "posture_and_gait": { "type": "string" },
                    "proportions_summary": { "type": "string" },
                    "clothing_fit": { "type": "string", "description": "Concise present-tense description of how current clothing sits and drapes." },
                    "perceived_change_note": { "type": "string", "description": "Optional 1-sentence player-safe subjective cue of ongoing change (shown in Player/PC & GM POVs, hidden from other NPCs; zero hidden spoilers)." },
                    "transformation_trajectory": { "type": "string", "description": "Optional GM-only active transformation vector & next-stage update recipe (shown ONLY in GM POV and auto-surfaced when manage_progression advances a stage)." },
                    "measurements": { "type": "object", "additionalProperties": { "type": "string" }, "description": "CURRENT body measurements (canonical keys -> clean scalar values like '88 cm'; keys auto-canonicalized)." },
                    "replace_measurements": { "type": "boolean" },
                    "set_measurement": { "type": "object", "properties": { "key": { "type": "string" }, "value": { "type": "string" } } },
                    "remove_measurement": { "type": "string" },
                    "baseline_measurements": { "type": "object", "additionalProperties": { "type": "string" }, "description": "BASELINE (Day-1 / pre-transformation) measurements map for auto-computed deltas." },
                    "replace_baseline_measurements": { "type": "boolean" },
                    "set_baseline_measurement": { "type": "object", "properties": { "key": { "type": "string" }, "value": { "type": "string" } } },
                    "remove_baseline_measurement": { "type": "string" },
                    "record_checkpoint": { "type": "object", "description": "Snapshot a transformation checkpoint ({stage, world_time?, summary, height?, weight?, measurements?})." },
                    "transformation_log": { "type": "array", "items": { "type": "object" }, "description": "Replace full transformation_log checkpoint array." },
                    "clear_checkpoints": { "type": "boolean" },
                    "face_shape_and_features": { "type": "string" },
                    "eyes": { "type": "string" },
                    "skin_tone_and_texture": { "type": "string" },
                    "hair": { "type": "string" },
                    "facial_hair": { "type": "string" },
                    "voice_and_speech": { "type": "string" },
                    "scent_or_aura": { "type": "string" },
                    "gender": { "type": "string" },
                    "species": { "type": "string" },
                    "body_constitution": { "type": "string" },
                    "body_tempering": { "type": "string" },
                    "portrait_attachment_id": { "type": "string" },
                    "visual_prompt_anchor": { "type": "string" },
                    "active_outfit": { "type": "string" },
                    "location": { "type": "string" },
                    "description": { "type": "string" },
                    "origin_or_story": { "type": "string" },
                    "visible_when_clothed": { "type": "boolean" },
                    "occasion": { "type": "string" },
                    "headwear": { "type": "string" },
                    "outer_layer": { "type": "string" },
                    "top_layer": { "type": "string" },
                    "bottoms": { "type": "string" },
                    "footwear": { "type": "string" },
                    "accessories": { "type": "string" },
                    "color_palette": { "type": "string" },
                    "set_active": { "type": "boolean" },
                    "equipped": { "type": "boolean" },
                    "source": { "type": "string" },
                    "mechanical_effect": { "type": "string" },
                    "stat_modifiers": { "type": "object", "additionalProperties": { "type": "integer" } },
                    "visibility": { "type": "string", "enum": ["public", "faction", "hidden", "gm_secret"] },
                    "stat": { "type": "string" },
                    "delta_xp": { "type": "integer", "description": "Signed XP delta (positive awards, negative reverts/demotes)." },
                    "xp": { "type": "integer" },
                    "set_xp": { "type": "integer" },
                    "set_cumulative_xp": { "type": "integer" },
                    "xp_to_next": { "type": "integer" },
                    "reset_xp": { "type": "boolean" },
                    "reset_stage_xp": { "type": "boolean" },
                    "reset_job": { "type": "boolean" },
                    "allow_demote": { "type": "boolean", "default": true },
                    "auto_promote": { "type": "boolean", "default": true },
                    "recalc_rank": { "type": "boolean", "default": true },
                    "unspent_stat_points_delta": { "type": "integer" },
                    "set_unspent_stat_points": { "type": "integer" },
                    "spend_stat_point": { "type": "boolean" },
                    "training_notes": { "type": "string" },
                    "tier_or_rank": { "type": "string" },
                    "level": { "type": "integer" },
                    "set_level": { "type": "integer" },
                    "active": { "type": "boolean" },
                    "governing_stats": { "type": "array", "items": { "type": "string" } },
                    "perks_and_features": { "type": "array", "items": { "type": "string" } },
                    "rank": { "type": "string" },
                    "rank_or_grade": { "type": "string" },
                    "bonus": { "type": "string" },
                    "effect": { "type": "string" },
                    "persona_id": { "type": "string", "description": "Stable persona slug (e.g. 'shen-qinglan') for upsert_persona/set_active_persona/reveal_persona/remove_persona." },
                    "display_name": { "type": "string", "description": "In-world display name of the cover persona." },
                    "cover_role": { "type": "string", "description": "Public role/rank of this persona." },
                    "known_linked_by": { "type": "array", "items": { "type": "string" }, "description": "Character IDs who know persona_id == owner character_id." },
                    "outfit_id": { "type": "string" },
                    "cover_clock_id": { "type": "string" },
                    "public_summary": { "type": "string" },
                    "gm_notes": { "type": "string" },
                    "observer_id": { "type": "string", "description": "NPC ID discovering the persona link in reveal_persona." },
                    "switch_outfit": { "type": "boolean" },
                    "mark_compromised": { "type": "boolean" },
                    "stance": { "type": "string" },
                    "confidence": { "type": "integer" },
                    "status": { "type": "string" },
                    "all": { "type": "boolean" },
                    "include_stage_rules": { "type": "boolean", "default": false, "description": "For get_sheet: include full progression stage_rules maps (omitted by default to keep payloads compact)." },
                    "notes": { "type": "string" },
                    "reason": { "type": "string" }
                },
                "required": ["action"]
            }
        }"#));
    v
}

pub fn all_tool_definitions() -> Value {
    tool_definitions_for_profile(ToolProfile::Legacy)
}

pub fn export_tool_schemas(format: &str) -> Result<Value> {
    let tools = match tool_definitions() {
        Value::Array(arr) => arr,
        _ => Vec::new(),
    };

    match format.to_lowercase().as_str() {
        "mcp" => Ok(json!({ "tools": tools })),
        "openai" => {
            let mapped: Vec<Value> = tools
                .into_iter()
                .map(|t| {
                    json!({
                        "type": "function",
                        "function": {
                            "name": t["name"],
                            "description": t["description"],
                            "parameters": t["inputSchema"]
                        }
                    })
                })
                .collect();
            Ok(Value::Array(mapped))
        }
        "anthropic" => {
            let mapped: Vec<Value> = tools
                .into_iter()
                .map(|t| {
                    json!({
                        "name": t["name"],
                        "description": t["description"],
                        "input_schema": t["inputSchema"]
                    })
                })
                .collect();
            Ok(Value::Array(mapped))
        }
        other => Err(anyhow!(
            "Unsupported export format '{other}'. Expected 'mcp', 'openai', or 'anthropic'."
        )),
    }
}

pub(crate) fn unified_domain_only_definitions() -> Vec<Value> {
    let arr = json!([
        {
            "name": "scene",
            "description": "Active campaign & scene hub: status, perspective-safe scene context (`## Director's Channel` & `## Engine Alarms & Active Directives`), Director's Channel GM directives (`direct`, `list_directives`, `pause_directive`, `resume_directive`), Engine Signals, start_session, or `op='help'` for schema.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "op": { "type": "string", "enum": ["context", "status", "signals", "direct", "list_directives", "pause_directive", "resume_directive", "ack_signal", "resolve_signal", "emit_signal", "start_session", "help"], "default": "context" },
                    "place_id": { "type": "string" },
                    "character_ids": { "type": "array", "items": { "type": "string" } },
                    "scene_text": { "type": "string" },
                    "perspective": { "type": "string", "description": "'gm' (default), 'player', or '<character_id>'." },
                    "include_gm_secrets": { "type": "boolean", "default": true },
                    "format": { "type": "string", "enum": ["markdown", "json"], "default": "markdown" },
                    "max_chars": { "type": "integer" },
                    "signal_id": { "type": "string" },
                    "title": { "type": "string" },
                    "directive": { "type": "string", "description": "GM-secret showrunner instruction for op='direct'." },
                    "priority": { "type": "string", "enum": ["critical", "warning", "info"] },
                    "checklist": { "type": "array", "items": { "type": "string" } },
                    "summary": { "type": "string" }
                }
            }
        },
        {
            "name": "query",
            "description": "Read-only retrieval, verbatim file reader, multi-dimensional search across all registers, AND on-demand strict schema lookup (`op='describe_op', tool='<name>'`).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "op": {
                        "type": "string",
                        "enum": [
                            "search_all", "get_character", "get_place", "get_text", "get_item", "get_lore",
                            "get_attachment", "read_file", "search_characters", "search_places", "search_lore",
                            "search_texts", "search_items", "search_inventory", "search_histories", "search_attachments",
                            "search_events", "search_relations", "search_knowledge", "describe_op", "help"
                        ],
                        "default": "search_all"
                    },
                    "tool": { "type": "string", "description": "For describe_op: domain or underlying tool name to inspect exact accepted keys & cascades." },
                    "target_op": { "type": "string", "description": "For describe_op/help: specific op within a domain." },
                    "query": { "type": "string" },
                    "character_id": { "type": "string" },
                    "place_id": { "type": "string" },
                    "text_id": { "type": "string" },
                    "item_id": { "type": "string" },
                    "lore_id": { "type": "string" },
                    "attachment_id": { "type": "string" },
                    "target": { "type": "string" },
                    "offset_chars": { "type": "integer" },
                    "max_chars": { "type": "integer" },
                    "actor_id": { "type": "string" },
                    "not_known_by": { "type": "string" },
                    "subject": { "type": "string" },
                    "entity_id": { "type": "string" },
                    "entity_kind": { "type": "string" },
                    "location_id": { "type": "string" },
                    "faction": { "type": "string" },
                    "tag": { "type": "string" },
                    "tags": { "type": "array", "items": { "type": "string" } },
                    "tag_match": { "type": "string", "enum": ["all", "any"], "default": "all" },
                    "exclude_tags": { "type": "array", "items": { "type": "string" } },
                    "equipped": { "type": "boolean" },
                    "as_of_seq": { "type": "integer" },
                    "limit": { "type": "integer" }
                }
            }
        },
        {
            "name": "resolve",
            "description": "Deterministic resolution: checks (auto-hydrating stats/skills/gear/fit/injuries/encumbrance/weather), contests, random tables, encounters, ruleset profiles, or `op='help'`.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "op": { "type": "string", "enum": ["check", "contest", "draw_table", "roll_dice", "ruleset", "random_table", "encounter", "help"], "default": "check" },
                    "sub_action": { "type": "string", "description": "For encounter: start, log_action, next_turn, update_participant, end, get, list." },
                    "actor_id": { "type": "string" },
                    "action": { "type": "string" },
                    "stat": { "type": "string" },
                    "skill": { "type": "string" },
                    "technique": { "type": "string" },
                    "progression_track": { "type": "string" },
                    "equipment": { "type": "array", "items": { "type": "string" } },
                    "dc_tier": { "type": "string", "enum": ["trivial", "easy", "moderate", "hard", "very_hard", "nearly_impossible"] },
                    "dc_factors": { "type": "array" },
                    "difficulty": { "type": "integer" },
                    "modifier": { "type": "integer" },
                    "advantage": { "type": "string", "enum": ["none", "advantage", "disadvantage"] },
                    "stakes": { "type": "string" },
                    "dry_run": { "type": "boolean" },
                    "participants": { "type": "array", "items": { "type": "object" } },
                    "table_id": { "type": "string" },
                    "expression": { "type": "string" },
                    "preset": { "type": "string" },
                    "seed": { "type": "integer" }
                }
            }
        },
        {
            "name": "character",
            "description": "Cohesive character hub with automatic 1st/2nd-order cascades: `sync_state` (one-call composite location/status/stats/resources/conditions/avatar/profile), equipment (auto-syncs weight_kg/item_economics/CatalogItem/outfits/fit/encumbrance), move (auto-charts PC map cell), status (auto-halts dead/incapacitated routines & trips), pc_sheet, health, routine. Call `op='help'` for exact keys.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "op": {
                        "type": "string",
                        "enum": [
                            "get", "create", "sync_state", "move", "resource", "stat", "status", "condition",
                            "equipment", "transfer_item", "skill", "technique", "goal", "rest", "profile",
                            "pc_sheet", "persona", "health", "routine", "help"
                        ]
                    },
                    "sub_action": { "type": "string", "description": "condition(add|remove), equipment(acquire|tailor|remove|equip|unequip|tag|auto_tag), pc_sheet(get_sheet|update_avatar|upsert_marker|upsert_outfit|set_active_outfit|adjust_stat_xp|upsert_job|adjust_job_xp|upsert_proficiency|upsert_title|upsert_trait), persona(upsert_persona|set_active_persona|reveal_persona|list_personas|remove_persona), health(apply_injury|treat_injury|advance_recovery|resolve_downtime|begin_crafting|resolve_crafting), routine(list|upsert|delete)." },
                    "target_op": { "type": "string", "description": "For op='help': inspect exact accepted keys of one op." },
                    "character_id": { "type": "string" },
                    "name": { "type": "string" },
                    "to_place_id": { "type": "string" },
                    "resource": { "type": "string" },
                    "stat": { "type": "string" },
                    "delta": { "type": "integer" },
                    "set_value": { "type": "integer" },
                    "set_current": { "type": "integer" },
                    "set_max": { "type": "integer" },
                    "item_name": { "type": "string" },
                    "slot": { "type": "string" },
                    "quantity": { "type": "integer" },
                    "equipped": { "type": "boolean" },
                    "weight_kg": { "type": "number", "description": "Auto-syncs item_economics & encumbrance." },
                    "base_value": { "type": "integer" },
                    "tags": { "type": "array", "items": { "type": "string" } },
                    "add_tags": { "type": "array", "items": { "type": "string" } },
                    "remove_tags": { "type": "array", "items": { "type": "string" } },
                    "set_tags": { "type": "array", "items": { "type": "string" } },
                    "garment_measurements": { "type": "object", "additionalProperties": { "type": "string" } },
                    "garment_cut": { "type": "string" },
                    "garment_taper": { "type": "string" },
                    "measurements": { "type": "object", "additionalProperties": { "type": "string" } },
                    "baseline_measurements": { "type": "object", "additionalProperties": { "type": "string" } },
                    "routine": { "type": "object" },
                    "reason": { "type": "string" }
                },
                "required": ["op"]
            }
        },
        {
            "name": "progression",
            "description": "Stateful progression & cultivation engine: ladders, parallel tracks with declarative `stage_rules` (auto-applying body/stat/condition/trait cascades on stage advance), XP award/revert, breakthroughs. Call `op='help'` for full schema.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "op": {
                        "type": "string",
                        "enum": [
                            "get_tracks", "define_ladder", "list_ladders", "enroll_track", "advance_xp",
                            "adjust_xp", "revert_xp", "reset_xp", "attempt_breakthrough", "update_track",
                            "remove_track", "apply_stage_rule", "help"
                        ]
                    },
                    "target_op": { "type": "string" },
                    "character_id": { "type": "string" },
                    "track_id": { "type": "string" },
                    "ladder_id": { "type": "string" },
                    "preset": { "type": "string", "enum": ["xianxia_standard", "body_tempering", "dnd_level_20", "scifi_tier"] },
                    "name": { "type": "string" },
                    "xp": { "type": "integer" },
                    "stage_rules": { "type": "object" },
                    "dc_tier": { "type": "string" },
                    "reason": { "type": "string" }
                },
                "required": ["op"]
            }
        },
        {
            "name": "world",
            "description": "World time/simulation, places (create_place supports inline grid_id+x+y; control auto-syncs Faction.controlled_places & controls relation; route auto-syncs Dijkstra TravelRoute), weather, auto-ticking clocks, overland routing, and 2D map grids (`travel`, `sub_action='set_cell'`). Call `op='help'` for full schema.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "op": {
                        "type": "string",
                        "enum": [
                            "advance_time", "advance_world", "create_place", "get_place", "update_place",
                            "weather", "clock", "travel", "help"
                        ]
                    },
                    "sub_action": { "type": "string", "description": "update_place(weather|add_condition|remove_condition|control|landmark|route), clock(create|tick|update|list), weather(generate|advance|get), travel(upsert_route|list_routes|update_spatial|calculate|advance|explore|upsert_grid|list_grids|get_grid|set_cell|clear_cell|auto_layout_grid)." },
                    "target_op": { "type": "string" },
                    "minutes": { "type": "integer" },
                    "duration_hours": { "type": "integer" },
                    "place_id": { "type": "string" },
                    "name": { "type": "string" },
                    "clock_id": { "type": "string" },
                    "segments": { "type": "integer" },
                    "delta": { "type": "integer" },
                    "cadence_hours": { "type": "integer" },
                    "consequence_on_fill": { "type": "string" },
                    "auto_reset": { "type": "boolean" },
                    "from_place_id": { "type": "string" },
                    "to_place_id": { "type": "string" },
                    "grid_id": { "type": "string" },
                    "scale_kind": { "type": "string", "enum": ["world", "region", "settlement", "dungeon", "space_sector", "tactical"] },
                    "width": { "type": "integer" },
                    "height": { "type": "integer" },
                    "cell_scale_label": { "type": "string" },
                    "default_terrain": { "type": "string" },
                    "x": { "type": "integer" },
                    "y": { "type": "integer" },
                    "terrain": { "type": "string" },
                    "label": { "type": "string" },
                    "landmark_name": { "type": "string" },
                    "fog_status": { "type": "string", "enum": ["unexplored", "rumored", "surveyed", "charted"] },
                    "passable": { "type": "boolean" },
                    "hazards": { "type": "array", "items": { "type": "string" } },
                    "features": { "type": "array", "items": { "type": "string" } },
                    "district": { "type": "string" },
                    "saturation": { "type": "object", "additionalProperties": { "type": "integer" } },
                    "compact": { "type": "boolean" },
                    "cells": { "type": "array", "items": { "type": "object" } },
                    "center_x": { "type": "integer" },
                    "center_y": { "type": "integer" },
                    "radius": { "type": "integer" },
                    "notes": { "type": "string" },
                    "gm_notes": { "type": "string" },
                    "reason": { "type": "string" }
                },
                "required": ["op"]
            }
        },
        {
            "name": "society",
            "description": "Social graph, Factions, Epistemic Knowledge/witness beliefs, Law/Crimes/Reputation, and NPC Autonomy & Mobility. Call `op='help'` for exact structured keys.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "op": {
                        "type": "string",
                        "enum": [
                            "relation", "remove_relation", "record_knowledge", "propagate_knowledge",
                            "faction", "law", "autonomy", "help"
                        ]
                    },
                    "sub_action": { "type": "string", "description": "faction(upsert|get|list|modify_resource|add_member), law(upsert_jurisdiction|record_crime|update_warrant|modify_reputation|get_reputation), autonomy(prepare|commit|auto_mechanical|configure_mobility|dispatch_trip|tick_movements|list_movements)." },
                    "target_op": { "type": "string" },
                    "source_id": { "type": "string" },
                    "relation_type": { "type": "string" },
                    "target_id": { "type": "string" },
                    "strength": { "type": "integer" },
                    "dimensions": { "type": "object" },
                    "subject": { "type": "string" },
                    "claim": { "type": "string" },
                    "beliefs": { "type": "array", "items": { "type": "object" } },
                    "claim_id": { "type": "string" },
                    "to_actor_ids": { "type": "array", "items": { "type": "string" } },
                    "notes": { "type": "string" }
                },
                "required": ["op"]
            }
        },
        {
            "name": "codex",
            "description": "Lorebook (`upsert_lore`), physical readable Books/Scrolls/Manuals (`upsert_text`, `record_text_reading`), Entity Chronicles (`add_history`), Attachments/Reference Docs, and Narrative Events (`log_event`). Call `op='help'` for exact structured keys.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "op": {
                        "type": "string",
                        "enum": [
                            "upsert_lore", "upsert_text", "record_text_reading", "add_history",
                            "import_attachment", "create_reference_doc", "log_event", "help"
                        ]
                    },
                    "target_op": { "type": "string" },
                    "id": { "type": "string" },
                    "title": { "type": "string" },
                    "category": { "type": "string" },
                    "summary": { "type": "string" },
                    "body": { "type": "string" },
                    "content": { "type": "string" },
                    "text_id": { "type": "string" },
                    "reader_id": { "type": "string" },
                    "read_status": { "type": "string" },
                    "entity_id": { "type": "string" },
                    "entity_kind": { "type": "string" },
                    "details": { "type": "string" },
                    "visibility": { "type": "string" },
                    "always_include": { "type": "boolean" },
                    "tags": { "type": "array", "items": { "type": "string" } },
                    "keywords": { "type": "array", "items": { "type": "string" } },
                    "related_ids": { "type": "array", "items": { "type": "string" } }
                },
                "required": ["op"]
            }
        },
        {
            "name": "economy",
            "description": "Cohesive commerce & items hub: `execute_transaction` (ONE-CALL atomic currency+change, structured item delivery, weight_kg/item_economics, optional CatalogItem & encumbrance), `upsert_item` (auto-syncs weight_kg & inventory), encumbrance, and dynamic markets. Call `op='help'` for full schema.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "op": {
                        "type": "string",
                        "enum": [
                            "get_balances", "set_balance", "transfer_currency", "execute_transaction",
                            "check_encumbrance", "upsert_market", "get_market_prices", "update_market_supply",
                            "set_item_economics", "upsert_item", "tag_item", "transfer_catalog_item", "claim_discovery", "help"
                        ]
                    },
                    "target_op": { "type": "string" },
                    "owner_id": { "type": "string" },
                    "buyer_id": { "type": "string" },
                    "seller_id": { "type": "string" },
                    "from_id": { "type": "string" },
                    "to_id": { "type": "string" },
                    "amount": { "type": "integer" },
                    "currency": { "type": "string" },
                    "character_id": { "type": "string" },
                    "place_id": { "type": "string" },
                    "item_id": { "type": "string" },
                    "item_name": { "type": "string" },
                    "quantity": { "type": "integer" },
                    "weight_kg": { "type": "number" },
                    "base_value": { "type": "integer" },
                    "slot": { "type": "string" },
                    "tags": { "type": "array", "items": { "type": "string" } },
                    "equip_on_buy": { "type": "boolean" },
                    "catalog_item": { "type": "boolean" },
                    "discovery_id": { "type": "string" },
                    "name": { "type": "string" },
                    "garment_measurements": { "type": "object", "additionalProperties": { "type": "string" } },
                    "garment_cut": { "type": "string" },
                    "garment_taper": { "type": "string" },
                    "notes": { "type": "string" }
                },
                "required": ["op"]
            }
        },
        {
            "name": "admin",
            "description": "Campaign diagnostics, backups, metadata (`update_meta` with `ruleset_notes`/`append_ruleset_notes`), & structural refactoring. Call `op='help'` for full schema.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "op": {
                        "type": "string",
                        "enum": [
                            "diagnose", "cleanup", "backup", "restore_backup", "rollback", "compile_docs",
                            "update_meta", "reclassify", "rename_or_merge", "delete_entity",
                            "update_character_baseline", "update_place_baseline", "update_entity_history",
                            "update_attachment", "help"
                        ]
                    },
                    "target_op": { "type": "string" },
                    "dry_run": { "type": "boolean" },
                    "to_seq": { "type": "integer" },
                    "backup_filename": { "type": "string" },
                    "register": { "type": "string" },
                    "entity_id": { "type": "string" },
                    "old_id": { "type": "string" },
                    "new_id": { "type": "string" },
                    "name": { "type": "string" },
                    "description": { "type": "string" },
                    "ruleset_notes": { "type": "string" },
                    "append_ruleset_notes": { "type": "string" },
                    "global_weather": { "type": "string" },
                    "reason": { "type": "string" }
                },
                "required": ["op"]
            }
        },
        {
            "name": "manage_signals",
            "description": "Manage Chronicle Director's Channel GM Directives (`direct`, `list_directives`, `pause`, `resume`) and Engine Signals/Alarms (`list`, `acknowledge`, `resolve`, `emit`, `delete`). Director directives are always `gm_secret` and injected at the very top of `get_scene_context(perspective='gm')`.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "op": { "type": "string", "enum": ["list", "direct", "list_directives", "pause", "resume", "acknowledge", "resolve", "emit", "delete"], "default": "list" },
                    "signal_id": { "type": "string" },
                    "title": { "type": "string" },
                    "directive": { "type": "string" },
                    "priority": { "type": "string", "enum": ["critical", "warning", "info"] },
                    "entity_ids": { "type": "array", "items": { "type": "string" } },
                    "location_id": { "type": "string" },
                    "checklist": { "type": "array", "items": { "type": "string" } },
                    "status": { "type": "string", "enum": ["all", "active", "paused", "acknowledged", "resolved"] },
                    "perspective": { "type": "string" },
                    "place_id": { "type": "string" },
                    "character_ids": { "type": "array", "items": { "type": "string" } }
                }
            }
        },
        {
            "name": "manage_routines",
            "description": "Manage standing recurring character habits, work shifts, training regimens, and living upkeep (`list`, `upsert`, `delete`).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "op": { "type": "string", "enum": ["list", "upsert", "delete"], "default": "list" },
                    "character_id": { "type": "string" },
                    "routine_id": { "type": "string" },
                    "routine": { "type": "object" }
                }
            }
        }
    ]);
    let mut list = arr.as_array().cloned().unwrap_or_default();
    for tool in &mut list {
        if let Some(schema) = tool.get_mut("inputSchema").and_then(|v| v.as_object_mut()) {
            schema
                .entry("additionalProperties".to_string())
                .or_insert(Value::Bool(true));
        }
    }
    list
}

pub(crate) fn unified_domain_tool_definitions(include_admin: bool) -> Vec<Value> {
    let mut out = Vec::new();
    let domain_list = unified_domain_only_definitions();
    for t in domain_list {
        let name = t.get("name").and_then(|v| v.as_str()).unwrap_or("");
        if matches!(name, "manage_signals" | "manage_routines") {
            continue;
        }
        if name == "admin" && !include_admin {
            continue;
        }
        out.push(t);
    }
    // Include `commit_turn`, `gm_start_session`, `search`, and `fetch` in every sanitized profile!
    for extra in extra_rpg_ai_tools() {
        let name = extra.get("name").and_then(|v| v.as_str()).unwrap_or("");
        if matches!(
            name,
            "commit_turn" | "gm_start_session" | "search" | "fetch"
        ) {
            out.push(extra);
        }
    }
    out
}
