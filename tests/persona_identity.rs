use chronicle::engine::CampaignEngine;
use chronicle::mcp::execute_tool;
use serde_json::json;

#[test]
fn persona_isolates_dual_bonds_reputation_and_reveals_collision() {
    let dir = tempfile::tempdir().expect("tempdir");
    let eng = CampaignEngine::open(dir.path()).expect("open");
    eng.init_campaign("Persona Test", "Dual-identity isolation test", "", None)
        .expect("init");

    // Create place, PC, unaware NPC (Tang), and aware NPC (Bai Lian)
    execute_tool(
        &eng,
        "create_place",
        json!({ "id": "garden", "name": "Hundred Blossoms Garden", "place_type": "estate" }),
    )
    .expect("place");
    execute_tool(
        &eng,
        "create_character",
        json!({
            "id": "yan-shichuan",
            "name": "Yan Shichuan",
            "title": "Inner Disciple 'Shen Qinglan'",
            "kind": "pc",
            "initial_location": "garden",
            "initial_stats": { "Wisdom": 18, "Intelligence": 14 }
        }),
    )
    .expect("pc");
    execute_tool(
        &eng,
        "create_character",
        json!({
            "id": "tang-meizhen",
            "name": "Tang Meizhen",
            "kind": "npc",
            "initial_location": "garden"
        }),
    )
    .expect("tang");
    execute_tool(
        &eng,
        "create_character",
        json!({
            "id": "doctor-bai-lian",
            "name": "Doctor Bai Lian",
            "kind": "npc",
            "initial_location": "garden"
        }),
    )
    .expect("bai-lian");

    // Register & activate cover persona 'shen-qinglan' owned by 'yan-shichuan'
    let up = execute_tool(
        &eng,
        "manage_player_character",
        json!({
            "action": "upsert_persona",
            "character_id": "yan-shichuan",
            "persona_id": "shen-qinglan",
            "display_name": "Shen Qinglan",
            "cover_role": "Hall of Still Waters Inner Disciple",
            "active": true,
            "known_linked_by": ["doctor-bai-lian"],
            "public_summary": "Quiet inner disciple in the Hall of Still Waters.",
            "gm_notes": "True identity is Lingzhou Master Joiner Yan Shichuan."
        }),
    )
    .expect("upsert persona");
    assert_eq!(up["persona"]["id"], "shen-qinglan");
    assert_eq!(up["persona"]["active"], true);

    // Tang Meizhen holds TWO completely separate bonds:
    // 1) Guarded/suspicious toward true identity Yan Shichuan
    // 2) Polite/cordial toward persona Shen Qinglan
    execute_tool(
        &eng,
        "adjust_bond",
        json!({
            "source_id": "tang-meizhen",
            "target_id": "yan-shichuan",
            "relation_type": "CONTRACTED_ARTISAN",
            "gradual": false,
            "also_shift_mood": false,
            "set": { "trust": 40, "respect": 60, "suspicion": 35 },
            "notes": "Remembered overreaching on eight-chest negotiation."
        }),
    )
    .expect("bond yan");
    let b_shen = execute_tool(
        &eng,
        "adjust_bond",
        json!({
            "source_id": "tang-meizhen",
            "target_id": "shen-qinglan",
            "relation_type": "INNER_HALL_JUNIOR",
            "gradual": false,
            "also_shift_mood": false,
            "set": { "trust": 55, "respect": 62, "warmth": 45 },
            "notes": "Polite, composed inner-hall junior in the Hall of Still Waters."
        }),
    )
    .expect("bond shen");
    assert_eq!(b_shen["target_id"], "shen-qinglan");

    // Separate reputation & obligations per persona
    execute_tool(
        &eng,
        "manage_law_and_reputation",
        json!({
            "action": "modify_reputation",
            "entity_id": "yan-shichuan",
            "target_group_id": "stone-seal-guild",
            "delta": 62,
            "notes": "Master Yan's guild standing"
        }),
    )
    .expect("rep yan");
    let rep_shen = execute_tool(
        &eng,
        "manage_law_and_reputation",
        json!({
            "action": "modify_reputation",
            "entity_id": "shen-qinglan",
            "target_group_id": "baihua-branch",
            "delta": 58,
            "notes": "Shen Qinglan's branch standing"
        }),
    )
    .expect("rep shen");
    assert_eq!(rep_shen["reputation"]["entity_id"], "shen-qinglan");

    let ob_shen = execute_tool(
        &eng,
        "manage_law_and_reputation",
        json!({
            "action": "upsert_obligation",
            "obligation_id": "baihua-term",
            "creditor_id": "baihua-branch",
            "debtor_id": "shen-qinglan",
            "kind": "sect_duty",
            "weight": 90,
            "summary": "5-year Hall of Still Waters term."
        }),
    )
    .expect("ob shen");
    assert_eq!(ob_shen["obligation"]["debtor_id"], "shen-qinglan");

    // Mechanical resolve_check using persona ID seamlessly hydrates physical owner's Wisdom 18 (+4)!
    let chk = execute_tool(
        &eng,
        "resolve_check",
        json!({
            "actor_id": "shen-qinglan",
            "action": "Read pulse stability",
            "stat": "Wisdom",
            "difficulty": 12,
            "seed": 42
        }),
    )
    .expect("resolve check via persona");
    assert_eq!(chk["actor_id"], "yan-shichuan");

    // Scene Context (GM POV) isolates Tang's true-identity bond & warns GM not to bleed!
    let gm_ctx = execute_tool(
        &eng,
        "get_scene_context",
        json!({
            "place_id": "garden",
            "character_ids": ["yan-shichuan", "tang-meizhen", "doctor-bai-lian"],
            "perspective": "gm",
            "format": "json"
        }),
    )
    .expect("gm context");
    let edges = gm_ctx["knowledge_graph_edges"].as_array().expect("edges");
    assert!(
        edges
            .iter()
            .any(|e| e["source_id"] == "tang-meizhen" && e["target_id"] == "shen-qinglan"),
        "active persona bond should be present in live graph"
    );
    assert!(
        !edges
            .iter()
            .any(|e| e["source_id"] == "tang-meizhen" && e["target_id"] == "yan-shichuan"),
        "unaware NPC's true-identity edge MUST be isolated out of live active graph"
    );
    let gm_secrets = gm_ctx["gm_only_secrets"].as_array().expect("gm secrets");
    let joined_secrets: String = gm_secrets
        .iter()
        .filter_map(|v| v.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(joined_secrets.contains("PERSONA ISOLATION (DO NOT BLEED)"));
    assert!(joined_secrets.contains("PERSONA AWARE (`doctor-bai-lian`)"));

    // Scene Context (Player POV) leaks zero GM isolation/awareness secrets
    let pl_ctx = execute_tool(
        &eng,
        "get_scene_context",
        json!({
            "place_id": "garden",
            "character_ids": ["yan-shichuan", "tang-meizhen", "doctor-bai-lian"],
            "perspective": "player",
            "format": "json"
        }),
    )
    .expect("player context");
    assert!(pl_ctx["gm_only_secrets"]
        .as_array()
        .map(|a| a.is_empty())
        .unwrap_or(true));

    // Now reveal the persona to Tang Meizhen -> must detect dual-attachment collision!
    let rev = execute_tool(
        &eng,
        "manage_player_character",
        json!({
            "action": "reveal_persona",
            "persona_id": "shen-qinglan",
            "observer_id": "tang-meizhen",
            "reason": "Recognized Yan's cedar joinery habit."
        }),
    )
    .expect("reveal");
    assert_eq!(rev["newly_revealed"], true);
    assert_eq!(rev["dual_attachment_collision"], true);
    assert_eq!(rev["observer_persona_bonds"].as_array().unwrap().len(), 1);
    assert_eq!(
        rev["observer_true_identity_bonds"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    // Diagnostics must accept persona targets with 0 errors/warnings
    let diag = execute_tool(&eng, "diagnose_campaign", json!({})).expect("diag");
    assert_eq!(diag["error_count"], 0);
    assert_eq!(diag["warning_count"], 0);
}
