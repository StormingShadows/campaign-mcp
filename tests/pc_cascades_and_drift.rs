use chronicle::engine::CampaignEngine;
use chronicle::maintenance::diagnose_campaign;
use chronicle::mcp::execute_tool;
use serde_json::json;
use tempfile::TempDir;

fn init_test_campaign() -> (TempDir, CampaignEngine) {
    let dir = TempDir::new().expect("tempdir");
    let mut engine = CampaignEngine::open(dir.path()).expect("open campaign");
    engine.set_auto_compile(false);
    engine
        .init_campaign(
            "PC Drift Test Campaign",
            "Regression suite for PC cascades, removals, and drift detection",
            "xianxia",
            None,
        )
        .expect("init campaign");
    let _ = execute_tool(
        &engine,
        "world",
        json!({
            "op": "create_place",
            "id": "hall",
            "name": "Hall of Still Waters",
            "place_type": "building",
            "description": "Quiet clinical hall"
        }),
    )
    .expect("create place");
    let _ = execute_tool(
        &engine,
        "character",
        json!({
            "op": "create",
            "id": "hero",
            "name": "Yan Shichuan",
            "kind": "pc",
            "initial_location": "hall",
            "archetype": "Cultivator",
            "initial_stats": {"Strength": 12, "Wisdom": 16}
        }),
    )
    .expect("create pc");
    (dir, engine)
}

#[test]
fn test_skill_and_technique_removal_event_sourced() {
    let (_dir, engine) = init_test_campaign();

    // Add two skills and two techniques
    execute_tool(
        &engine,
        "character",
        json!({
            "op": "skill",
            "character_id": "hero",
            "name": "Dishwashing",
            "rank": "Novice",
            "governing_stat": "Constitution",
            "description": "Scrubbing pots"
        }),
    )
    .expect("add skill 1");
    execute_tool(
        &engine,
        "character",
        json!({
            "op": "skill",
            "character_id": "hero",
            "name": "Carpentry",
            "rank": "Master",
            "governing_stat": "Dexterity",
            "description": "Fine joinery"
        }),
    )
    .expect("add skill 2");
    execute_tool(
        &engine,
        "character",
        json!({
            "op": "technique",
            "character_id": "hero",
            "name": "Obsolete Stance",
            "tier": "Mortal",
            "mastery": "Novice"
        }),
    )
    .expect("add tech 1");
    execute_tool(
        &engine,
        "character",
        json!({
            "op": "technique",
            "character_id": "hero",
            "name": "Water-Silk Binding Thread",
            "tier": "Foundation",
            "mastery": "Skilled"
        }),
    )
    .expect("add tech 2");

    // Remove Dishwashing via sub_action='remove' and Obsolete Stance via remove=true
    let rm_skill = execute_tool(
        &engine,
        "character",
        json!({
            "op": "skill",
            "sub_action": "remove",
            "character_id": "hero",
            "name": "Dishwashing",
            "reason": "Pruned trivial micro-skill"
        }),
    )
    .expect("remove skill");
    assert_eq!(rm_skill["removed"], "Dishwashing");

    let rm_tech = execute_tool(
        &engine,
        "character",
        json!({
            "op": "technique",
            "character_id": "hero",
            "name": "Obsolete Stance",
            "remove": true,
            "reason": "Superseded"
        }),
    )
    .expect("remove technique");
    assert_eq!(rm_tech["removed"], "Obsolete Stance");

    let proj = engine.get_character("hero", None).expect("get hero");
    assert_eq!(proj.current.skills.len(), 1);
    assert_eq!(proj.current.skills[0].name, "Carpentry");
    assert_eq!(proj.current.techniques.len(), 1);
    assert_eq!(proj.current.techniques[0].name, "Water-Silk Binding Thread");

    // Verify hash chain remains 100% valid
    let rep = engine
        .db()
        .verify_event_chain_detailed()
        .expect("verify chain");
    assert!(
        rep.valid,
        "SHA-256 hash chain must remain valid after SkillRemoved/TechniqueRemoved"
    );
}

#[test]
fn test_pc_sheet_id_aliases_and_set_active_outfit_validation() {
    let (_dir, engine) = init_test_campaign();

    // trait_id alias must update in-place instead of creating a duplicate when name changes
    execute_tool(
        &engine,
        "character",
        json!({
            "op": "pc_sheet",
            "sub_action": "upsert_trait",
            "character_id": "hero",
            "trait_id": "yin-cistern",
            "name": "Yin Cistern (Layer 9)",
            "rank_or_grade": "Layer 9/9"
        }),
    )
    .expect("create trait");
    execute_tool(
        &engine,
        "character",
        json!({
            "op": "pc_sheet",
            "sub_action": "upsert_trait",
            "character_id": "hero",
            "trait_id": "yin-cistern",
            "name": "Yin Cistern (Foundation)",
            "rank_or_grade": "Foundation Layer 3/9"
        }),
    )
    .expect("update trait via trait_id");

    let prof = engine.get_character_profile("hero").expect("profile");
    assert_eq!(
        prof.traits_and_perks.len(),
        1,
        "trait_id must upsert without duplicating"
    );
    assert_eq!(prof.traits_and_perks[0].id, "yin-cistern");
    assert_eq!(prof.traits_and_perks[0].name, "Yin Cistern (Foundation)");

    // remove_trait via trait_id
    execute_tool(
        &engine,
        "character",
        json!({
            "op": "pc_sheet",
            "sub_action": "remove_trait",
            "character_id": "hero",
            "trait_id": "yin-cistern"
        }),
    )
    .expect("remove trait via trait_id");
    assert!(engine
        .get_character_profile("hero")
        .unwrap()
        .traits_and_perks
        .is_empty());

    // proficiency_id alias on upsert + adjust + remove
    execute_tool(
        &engine,
        "character",
        json!({
            "op": "pc_sheet",
            "sub_action": "upsert_proficiency",
            "character_id": "hero",
            "proficiency_id": "cred-joiner",
            "name": "Joiner's Credential",
            "rank": "Competent"
        }),
    )
    .expect("upsert prof");
    execute_tool(
        &engine,
        "character",
        json!({
            "op": "pc_sheet",
            "sub_action": "adjust_proficiency_xp",
            "character_id": "hero",
            "proficiency_id": "cred-joiner",
            "delta_xp": 120
        }),
    )
    .expect("adjust prof xp");
    execute_tool(
        &engine,
        "character",
        json!({
            "op": "pc_sheet",
            "sub_action": "remove_proficiency",
            "character_id": "hero",
            "proficiency_id": "cred-joiner"
        }),
    )
    .expect("remove prof via proficiency_id");
    assert!(engine
        .get_character_profile("hero")
        .unwrap()
        .proficiencies
        .is_empty());

    // outfit_id alias + strict validation in set_active_outfit
    execute_tool(
        &engine,
        "character",
        json!({
            "op": "pc_sheet",
            "sub_action": "upsert_outfit",
            "character_id": "hero",
            "outfit_id": "winter-celadon",
            "name": "Winter Celadon Robes",
            "outer_layer": "Wadded Coat"
        }),
    )
    .expect("upsert outfit");

    let bad_set = execute_tool(
        &engine,
        "character",
        json!({
            "op": "pc_sheet",
            "sub_action": "set_active_outfit",
            "character_id": "hero",
            "outfit_id": "does-not-exist",
            "sync_equipment": false
        }),
    );
    assert!(
        bad_set.is_err(),
        "set_active_outfit must reject unknown outfit IDs"
    );

    execute_tool(
        &engine,
        "character",
        json!({
            "op": "pc_sheet",
            "sub_action": "set_active_outfit",
            "character_id": "hero",
            "outfit_id": "winter-celadon",
            "sync_equipment": false
        }),
    )
    .expect("set valid outfit");
    assert_eq!(
        engine
            .get_character_profile("hero")
            .unwrap()
            .avatar
            .active_outfit,
        "winter-celadon"
    );
}

#[test]
fn test_stage_transition_rule_updates_parallel_fields_and_flags_dirty_ones() {
    let (_dir, engine) = init_test_campaign();

    // Seed avatar prose, constitution, tempering, a linked technique, and a trait to retire
    execute_tool(
        &engine,
        "character",
        json!({
            "op": "pc_sheet",
            "sub_action": "update_avatar",
            "character_id": "hero",
            "height": "178.0 cm",
            "weight": "80.0 kg",
            "visual_prompt_anchor": "Tall figure, 178.0 cm, 80.0 kg",
            "body_constitution": "Body Layer 1/9 baseline",
            "body_tempering": "Manual Layer 1/9 baseline"
        }),
    )
    .expect("seed avatar");
    execute_tool(
        &engine,
        "character",
        json!({
            "op": "pc_sheet",
            "sub_action": "upsert_trait",
            "character_id": "hero",
            "trait_id": "old-layer-1-trait",
            "name": "Old Layer 1 Trait"
        }),
    )
    .expect("seed trait");
    execute_tool(
        &engine,
        "character",
        json!({
            "op": "technique",
            "character_id": "hero",
            "name": "Still Water Manual",
            "tier": "Body Layer 1/9",
            "mastery": "Layer 1/9",
            "progression_track_id": "still-water"
        }),
    )
    .expect("seed linked technique");

    // Enroll track with two stage rules:
    // - Layer 2/9 omits visual_prompt_anchor / body_constitution / body_tempering -> must report dirty_fields!
    // - Layer 3/9 supplies all new fields + retire_traits + replace_track_properties -> clean!
    execute_tool(
        &engine,
        "progression",
        json!({
            "op": "enroll_track",
            "character_id": "hero",
            "track_id": "still-water",
            "name": "Still Water",
            "track_kind": "parallel_manual",
            "major_stage_name": "Body",
            "sub_stage": 1,
            "sub_stage_max": 9,
            "xp_to_next": 100,
            "active_properties": ["Layer 1/9 old property"],
            "stage_rules": {
                "0:2": {
                    "height": "177.5 cm",
                    "weight": "76.0 kg",
                    "appearance_stage": "Body Layer 2/9"
                },
                "0:3": {
                    "height": "177.1 cm",
                    "weight": "72.9 kg",
                    "appearance_stage": "Body Layer 3/9",
                    "visual_prompt_anchor": "Tall figure, 177.1 cm, 72.9 kg",
                    "body_constitution": "Body Layer 3/9 updated",
                    "body_tempering": "Manual Layer 3/9 updated",
                    "retire_traits": ["old-layer-1-trait"],
                    "replace_track_properties": ["Body (Layer 3/9) clean property"]
                }
            }
        }),
    )
    .expect("enroll track");

    // Advance 1 -> 2: expect dirty_fields populated!
    let adv2 = execute_tool(
        &engine,
        "progression",
        json!({
            "op": "advance_xp",
            "character_id": "hero",
            "track_id": "still-water",
            "delta_xp": 100,
            "reason": "Reach layer 2"
        }),
    )
    .expect("advance to layer 2");
    let dirty2: Vec<String> = adv2["dirty_fields"]
        .as_array()
        .expect("dirty_fields must be surfaced on layer 2")
        .iter()
        .filter_map(|v| v.as_str().map(str::to_string))
        .collect();
    assert!(dirty2.iter().any(|d| d == "avatar.visual_prompt_anchor"));
    assert!(dirty2.iter().any(|d| d == "profile.body_constitution"));
    assert!(dirty2.iter().any(|d| d == "profile.body_tempering"));
    assert!(dirty2.iter().any(|d| d == "technique:Still Water Manual"));

    // Advance 2 -> 3: new StageTransitionRule fields apply automatically!
    let _adv3 = execute_tool(
        &engine,
        "progression",
        json!({
            "op": "advance_xp",
            "character_id": "hero",
            "track_id": "still-water",
            "delta_xp": 100,
            "reason": "Reach layer 3"
        }),
    )
    .expect("advance to layer 3");
    let prof = engine.get_character_profile("hero").unwrap();
    assert_eq!(
        prof.avatar.visual_prompt_anchor,
        "Tall figure, 177.1 cm, 72.9 kg"
    );
    assert_eq!(prof.body_constitution, "Body Layer 3/9 updated");
    assert_eq!(prof.body_tempering, "Manual Layer 3/9 updated");
    assert!(
        prof.traits_and_perks.is_empty(),
        "old-layer-1-trait should be retired"
    );
    let tr = engine
        .db()
        .get_character_progression("hero", "still-water")
        .unwrap()
        .unwrap();
    assert_eq!(
        tr.active_properties,
        vec!["Body (Layer 3/9) clean property"]
    );
}

#[test]
fn test_equipment_reverse_outfit_drift_cascade_and_multi_separator_prune() {
    let (_dir, engine) = init_test_campaign();

    // Acquire and equip two items, register an outfit referencing both (using ';' separator)
    execute_tool(
        &engine,
        "character",
        json!({
            "op": "equipment",
            "sub_action": "acquire",
            "character_id": "hero",
            "name": "Summer Robes",
            "equipped": true,
            "slot": "Body",
            "tags": ["clothing"]
        }),
    )
    .expect("acquire robes");
    execute_tool(
        &engine,
        "character",
        json!({
            "op": "equipment",
            "sub_action": "acquire",
            "character_id": "hero",
            "name": "Jade Token",
            "equipped": true,
            "slot": "Belt",
            "tags": ["gear"]
        }),
    )
    .expect("acquire token");
    execute_tool(
        &engine,
        "character",
        json!({
            "op": "pc_sheet",
            "sub_action": "upsert_outfit",
            "character_id": "hero",
            "outfit_id": "summer-set",
            "name": "Summer Set",
            "outer_layer": "Summer Robes",
            "accessories": "Jade Token; Silver Sash",
            "set_active": true
        }),
    )
    .expect("upsert outfit");

    // Unequipping Summer Robes directly must emit an Outfit drift cascade warning
    let unequip = execute_tool(
        &engine,
        "character",
        json!({
            "op": "equipment",
            "sub_action": "unequip",
            "character_id": "hero",
            "name": "Summer Robes"
        }),
    )
    .expect("unequip robes");
    let cascades: Vec<String> = unequip["_cascades"]
        .as_array()
        .expect("_cascades present")
        .iter()
        .filter_map(|v| v.as_str().map(str::to_string))
        .collect();
    assert!(
        cascades.iter().any(|c| c.contains("Outfit drift")),
        "expected Outfit drift cascade, got: {:?}",
        cascades
    );

    // Removing Jade Token to 0 must prune it even from ';'-separated accessories
    execute_tool(
        &engine,
        "character",
        json!({
            "op": "equipment",
            "sub_action": "remove",
            "character_id": "hero",
            "name": "Jade Token",
            "quantity": 1
        }),
    )
    .expect("remove token");
    let prof = engine.get_character_profile("hero").unwrap();
    assert_eq!(prof.avatar.outfits[0].accessories, "Silver Sash");
}

#[test]
fn test_diagnose_detects_pc_staleness_and_clears_after_sync() {
    let (_dir, engine) = init_test_campaign();

    // Create deliberate drift across visual_prompt, body_constitution, linked technique, active_outfit, and skill metadata
    execute_tool(
        &engine,
        "character",
        json!({
            "op": "equipment",
            "sub_action": "acquire",
            "character_id": "hero",
            "name": "Thin Robes",
            "equipped": false,
            "tags": ["clothing"]
        }),
    )
    .expect("acquire");
    execute_tool(
        &engine,
        "character",
        json!({
            "op": "pc_sheet",
            "sub_action": "upsert_outfit",
            "character_id": "hero",
            "outfit_id": "thin-set",
            "name": "Thin Set",
            "outer_layer": "Thin Robes",
            "set_active": true
        }),
    )
    .expect("outfit");
    execute_tool(
        &engine,
        "character",
        json!({
            "op": "pc_sheet",
            "sub_action": "update_avatar",
            "character_id": "hero",
            "height": "177.1 cm",
            "weight": "72.9 kg",
            "visual_prompt_anchor": "Slender figure, 177.4 cm, 74.4 kg",
            "body_constitution": "Body Layer 5/9 stale",
            "body_tempering": "Manual Layer 5/9 stale"
        }),
    )
    .expect("avatar");
    execute_tool(
        &engine,
        "progression",
        json!({
            "op": "enroll_track",
            "character_id": "hero",
            "track_id": "body-track",
            "name": "Body Track",
            "track_kind": "parallel_manual",
            "major_stage_name": "Bone & Marrow",
            "sub_stage": 7,
            "sub_stage_max": 9,
            "xp_to_next": 500
        }),
    )
    .expect("track");
    execute_tool(
        &engine,
        "character",
        json!({
            "op": "technique",
            "character_id": "hero",
            "name": "Body Art",
            "tier": "Bone & Marrow Layer 5/9",
            "mastery": "Layer 5/9",
            "progression_track_id": "body-track"
        }),
    )
    .expect("tech");
    execute_tool(
        &engine,
        "character",
        json!({
            "op": "skill",
            "character_id": "hero",
            "name": "Nameless Art",
            "xp": 50
        }),
    )
    .expect("skill");

    let diag = diagnose_campaign(&engine).expect("diagnose");
    let codes: Vec<&str> = diag.findings.iter().map(|f| f.code.as_str()).collect();
    assert!(
        codes.contains(&"ACTIVE_OUTFIT_DRIFT"),
        "missing ACTIVE_OUTFIT_DRIFT: {:?}",
        codes
    );
    assert!(
        codes.contains(&"STALE_VISUAL_PROMPT_METRICS"),
        "missing STALE_VISUAL_PROMPT_METRICS: {:?}",
        codes
    );
    assert!(
        codes.contains(&"STALE_PROFILE_STAGE_REF"),
        "missing STALE_PROFILE_STAGE_REF: {:?}",
        codes
    );
    assert!(
        codes.contains(&"STALE_LINKED_TECHNIQUE"),
        "missing STALE_LINKED_TECHNIQUE: {:?}",
        codes
    );
    assert!(
        codes.contains(&"SKILL_MISSING_METADATA"),
        "missing SKILL_MISSING_METADATA: {:?}",
        codes
    );
}

#[test]
fn test_compiler_renders_pc_structured_goals_and_hides_npc_structured_goals() {
    let (dir, engine) = init_test_campaign();

    // Add an NPC with a secret structured goal, and a PC with an active structured goal
    execute_tool(
        &engine,
        "character",
        json!({
            "op": "create",
            "id": "schemer",
            "name": "Hallmaster Bai",
            "kind": "npc",
            "initial_location": "hall",
            "archetype": "Patron"
        }),
    )
    .expect("create npc");
    execute_tool(
        &engine,
        "character",
        json!({
            "op": "profile",
            "character_id": "hero",
            "structured_goals": [
                {
                    "goal_id": "pc-spring-goal",
                    "description": "Reach Foundation Layer 4 cleanly",
                    "priority": 9,
                    "progress": 3,
                    "target": 9,
                    "status": "active"
                }
            ]
        }),
    )
    .expect("pc goal");
    execute_tool(
        &engine,
        "character",
        json!({
            "op": "profile",
            "character_id": "schemer",
            "structured_goals": [
                {
                    "goal_id": "npc-secret-agenda",
                    "description": "Secretly audit the off-ledger modeling investment",
                    "priority": 10,
                    "progress": 4,
                    "target": 10,
                    "status": "active"
                }
            ]
        }),
    )
    .expect("npc goal");

    engine.compile_docs().expect("compile docs");

    let pc_pub = std::fs::read_to_string(dir.path().join("docs/characters/hero.md")).unwrap();
    assert!(
        pc_pub.contains("Reach Foundation Layer 4 cleanly"),
        "PC public doc must render PC structured_goals"
    );

    let npc_pub = std::fs::read_to_string(dir.path().join("docs/characters/schemer.md")).unwrap();
    assert!(
        !npc_pub.contains("Secretly audit the off-ledger modeling investment"),
        "NPC public doc must NOT leak NPC structured_goals"
    );

    let npc_gm = std::fs::read_to_string(dir.path().join("docs/gm/characters/schemer.md")).unwrap();
    assert!(
        npc_gm.contains("Secretly audit the off-ledger modeling investment"),
        "NPC GM mirror doc MUST render NPC structured_goals"
    );
}
