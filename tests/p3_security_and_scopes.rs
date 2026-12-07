use chronicle::autonomy::CharacterProfileExt;
use chronicle::crypto::is_encrypted;
use chronicle::engine::CampaignEngine;
use chronicle::mcp::{execute_tool, ScopedToken, ToolScope};
use chronicle::web::dispatch_http_with_scoped_tokens;
use rusqlite::Connection;
use serde_json::json;
use std::collections::BTreeMap;
use tempfile::TempDir;

fn init_test_engine() -> (TempDir, CampaignEngine) {
    let tmp = TempDir::new().unwrap();
    let engine = CampaignEngine::open(tmp.path()).unwrap();
    engine
        .init_campaign(
            "P3 Security Test",
            "Testing P3 scopes, HMAC, and encryption",
            "",
            None,
        )
        .unwrap();
    execute_tool(
        &engine,
        "create_place",
        json!({ "id": "hall", "name": "Test Hall", "place_type": "building" }),
    )
    .unwrap();
    execute_tool(
        &engine,
        "create_character",
        json!({ "id": "hero", "name": "Hero", "kind": "pc", "initial_location": "hall" }),
    )
    .unwrap();
    execute_tool(
        &engine,
        "upsert_lore",
        json!({
            "id": "hidden-plot",
            "title": "Hidden Plot",
            "category": "plot",
            "summary": "Secret conspiracy",
            "body": "The steward forged the imperial jade seal.",
            "visibility": "gm_secret",
            "always_include": true
        }),
    )
    .unwrap();
    (tmp, engine)
}

fn auth_hdr(tok: &str) -> BTreeMap<String, String> {
    let mut h = BTreeMap::new();
    h.insert("authorization".to_string(), format!("Bearer {tok}"));
    h
}

#[test]
fn test_per_model_scoped_tokens_enforce_read_write_admin_boundaries() {
    let (_tmp, engine) = init_test_engine();
    let tokens = vec![
        ScopedToken::parse("player-assistant:read-public:tok-pub").unwrap(),
        ScopedToken::parse("recap-model:read:tok-read").unwrap(),
        ScopedToken::parse("session-gm:write:tok-write").unwrap(),
        ScopedToken::parse("lead-admin:admin:tok-admin").unwrap(),
    ];

    // 1. Missing or invalid token -> 401
    let (st, _, _) = dispatch_http_with_scoped_tokens(
        &engine,
        &tokens,
        "POST",
        "/api/tool/campaign_status",
        BTreeMap::new(),
        b"{}",
    );
    assert_eq!(st, 401);

    // 2. read-public: can read context (with gm_secrets forced stripped!), blocked from writes
    let (st, _, body) = dispatch_http_with_scoped_tokens(
        &engine,
        &tokens,
        "POST",
        "/api/tool/get_scene_context",
        auth_hdr("tok-pub"),
        br#"{"location_id":"hall","perspective":"gm","include_gm_secrets":true}"#,
    );
    assert_eq!(st, 200);
    let txt = String::from_utf8_lossy(&body);
    assert!(
        !txt.contains("forged the imperial jade seal"),
        "read-public token must NEVER see gm_secret lore even if it requests perspective=gm"
    );

    let (st, _, _) = dispatch_http_with_scoped_tokens(
        &engine,
        &tokens,
        "POST",
        "/api/tool/advance_time",
        auth_hdr("tok-pub"),
        br#"{"minutes":10}"#,
    );
    assert_eq!(st, 403);

    // 3. read: can read GM secrets, blocked from advance_time and mutating REST endpoints
    let (st, _, body) = dispatch_http_with_scoped_tokens(
        &engine,
        &tokens,
        "POST",
        "/api/tool/get_scene_context",
        auth_hdr("tok-read"),
        br#"{"location_id":"hall","perspective":"gm"}"#,
    );
    assert_eq!(st, 200);
    assert!(String::from_utf8_lossy(&body).contains("forged the imperial jade seal"));

    let (st, _, _) = dispatch_http_with_scoped_tokens(
        &engine,
        &tokens,
        "POST",
        "/api/tool/advance_time",
        auth_hdr("tok-read"),
        br#"{"minutes":10}"#,
    );
    assert_eq!(st, 403);

    let (st, _, _) = dispatch_http_with_scoped_tokens(
        &engine,
        &tokens,
        "POST",
        "/api/relations/adjust_bond",
        auth_hdr("tok-read"),
        br#"{"source_id":"hero","target_id":"hall","axis":"warmth","delta":5}"#,
    );
    assert_eq!(st, 403);

    // 4. write: allowed to advance_time, BLOCKED from destructive admin tools (including smuggled inside commit_turn!)
    let (st, _, _) = dispatch_http_with_scoped_tokens(
        &engine,
        &tokens,
        "POST",
        "/api/tool/advance_time",
        auth_hdr("tok-write"),
        br#"{"minutes":15,"reason":"Session play"}"#,
    );
    assert_eq!(st, 200);

    let (st, _, _) = dispatch_http_with_scoped_tokens(
        &engine,
        &tokens,
        "POST",
        "/api/tool/delete_entity",
        auth_hdr("tok-write"),
        br#"{"entity_type":"lore","id":"hidden-plot","reason":"Should be blocked"}"#,
    );
    assert_eq!(st, 403);

    let (st, _, _) = dispatch_http_with_scoped_tokens(
        &engine,
        &tokens,
        "POST",
        "/api/tool/commit_turn",
        auth_hdr("tok-write"),
        br#"{"actions":[{"tool":"delete_entity","args":{"entity_type":"lore","id":"hidden-plot"}}]}"#,
    );
    assert_eq!(st, 403);

    // 5. MCP /mcp endpoint enforces scopes too (write model blocked from rollback_to_event)
    let mcp_req = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": { "name": "rollback_to_event", "arguments": { "to_seq": 1 } }
    });
    let (st, _, body) = dispatch_http_with_scoped_tokens(
        &engine,
        &tokens,
        "POST",
        "/mcp",
        auth_hdr("tok-write"),
        &serde_json::to_vec(&mcp_req).unwrap(),
    );
    assert_eq!(st, 200);
    let mcp_resp: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(mcp_resp["result"]["isError"], true);
    assert!(mcp_resp["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("Forbidden"));

    // 6. admin: permitted to run admin tools
    let (st, _, _) = dispatch_http_with_scoped_tokens(
        &engine,
        &tokens,
        "POST",
        "/api/tool/backup_campaign",
        auth_hdr("tok-admin"),
        br#"{"label":"admin-ok"}"#,
    );
    assert_eq!(st, 200);
    assert_eq!(ToolScope::parse("read-public").unwrap(), ToolScope::ReadPublic);
}

#[test]
fn test_hmac_signed_audit_log_and_incremental_chain_verification() {
    let (tmp, engine) = init_test_engine();

    // Warm up cached verifier on legacy unsigned events
    let rep0 = engine.db().verify_event_chain_detailed_cached().unwrap();
    assert!(rep0.valid);
    assert_eq!(rep0.hmac_verified, None);
    let unsigned_before = rep0.total_events;

    // Enable HMAC-SHA256 audit signing and append new signed events
    engine.db().set_audit_key(Some(b"audit-signing-secret-01".to_vec()));
    execute_tool(
        &engine,
        "advance_time",
        json!({ "minutes": 30, "reason": "First signed event" }),
    )
    .unwrap();
    execute_tool(
        &engine,
        "advance_time",
        json!({ "minutes": 30, "reason": "Second signed event" }),
    )
    .unwrap();

    // Full verification + incremental cached verification both pass with signed_events == 2
    let rep_full = engine.db().verify_event_chain_detailed().unwrap();
    assert!(rep_full.valid);
    assert_eq!(rep_full.hmac_verified, Some(true));
    assert_eq!(rep_full.signed_events, Some(2));
    assert_eq!(rep_full.unsigned_events, Some(unsigned_before));

    let rep_cached = engine.db().verify_event_chain_detailed_cached().unwrap();
    assert!(rep_cached.valid);
    assert_eq!(rep_cached.total_events, rep_full.total_events);

    // Append one more event and confirm O(tail) incremental verification advances cleanly
    execute_tool(
        &engine,
        "advance_time",
        json!({ "minutes": 15, "reason": "Third signed event" }),
    )
    .unwrap();
    let rep_inc = engine.db().verify_event_chain_detailed_cached().unwrap();
    assert!(rep_inc.valid);
    assert_eq!(rep_inc.total_events, rep_full.total_events + 1);
    assert_eq!(rep_inc.signed_events, Some(3));
    assert_eq!(rep_inc.hmac_verified, Some(true));

    // Tamper directly with the stored HMAC signature in SQLite -> caught immediately!
    let raw = Connection::open(tmp.path().join("campaign.db")).unwrap();
    raw.execute(
        "UPDATE events SET hmac_sig = 'deadbeef00000000000000000000000000000000000000000000000000000000' WHERE seq = (SELECT MAX(seq) FROM events)",
        [],
    )
    .unwrap();
    let rep_bad = engine.db().verify_event_chain_detailed().unwrap();
    assert!(!rep_bad.valid);
    assert_eq!(rep_bad.failure_kind.as_deref(), Some("hmac_mismatch"));
    assert_eq!(rep_bad.hmac_verified, Some(false));
}

#[test]
fn test_at_rest_gm_secret_encryption_and_retroactive_migration() {
    let (tmp, engine) = init_test_engine();

    // Add a StoryText with gm_notes and a CharacterProfile with a secret BEFORE enabling encryption
    execute_tool(
        &engine,
        "upsert_text",
        json!({
            "id": "sealed-scroll",
            "title": "Sealed Scroll",
            "medium": "scroll",
            "summary": "Old scroll",
            "content": "Public outer verse",
            "gm_notes": "Secret key phrase is moonlit-cedar."
        }),
    )
    .unwrap();
    let prof = CharacterProfileExt {
        character_id: "hero".to_string(),
        secrets: vec!["Hero is actually the missing heir.".to_string()],
        ..Default::default()
    };
    engine.db().upsert_character_profile(&prof).unwrap();

    // Retroactively encrypt all existing gm_secret data at rest
    engine.db().set_secret_key(Some(b"campaign-vault-master-key".to_vec()));
    let (lore_n, text_n, prof_n) = engine.db().encrypt_all_gm_secrets().unwrap();
    assert_eq!(lore_n, 1);
    assert_eq!(text_n, 1);
    assert_eq!(prof_n, 1);

    // Inspect raw SQLite storage: plaintext secrets MUST NOT appear on disk!
    let raw = Connection::open(tmp.path().join("campaign.db")).unwrap();
    let raw_lore_body: String = raw
        .query_row("SELECT body FROM lore_entries WHERE id = 'hidden-plot'", [], |r| r.get(0))
        .unwrap();
    assert!(is_encrypted(&raw_lore_body));
    assert!(!raw_lore_body.contains("imperial jade seal"));

    let raw_fts_body: String = raw
        .query_row("SELECT body FROM lore_fts WHERE id = 'hidden-plot'", [], |r| r.get(0))
        .unwrap();
    assert!(raw_fts_body.is_empty(), "Encrypted gm_secret body must not leak into lore_fts");

    let raw_text_gm: String = raw
        .query_row("SELECT gm_notes FROM story_texts WHERE id = 'sealed-scroll'", [], |r| r.get(0))
        .unwrap();
    assert!(is_encrypted(&raw_text_gm));
    assert!(!raw_text_gm.contains("moonlit-cedar"));

    let raw_prof: String = raw
        .query_row("SELECT profile_json FROM character_profiles WHERE character_id = 'hero'", [], |r| r.get(0))
        .unwrap();
    assert!(!raw_prof.contains("missing heir"));

    // Reading through Chronicle with the key decrypts transparently!
    let lore = engine.db().get_lore("hidden-plot").unwrap().unwrap();
    assert_eq!(lore.body, "The steward forged the imperial jade seal.");
    let txt = engine.db().get_text("sealed-scroll").unwrap().unwrap();
    assert_eq!(txt.gm_notes, "Secret key phrase is moonlit-cedar.");
    let dec_prof = engine.db().get_character_profile("hero").unwrap().unwrap();
    assert_eq!(dec_prof.secrets[0], "Hero is actually the missing heir.");

    // Without the key, encrypted rows return safe placeholder text (never raw hex!)
    engine.db().set_secret_key(None);
    let locked_lore = engine.db().get_lore("hidden-plot").unwrap().unwrap();
    assert!(locked_lore.body.contains("Encrypted GM secret"));
    assert!(!locked_lore.body.starts_with("enc:v1:"));
}
