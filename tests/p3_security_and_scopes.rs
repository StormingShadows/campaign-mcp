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
    assert_eq!(
        ToolScope::parse("read-public").unwrap(),
        ToolScope::ReadPublic
    );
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
    engine
        .db()
        .set_audit_key(Some(b"audit-signing-secret-01".to_vec()));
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
    engine
        .db()
        .set_secret_key(Some(b"campaign-vault-master-key".to_vec()));
    let (lore_n, text_n, prof_n) = engine.db().encrypt_all_gm_secrets().unwrap();
    assert_eq!(lore_n, 1);
    assert_eq!(text_n, 1);
    assert_eq!(prof_n, 1);

    // Inspect raw SQLite storage: plaintext secrets MUST NOT appear on disk!
    let raw = Connection::open(tmp.path().join("campaign.db")).unwrap();
    let raw_lore_body: String = raw
        .query_row(
            "SELECT body FROM lore_entries WHERE id = 'hidden-plot'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(is_encrypted(&raw_lore_body));
    assert!(!raw_lore_body.contains("imperial jade seal"));

    let raw_fts_body: String = raw
        .query_row(
            "SELECT body FROM lore_fts WHERE id = 'hidden-plot'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(
        raw_fts_body.is_empty(),
        "Encrypted gm_secret body must not leak into lore_fts"
    );

    let raw_text_gm: String = raw
        .query_row(
            "SELECT gm_notes FROM story_texts WHERE id = 'sealed-scroll'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(is_encrypted(&raw_text_gm));
    assert!(!raw_text_gm.contains("moonlit-cedar"));

    let raw_prof: String = raw
        .query_row(
            "SELECT profile_json FROM character_profiles WHERE character_id = 'hero'",
            [],
            |r| r.get(0),
        )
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

#[test]
fn test_oauth_redirect_uri_userinfo_bypass_and_ipv6_loopback() {
    use chronicle::oauth::redirect_uri_is_acceptable;

    // M-3: userinfo@ loopback-spoofing must be rejected
    assert!(!redirect_uri_is_acceptable(
        "http://127.0.0.1:443@evil.com/cb"
    ));
    assert!(!redirect_uri_is_acceptable(
        "http://localhost:80@evil.com/cb"
    ));
    assert!(!redirect_uri_is_acceptable("https://user:pass@evil.com/cb"));
    assert!(!redirect_uri_is_acceptable("http://evil.com/cb"));

    // N-1: IPv6 loopback [::1] (with and without port) must work
    assert!(redirect_uri_is_acceptable("http://[::1]:9000/cb"));
    assert!(redirect_uri_is_acceptable("http://[::1]/cb"));
    assert!(redirect_uri_is_acceptable("http://127.0.0.1:8080/cb"));
    assert!(redirect_uri_is_acceptable("http://localhost/cb"));
    assert!(redirect_uri_is_acceptable(
        "https://chatgpt.com/connector_platform_oauth_redirect"
    ));
}

#[test]
fn test_oauth_scope_enforcement_and_sqlite_persistence() {
    use chronicle::oauth::{base64url_nopad, OAuthStore};
    use chronicle::web::dispatch_http_with_oauth;
    use sha2::{Digest, Sha256};
    use std::sync::{Arc, Mutex};

    let (tmp, engine) = init_test_engine();
    let oauth_db = tmp.path().join(".oauth_state.db");
    let store = Arc::new(Mutex::new(OAuthStore::with_persistence(
        "gm-pass-999".to_string(),
        oauth_db.clone(),
    )));

    // 1. Register client
    let (st, _, _, body) = dispatch_http_with_oauth(
        &engine,
        &store,
        "https://test.ts.net",
        "POST",
        "/oauth/register",
        BTreeMap::new(),
        br#"{"client_name":"ReadClient","redirect_uris":["http://[::1]:9000/cb"],"token_endpoint_auth_method":"none"}"#,
    );
    assert_eq!(st, 201);
    let cid = serde_json::from_slice::<serde_json::Value>(&body).unwrap()["client_id"]
        .as_str()
        .unwrap()
        .to_string();

    let verifier = "pkce_verifier_test_abcdefghijklmnopqrstuvwxyz_123456";
    let challenge = base64url_nopad(&Sha256::digest(verifier.as_bytes()));

    // 2. Unsupported scope rejected with 400 (H-1)
    let (st_bad_scope, _, _, _) = dispatch_http_with_oauth(
        &engine,
        &store,
        "https://test.ts.net",
        "GET",
        &format!(
            "/oauth/authorize?response_type=code&client_id={cid}&redirect_uri=http%3A%2F%2F%5B%3A%3A1%5D%3A9000%2Fcb&scope=superadmin&code_challenge={challenge}&code_challenge_method=S256"
        ),
        BTreeMap::new(),
        b"",
    );
    assert_eq!(st_bad_scope, 400);

    // 3. Approve a read-only `mcp:resources` scope (H-1)
    let form = format!(
        "client_id={cid}&redirect_uri=http%3A%2F%2F%5B%3A%3A1%5D%3A9000%2Fcb&state=s1&scope=mcp%3Aresources&code_challenge={challenge}&code_challenge_method=S256&passphrase=gm-pass-999&decision=approve"
    );
    let (st_auth, _, hdrs, _) = dispatch_http_with_oauth(
        &engine,
        &store,
        "https://test.ts.net",
        "POST",
        "/oauth/authorize",
        BTreeMap::new(),
        form.as_bytes(),
    );
    assert_eq!(st_auth, 302);
    let loc = hdrs
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("location"))
        .unwrap()
        .1
        .clone();
    let code = loc
        .split("code=")
        .nth(1)
        .unwrap()
        .split('&')
        .next()
        .unwrap()
        .to_string();

    // 4. Exchange code for access + refresh tokens
    let tok_form = format!(
        "grant_type=authorization_code&code={code}&client_id={cid}&redirect_uri=http%3A%2F%2F%5B%3A%3A1%5D%3A9000%2Fcb&code_verifier={verifier}"
    );
    let (st_tok, _, _, body) = dispatch_http_with_oauth(
        &engine,
        &store,
        "https://test.ts.net",
        "POST",
        "/oauth/token",
        BTreeMap::new(),
        tok_form.as_bytes(),
    );
    assert_eq!(st_tok, 200);
    let tok_json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let access_token = tok_json["access_token"].as_str().unwrap().to_string();
    let refresh_token = tok_json["refresh_token"].as_str().unwrap().to_string();

    // 5. Simulate full server restart by creating a brand-new OAuthStore from the same SQLite file (H-2)
    drop(store);
    let reloaded = Arc::new(Mutex::new(OAuthStore::with_persistence(
        "gm-pass-999".to_string(),
        oauth_db,
    )));

    let mut auth_hdr = BTreeMap::new();
    auth_hdr.insert(
        "authorization".to_string(),
        format!("Bearer {access_token}"),
    );

    // Read-only `mcp:resources` token CAN read campaign_status after restart...
    let (st_read, _, _, _) = dispatch_http_with_oauth(
        &engine,
        &reloaded,
        "https://test.ts.net",
        "POST",
        "/api/tool/campaign_status",
        auth_hdr.clone(),
        b"{}",
    );
    assert_eq!(
        st_read, 200,
        "Persisted OAuth token must work after restart"
    );

    // ...but MUST be rejected (403 Forbidden) on mutating tools!
    let (st_write, _, _, _) = dispatch_http_with_oauth(
        &engine,
        &reloaded,
        "https://test.ts.net",
        "POST",
        "/api/tool/advance_time",
        auth_hdr,
        br#"{"minutes":10}"#,
    );
    assert_eq!(
        st_write, 403,
        "mcp:resources-only OAuth token must not mutate campaign state (H-1)"
    );

    // Refresh token also survived restart and rotates cleanly
    let ref_form =
        format!("grant_type=refresh_token&refresh_token={refresh_token}&client_id={cid}");
    let (st_ref, _, _, _) = dispatch_http_with_oauth(
        &engine,
        &reloaded,
        "https://test.ts.net",
        "POST",
        "/oauth/token",
        BTreeMap::new(),
        ref_form.as_bytes(),
    );
    assert_eq!(st_ref, 200, "Persisted refresh token must survive restart");
}

#[test]
fn test_strict_http_framing_and_fts_token_cap() {
    use std::io::Cursor;

    // M-1: duplicate Content-Length rejected
    let mut dup_cl = Cursor::new(
        b"POST /mcp HTTP/1.1\r\nHost: localhost\r\nContent-Length: 5\r\nContent-Length: 10\r\n\r\n"
            .to_vec(),
    );
    assert!(chronicle::fuzzing::parse_http_request_head(&mut dup_cl).is_err());

    // M-1: conflicting CL + TE rejected
    let mut cl_te = Cursor::new(
        b"POST /mcp HTTP/1.1\r\nHost: localhost\r\nContent-Length: 5\r\nTransfer-Encoding: chunked\r\n\r\n"
            .to_vec(),
    );
    assert!(chronicle::fuzzing::parse_http_request_head(&mut cl_te).is_err());

    // M-2: bogus Transfer-Encoding substring and unsupported pre-codings rejected
    let mut bad_te = Cursor::new(
        b"POST /mcp HTTP/1.1\r\nHost: localhost\r\nTransfer-Encoding: chunkedx\r\n\r\n".to_vec(),
    );
    assert!(chronicle::fuzzing::parse_http_request_head(&mut bad_te).is_err());
    let mut gzip_te = Cursor::new(
        b"POST /mcp HTTP/1.1\r\nHost: localhost\r\nTransfer-Encoding: gzip, chunked\r\n\r\n"
            .to_vec(),
    );
    assert!(chronicle::fuzzing::parse_http_request_head(&mut gzip_te).is_err());

    // H-3: invalid post-chunk CRLF rejected
    let mut bad_crlf = Cursor::new(b"4\r\nDATAjunkline\r\n0\r\n\r\n".to_vec());
    assert!(chronicle::fuzzing::read_chunked_body(&mut bad_crlf).is_err());

    // H-3: truncated chunked body (EOF before 0-chunk) rejected
    let mut trunc = Cursor::new(b"4\r\nDATA\r\n".to_vec());
    assert!(chronicle::fuzzing::read_chunked_body(&mut trunc).is_err());

    // H-3: valid chunked body accepted
    let mut good = Cursor::new(b"4\r\nDATA\r\n0\r\n\r\n".to_vec());
    assert_eq!(
        chronicle::fuzzing::read_chunked_body(&mut good).unwrap(),
        b"DATA"
    );

    // M-4: FTS5 query token & byte cap
    let huge = (0..10_000)
        .map(|i| format!("tok{i}"))
        .collect::<Vec<_>>()
        .join(" ");
    let q = chronicle::fuzzing::sanitize_fts_query(&huge);
    assert!(
        q.split(" OR ").count() <= 32,
        "FTS tokens must be capped at 32"
    );
    assert!(q.len() <= 1024, "FTS query must be capped at 1024 bytes");
}

#[test]
fn test_rpg_drama_hooks_rest_recharge_morale_obligations_and_rumors() {
    let (_tmp, engine) = init_test_engine();

    // 1. ResourcePool.recharge honored by rest_characters
    execute_tool(
        &engine,
        "create_character",
        json!({
            "id": "lin-mei",
            "name": "Lin Mei",
            "kind": "npc",
            "initial_location": "pavilion",
            "initial_resources": {
                "Qi": { "current": 10, "max": 50, "unit": "pts", "recharge": "short_rest" },
                "SpiritSense": { "current": 2, "max": 10, "unit": "uses", "recharge": "long_rest" },
                "JadeSeal": { "current": 0, "max": 1, "unit": "charge", "recharge": "manual" }
            }
        }),
    )
    .unwrap();

    execute_tool(
        &engine,
        "rest_characters",
        json!({ "character_ids": ["lin-mei"], "rest_type": "short", "advance_minutes": 60 }),
    )
    .unwrap();
    let ch_short = execute_tool(
        &engine,
        "get_character",
        json!({ "character_id": "lin-mei" }),
    )
    .unwrap();
    assert_eq!(
        ch_short["character"]["current"]["resources"]["Qi"]["current"],
        35
    );
    assert_eq!(
        ch_short["character"]["current"]["resources"]["SpiritSense"]["current"],
        2
    );
    assert_eq!(
        ch_short["character"]["current"]["resources"]["JadeSeal"]["current"],
        0
    );

    execute_tool(
        &engine,
        "rest_characters",
        json!({ "character_ids": ["lin-mei"], "rest_type": "long", "advance_minutes": 480 }),
    )
    .unwrap();
    let ch_long = execute_tool(
        &engine,
        "get_character",
        json!({ "character_id": "lin-mei" }),
    )
    .unwrap();
    assert_eq!(
        ch_long["character"]["current"]["resources"]["SpiritSense"]["current"],
        10
    );
    assert_eq!(
        ch_long["character"]["current"]["resources"]["JadeSeal"]["current"],
        0
    );

    // 2. Fail-forward consequence table hook on RulesetProfile
    execute_tool(
        &engine,
        "upsert_random_table",
        json!({
            "id": "alchemy-complications",
            "name": "Alchemy Complications",
            "entries": [
                { "entry_id": "scorch", "result": "Scorched Cauldron", "weight": 10, "notes": "Smoke draws nearby disciples." }
            ]
        }),
    )
    .unwrap();
    execute_tool(
        &engine,
        "upsert_ruleset_profile",
        json!({
            "preset": "cultivation_d20",
            "id": "cult-test",
            "fail_forward_table": "alchemy-complications",
            "fumble_effect_table": "alchemy-complications"
        }),
    )
    .unwrap();
    let chk = execute_tool(
        &engine,
        "resolve_check",
        json!({
            "actor_id": "hero",
            "action": "Refine volatile elixir",
            "profile": "cult-test",
            "difficulty": 99,
            "seed": 7
        }),
    )
    .unwrap();
    assert!(
        chk["triggered_effect"]["result"] == "Scorched Cauldron",
        "Expected fail_forward/fumble hook to draw Scorched Cauldron, got: {chk}"
    );

    // 3. Encounter morale_check flips active hostile participants on broken morale
    execute_tool(
        &engine,
        "manage_encounter",
        json!({
            "action": "start",
            "encounter_id": "gate-skirmish",
            "title": "Gate Skirmish",
            "location_id": "pavilion",
            "participants": [
                { "entity_id": "hero", "name": "Hero", "side": "party", "initiative": 15 },
                { "entity_id": "lin-mei", "name": "Lin Mei", "side": "hostile", "initiative": 10 }
            ]
        }),
    )
    .unwrap();
    let mor = execute_tool(
        &engine,
        "manage_encounter",
        json!({
            "action": "morale_check",
            "encounter_id": "gate-skirmish",
            "side": "hostile",
            "threshold": 2,
            "reason": "Leader fell",
            "seed": 42
        }),
    )
    .unwrap();
    assert_eq!(mor["morale"]["morale_broken"], true);
    assert!(mor["morale"]["affected_participants"]
        .as_array()
        .unwrap()
        .iter()
        .any(|v| v.as_str() == Some("lin-mei")));

    // 4. Obligations + overdue signal in advance_world + broken signal + organic rumor ripple
    execute_tool(
        &engine,
        "manage_law_and_reputation",
        json!({
            "action": "upsert_obligation",
            "obligation_id": "jade-favor",
            "creditor_id": "lin-mei",
            "debtor_id": "hero",
            "kind": "favor",
            "weight": 70,
            "summary": "Deliver rare lotus root before equinox",
            "due_world_hours": 1
        }),
    )
    .unwrap();
    // Move hero to pavilion so hero & lin-mei are co-located for the rumor ripple
    execute_tool(
        &engine,
        "move_character",
        json!({ "character_id": "hero", "to_place_id": "pavilion", "travel_notes": "Visit pavilion" }),
    )
    .unwrap();
    execute_tool(
        &engine,
        "record_knowledge",
        json!({
            "claim_id": "pavilion-gossip",
            "subject": "Elder inspects pavilion",
            "claim": "An elder secretly inspected the eastern terrace.",
            "visibility": "public",
            "known_by": ["lin-mei"],
            "stance": "observed"
        }),
    )
    .unwrap();
    let adv = execute_tool(
        &engine,
        "advance_world",
        json!({
            "duration_hours": 24,
            "place_ids": ["pavilion"],
            "character_ids": ["hero", "lin-mei"],
            "seed": 2
        }),
    )
    .unwrap();
    assert!(adv["overdue_obligations"]
        .as_array()
        .unwrap()
        .iter()
        .any(|v| v.as_str() == Some("jade-favor")));
    assert!(
        adv["rumor_ripples"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["claim_id"] == "pavilion-gossip" && r["to"] == "hero"),
        "Expected co-located rumor ripple to hero, got: {adv}"
    );

    let broken = execute_tool(
        &engine,
        "manage_law_and_reputation",
        json!({
            "action": "resolve_obligation",
            "obligation_id": "jade-favor",
            "status": "broken",
            "notes": "Hero missed the handoff"
        }),
    )
    .unwrap();
    assert_eq!(broken["obligation"]["status"], "broken");
}
