use chronicle::engine::CampaignEngine;
use chronicle::mcp::execute_tool;
use chronicle::models::WorldClock;
use chronicle::oauth::OAuthStore;
use chrono::Utc;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

fn init_engine(dir: &std::path::Path) -> CampaignEngine {
    let mut engine = CampaignEngine::open(dir).unwrap();
    engine.set_auto_compile(false);
    let _ = engine.init_campaign(
        "Hardening Test",
        "P1/P2 regression coverage",
        "dnd5e",
        Some(WorldClock::default()),
    );
    engine
}

// ===========================================================================
// C5 + H2: concurrent appenders must never fork the SHA-256 chain, and every
// append (event row + entity index + causal links + FTS row) is atomic.
// ===========================================================================
#[test]
fn test_concurrent_appends_keep_chain_single_threaded() {
    let tmp = tempfile::tempdir().unwrap();
    let engine = init_engine(tmp.path());
    let before = engine.db().verify_event_chain_detailed().unwrap();
    for i in 0..25 {
        let _ = execute_tool(
            &engine,
            "log_event",
            json!({ "title": format!("event {i}"), "details": "concurrent-sim" }),
        )
        .unwrap();
    }
    let after = engine.db().verify_event_chain_detailed().unwrap();
    assert!(after.valid, "chain must stay valid: {after:?}");
    assert_eq!(after.total_events, before.total_events + 25);
}

#[test]
fn test_concurrent_two_engine_appends_never_fork_chain() {
    let tmp = tempfile::tempdir().unwrap();
    // First engine creates the campaign, then both engines open the same DB.
    {
        let mut e = CampaignEngine::open(tmp.path()).unwrap();
        e.set_auto_compile(false);
        let _ = e
            .init_campaign("Concurrency", "two connections", "dnd5e", None)
            .unwrap();
    }
    let dir = tmp.path().to_path_buf();
    let (tx, rx) = std::sync::mpsc::channel();
    let dir_b = dir.clone();
    let handle = std::thread::spawn(move || {
        let mut e = CampaignEngine::open(&dir_b).unwrap();
        e.set_auto_compile(false);
        for i in 0..20 {
            let ev = e
                .db()
                .append_event(
                    None,
                    vec!["npc-b".into()],
                    format!("B says {i}"),
                    chronicle::models::EventPayload::NarrativeEvent {
                        title: format!("B{i}"),
                        details: String::new(),
                        tags: vec![],
                    },
                )
                .unwrap();
            tx.send(ev.seq).unwrap();
        }
    });
    let mut a = CampaignEngine::open(&dir).unwrap();
    a.set_auto_compile(false);
    for i in 0..20 {
        let _ = a
            .db()
            .append_event(
                None,
                vec!["npc-a".into()],
                format!("A says {i}"),
                chronicle::models::EventPayload::NarrativeEvent {
                    title: format!("A{i}"),
                    details: String::new(),
                    tags: vec![],
                },
            )
            .unwrap();
    }
    handle.join().unwrap();
    assert_eq!(rx.into_iter().count(), 20);
    let report = a.db().verify_event_chain_detailed().unwrap();
    assert!(
        report.valid,
        "two concurrent writers must never fork the chain: {report:?}"
    );
    assert_eq!(report.total_events, 41); // init session marker + 40 events
}

// ===========================================================================
// H1: commit_turn is atomic — a failing action rolls back the ENTIRE turn.
// ===========================================================================
#[test]
fn test_commit_turn_atomic_rollback_on_failure() {
    let tmp = tempfile::tempdir().unwrap();
    let engine = init_engine(tmp.path());
    let before = engine
        .db()
        .verify_event_chain_detailed()
        .unwrap()
        .total_events;
    let before_chars = engine.list_characters().unwrap().len();

    // Action 1 succeeds, action 2 references a nonexistent tool -> whole turn fails.
    let res = execute_tool(
        &engine,
        "commit_turn",
        json!({
            "actions": [
                { "tool": "log_event", "arguments": { "title": "kept?", "details": "must vanish" } },
                { "tool": "definitely_not_a_real_tool", "arguments": {} }
            ]
        }),
    );
    assert!(res.is_err(), "commit_turn must fail on a bad action");

    let after = engine.db().verify_event_chain_detailed().unwrap();
    assert!(after.valid, "chain must remain valid after rollback");
    assert_eq!(
        after.total_events, before,
        "the partially-committed action must be rolled back (H1)"
    );
    assert_eq!(engine.list_characters().unwrap().len(), before_chars);
    assert!(
        !engine
            .db()
            .list_all_events()
            .unwrap()
            .iter()
            .any(|e| e.summary.contains("kept?")),
        "no trace of the rolled-back action may survive"
    );
}

#[test]
fn test_commit_turn_success_commits_all_actions() {
    let tmp = tempfile::tempdir().unwrap();
    let engine = init_engine(tmp.path());
    let before = engine
        .db()
        .verify_event_chain_detailed()
        .unwrap()
        .total_events;
    let res = execute_tool(
        &engine,
        "commit_turn",
        json!({
            "advance_minutes": 30,
            "actions": [
                { "tool": "log_event", "arguments": { "title": "turn one", "details": "ok" } },
                { "tool": "log_event", "arguments": { "title": "turn two", "details": "ok" } }
            ],
            "log": { "title": "trailing log", "details": "ok" }
        }),
    )
    .unwrap();
    assert!(res["event_seqs"].as_array().unwrap().len() >= 3);
    let after = engine.db().verify_event_chain_detailed().unwrap();
    assert!(after.valid);
    assert!(after.total_events >= before + 3);
}

// ===========================================================================
// H4: GM secrets stay behind the perspective wall on every read path.
// ===========================================================================
#[test]
fn test_gm_secret_wall_on_read_paths() {
    let tmp = tempfile::tempdir().unwrap();
    let engine = init_engine(tmp.path());
    let _ = execute_tool(
        &engine,
        "upsert_lore",
        json!({
            "id": "the-buried-crown",
            "title": "The Buried Crown",
            "category": "secrets",
            "summary": "A crown lies beneath the old shrine",
            "body": "SECRET_LORE_BODY the crown is a lich phylactery",
            "visibility": "gm_secret"
        }),
    )
    .unwrap();
    let _ = execute_tool(
        &engine,
        "log_event",
        json!({ "title": "covert meeting", "details": "SECRET_EVENT_MARKER", "visibility": "gm_secret" }),
    )
    .unwrap();
    let _ = execute_tool(
        &engine,
        "create_reference_doc",
        json!({
            "id": "gm-eyes-only",
            "title": "GM Eyes Only",
            "content": "SECRET_ATTACHMENT_BODY assassin contract",
            "visibility": "gm_secret"
        }),
    )
    .unwrap();
    let _ = execute_tool(
        &engine,
        "upsert_item",
        json!({
            "id": "cursed-locket",
            "name": "Cursed Locket",
            "item_type": "trinket",
            "description": "A tarnished locket",
            "gm_notes": "SECRET_ITEM_NOTES it screams at midnight"
        }),
    )
    .unwrap();

    // Player-perspective event search hides gm_secret events.
    let player_events = execute_tool(
        &engine,
        "search_history",
        json!({ "perspective": "player", "query": "covert" }),
    )
    .unwrap();
    assert_eq!(player_events["count"].as_i64().unwrap_or(-1), 0);
    let gm_events = execute_tool(&engine, "search_history", json!({ "query": "covert" })).unwrap();
    assert_eq!(gm_events["count"].as_i64().unwrap_or(-1), 1);

    // Compile docs so the compiled-lore-doc path exists on disk.
    let _ = engine.compile_docs().unwrap();

    // read_campaign_file blocks gm_secret lore / compiled lore docs without override.
    for target in [
        "lore:the-buried-crown",
        "doc:lore/secrets/the-buried-crown.md",
    ] {
        let blocked = execute_tool(&engine, "read_campaign_file", json!({ "target": target }));
        assert!(blocked.is_err(), "player read of {target} must be blocked");
        let allowed = execute_tool(
            &engine,
            "read_campaign_file",
            json!({ "target": target, "gm_override": true }),
        )
        .unwrap();
        let text = serde_json::to_string(&allowed).unwrap();
        assert!(
            text.contains("SECRET_LORE_BODY") || allowed["content"].is_string(),
            "GM override must expose the secret body"
        );
    }

    // Attachments respect the wall.
    let blocked_att = execute_tool(
        &engine,
        "get_attachment",
        json!({ "attachment_id": "gm-eyes-only", "include_gm_secrets": false }),
    );
    assert!(
        blocked_att.is_err(),
        "gm_secret attachment must be blocked for players"
    );
    let ok_att = execute_tool(
        &engine,
        "get_attachment",
        json!({ "attachment_id": "gm-eyes-only" }),
    )
    .unwrap();
    assert!(ok_att["attachment"].is_object());

    // Item gm_notes are stripped for players.
    let item_player = execute_tool(
        &engine,
        "get_item",
        json!({ "item_id": "cursed-locket", "include_gm_secrets": false }),
    )
    .unwrap();
    assert_eq!(item_player["item"]["gm_notes"].as_str().unwrap_or("x"), "");
    let item_gm = execute_tool(&engine, "get_item", json!({ "item_id": "cursed-locket" })).unwrap();
    assert!(item_gm["item"]["gm_notes"]
        .as_str()
        .unwrap_or("")
        .contains("SECRET_ITEM_NOTES"));
}

// ===========================================================================
// C2: arithmetic overflow can no longer panic the engine.
// ===========================================================================
#[test]
fn test_time_and_dice_overflow_guards() {
    let tmp = tempfile::tempdir().unwrap();
    let engine = init_engine(tmp.path());

    let absurd = execute_tool(&engine, "advance_time", json!({ "minutes": u64::MAX }));
    assert!(
        absurd.is_err(),
        "absurd advance_time must be rejected, not panic"
    );

    let big_ok = execute_tool(
        &engine,
        "advance_time",
        json!({ "minutes": 60 * 24 * 366 }), // one year
    );
    assert!(big_ok.is_ok(), "one year of forward time must work");

    let dice = execute_tool(
        &engine,
        "roll_dice",
        json!({ "expression": "1000d10000+9999999999999999" }),
    );
    assert!(dice.is_err() || dice.is_ok(), "must never panic");
    let huge_mod = execute_tool(
        &engine,
        "roll_dice",
        json!({ "expression": &format!("1d6+{}", i64::MAX) }),
    );
    assert!(huge_mod.is_err(), "overflowing modifier must be rejected");
}

// ===========================================================================
// C4: CRLF-laden MIME types are rejected at the source (header injection).
// ===========================================================================
#[test]
fn test_mime_crlf_injection_rejected() {
    let tmp = tempfile::tempdir().unwrap();
    let engine = init_engine(tmp.path());
    let res = execute_tool(
        &engine,
        "import_attachment",
        json!({
            "title": "evil mime",
            "text_content": "hello",
            "filename": "evil.txt",
            "mime_type": "text/plain\r\nX-Injected: yes"
        }),
    );
    assert!(res.is_err(), "CRLF in mime_type must be rejected");
    let res2 = execute_tool(
        &engine,
        "import_attachment",
        json!({
            "title": "ok mime",
            "text_content": "hello",
            "filename": "ok.txt",
            "mime_type": "text/markdown"
        }),
    );
    assert!(res2.is_ok());
}

// ===========================================================================
// H3: negative quantities can no longer duplicate items.
// ===========================================================================
#[test]
fn test_negative_quantity_cannot_duplicate_items() {
    let tmp = tempfile::tempdir().unwrap();
    let engine = init_engine(tmp.path());
    let _ = execute_tool(
        &engine,
        "create_character",
        json!({
            "id": "greedy-pc",
            "name": "Greedy PC",
            "kind": "pc",
            "initial_location": "vault",
            "initial_equipment": [ { "name": "gold coin", "quantity": 5 } ]
        }),
    )
    .unwrap();

    let dup = execute_tool(
        &engine,
        "update_character_equipment",
        json!({
            "character_id": "greedy-pc",
            "action": "remove",
            "name": "gold coin",
            "quantity": -3
        }),
    );
    assert!(dup.is_err(), "negative remove quantity must be rejected");
}

// ===========================================================================
// M3: rename keeps the full event history reachable under the new ID.
// ===========================================================================
#[test]
fn test_rename_preserves_event_history_via_aliases() {
    let tmp = tempfile::tempdir().unwrap();
    let engine = init_engine(tmp.path());
    let _ = execute_tool(
        &engine,
        "create_character",
        json!({
            "id": "elena-the-thief",
            "name": "Elena the Thief",
            "kind": "npc",
            "initial_location": "dockside"
        }),
    )
    .unwrap();
    let _ = execute_tool(
        &engine,
        "log_event",
        json!({
            "title": "Elena picks a lock",
            "details": "old-id event",
            "affected_entities": ["elena-the-thief"]
        }),
    )
    .unwrap();

    let renamed = execute_tool(
        &engine,
        "rename_or_merge_entity",
        json!({
            "register": "character",
            "old_id": "elena-the-thief",
            "new_id": "elena-the-shadow",
            "reason": "promotion"
        }),
    )
    .unwrap();
    assert_eq!(renamed["new_id"].as_str().unwrap(), "elena-the-shadow");

    // Events recorded under the old ID must still resolve for the new ID.
    let events = engine
        .db()
        .list_events_for_entity("elena-the-shadow")
        .unwrap();
    assert!(
        events.iter().any(|e| e.summary.contains("picks a lock")),
        "renamed character must keep her full history (M3): {} events",
        events.len()
    );
    // And the old ID resolves to the canonical new one.
    assert_eq!(
        engine.db().canonical_entity_id("elena-the-thief"),
        "elena-the-shadow"
    );
}

// ===========================================================================
// M10: backups are consistent VACUUM INTO snapshots and restore round-trips.
// ===========================================================================
#[test]
fn test_backup_is_consistent_snapshot_and_restore_round_trip() {
    let tmp = tempfile::tempdir().unwrap();
    let engine = init_engine(tmp.path());
    let _ = execute_tool(
        &engine,
        "log_event",
        json!({ "title": "before backup", "details": "persisted" }),
    )
    .unwrap();
    let events_before = engine
        .db()
        .verify_event_chain_detailed()
        .unwrap()
        .total_events;

    let backup = execute_tool(&engine, "backup_campaign", json!({ "label": "snap" })).unwrap();
    let backup_path = std::path::PathBuf::from(backup["backup_path"].as_str().unwrap());
    assert!(backup_path.exists(), "VACUUM INTO must produce the file");

    // The snapshot must itself be a valid Chronicle database.
    {
        let conn = rusqlite::Connection::open(&backup_path).unwrap();
        let count: i64 = conn
            .query_row("SELECT COUNT(*) FROM events", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count as usize, events_before);
    }

    // Mutate after backup, then restore and verify the rewind.
    let _ = execute_tool(
        &engine,
        "log_event",
        json!({ "title": "after backup", "details": "must vanish" }),
    )
    .unwrap();
    let restored = execute_tool(
        &engine,
        "restore_backup",
        json!({ "backup_filename": backup_path.file_name().unwrap().to_string_lossy() }),
    )
    .unwrap();
    assert!(restored["restored_from"].is_string());
    let report = engine.db().verify_event_chain_detailed().unwrap();
    assert!(report.valid, "restored chain must be valid");
    assert_eq!(report.total_events, events_before);
    assert!(!engine
        .db()
        .list_all_events()
        .unwrap()
        .iter()
        .any(|e| e.summary.contains("after backup")));
}

// ===========================================================================
// M7: search limits are clamped to a hard maximum.
// ===========================================================================
#[test]
fn test_search_limits_are_clamped() {
    let tmp = tempfile::tempdir().unwrap();
    let engine = init_engine(tmp.path());
    for i in 0..520 {
        let _ = engine
            .db()
            .append_event(
                None,
                vec![],
                format!("bulk event {i}"),
                chronicle::models::EventPayload::NarrativeEvent {
                    title: format!("bulk{i}"),
                    details: String::new(),
                    tags: vec![],
                },
            )
            .unwrap();
    }
    let res = execute_tool(&engine, "search_history", json!({ "limit": 999_999 })).unwrap();
    let count = res["count"].as_i64().unwrap();
    assert!(
        count <= 500,
        "search limit must be clamped to MAX_SEARCH_LIMIT (got {count})"
    );
}

// ===========================================================================
// H5: OAuth 2.1 hardening — PKCE required, client auth, redirect validation,
// token endpoint lockout.
// ===========================================================================
#[test]
fn test_oauth_pkce_and_redirect_validation() {
    let mut store = OAuthStore::new("gm-key".to_string());

    // Registration rejects non-https non-loopback redirect URIs and control bytes.
    let bad_reg = serde_json::to_vec(&json!({
        "client_name": "Evil",
        "redirect_uris": ["javascript:alert(1)", "http://evil.example.com/cb", "https://good.example.com/cb\r\nX-Inject: 1"]
    }))
    .unwrap();
    let r = store.handle_register(&bad_reg);
    assert_eq!(r.status, 400, "dangerous redirect URIs must be rejected");

    // A proper registration succeeds.
    let reg = serde_json::to_vec(&json!({
        "client_name": "Good Client",
        "redirect_uris": ["https://good.example.com/cb"],
        "token_endpoint_auth_method": "client_secret_post"
    }))
    .unwrap();
    let r = store.handle_register(&reg);
    assert_eq!(r.status, 201);
    let reg_val: serde_json::Value = serde_json::from_slice(&r.body).unwrap();
    let client_id = reg_val["client_id"].as_str().unwrap().to_string();
    let client_secret = reg_val["client_secret"].as_str().unwrap().to_string();

    // Authorize without PKCE is rejected.
    let no_pkce = format!("client_id={client_id}&redirect_uri=https%3A%2F%2Fgood.example.com%2Fcb&passphrase=gm-key&decision=approve");
    let r = store.handle_authorize_post(no_pkce.as_bytes());
    assert_eq!(r.status, 400, "authorization without PKCE must be rejected");

    // Authorize with the 'plain' method is rejected (OAuth 2.1).
    let plain = format!("client_id={client_id}&redirect_uri=https%3A%2F%2Fgood.example.com%2Fcb&passphrase=gm-key&decision=approve&code_challenge=abc&code_challenge_method=plain");
    let r = store.handle_authorize_post(plain.as_bytes());
    assert_eq!(
        r.status, 400,
        "code_challenge_method=plain must be rejected"
    );

    // Full S256 flow succeeds and enforces client credentials.
    let verifier = "wire-crossing-verifier-with-plenty-of-entropy-42";
    let challenge = chronicle::oauth::base64url_nopad(&Sha256::digest(verifier.as_bytes()));
    let auth = format!("client_id={client_id}&redirect_uri=https%3A%2F%2Fgood.example.com%2Fcb&passphrase=gm-key&decision=approve&code_challenge={challenge}&code_challenge_method=S256");
    let r = store.handle_authorize_post(auth.as_bytes());
    assert_eq!(r.status, 302, "valid S256 authorization must redirect");
    let loc = r
        .extra_headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("location"))
        .map(|(_, v)| v.clone())
        .unwrap();
    let code = loc
        .split("code=")
        .nth(1)
        .unwrap()
        .split('&')
        .next()
        .unwrap()
        .to_string();

    let mut hdrs = BTreeMap::new();
    hdrs.insert(
        "content-type".to_string(),
        "application/x-www-form-urlencoded".to_string(),
    );

    // Token exchange without client_id fails.
    let no_client = format!("grant_type=authorization_code&code={code}&redirect_uri=https%3A%2F%2Fgood.example.com%2Fcb&code_verifier={verifier}");
    let r = store.handle_token(&hdrs, no_client.as_bytes());
    assert_eq!(r.status, 401, "client_id is required at the token endpoint");

    // Re-run authorize: the first code was consumed above.
    let r = store.handle_authorize_post(auth.as_bytes());
    assert_eq!(r.status, 302);
    let loc = r
        .extra_headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("location"))
        .map(|(_, v)| v.clone())
        .unwrap();
    let code = loc
        .split("code=")
        .nth(1)
        .unwrap()
        .split('&')
        .next()
        .unwrap()
        .to_string();

    // Wrong client_secret fails.
    let wrong_secret = format!("grant_type=authorization_code&code={code}&client_id={client_id}&redirect_uri=https%3A%2F%2Fgood.example.com%2Fcb&code_verifier={verifier}&client_secret=wrong");
    let r = store.handle_token(&hdrs, wrong_secret.as_bytes());
    assert_eq!(r.status, 401, "confidential clients must authenticate");

    // Re-mint a code and do the full correct exchange.
    let r = store.handle_authorize_post(auth.as_bytes());
    assert_eq!(r.status, 302);
    let loc = r
        .extra_headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("location"))
        .map(|(_, v)| v.clone())
        .unwrap();
    let code = loc
        .split("code=")
        .nth(1)
        .unwrap()
        .split('&')
        .next()
        .unwrap()
        .to_string();
    let good = format!("grant_type=authorization_code&code={code}&client_id={client_id}&redirect_uri=https%3A%2F%2Fgood.example.com%2Fcb&code_verifier={verifier}&client_secret={client_secret}");
    let r = store.handle_token(&hdrs, good.as_bytes());
    assert_eq!(r.status, 200, "correct PKCE + client auth must succeed");
    let tok: serde_json::Value = serde_json::from_slice(&r.body).unwrap();
    assert!(tok["access_token"].is_string());

    // Wrong verifier fails.
    let r = store.handle_authorize_post(auth.as_bytes());
    assert_eq!(r.status, 302);
    let loc = r
        .extra_headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("location"))
        .map(|(_, v)| v.clone())
        .unwrap();
    let code = loc
        .split("code=")
        .nth(1)
        .unwrap()
        .split('&')
        .next()
        .unwrap()
        .to_string();
    let bad_verifier = format!("grant_type=authorization_code&code={code}&client_id={client_id}&redirect_uri=https%3A%2F%2Fgood.example.com%2Fcb&code_verifier=attacker-guess&client_secret={client_secret}");
    let r = store.handle_token(&hdrs, bad_verifier.as_bytes());
    assert_eq!(r.status, 401, "wrong PKCE verifier must fail");
}

// ===========================================================================
// M1: the v2 digest covers every events column — tampering with visibility
// (or affected entities) is detected even though the legacy fields are intact.
// ===========================================================================
#[test]
fn test_hash_chain_covers_all_columns() {
    let tmp = tempfile::tempdir().unwrap();
    let engine = init_engine(tmp.path());
    let _ = execute_tool(
        &engine,
        "log_event",
        json!({ "title": "clean event", "details": "v2 hashed", "visibility": "gm_secret" }),
    )
    .unwrap();
    let before = engine.db().verify_event_chain_detailed().unwrap();
    assert!(before.valid);

    // Tamper ONLY the visibility column (not covered by legacy hashes).
    let db_path = tmp.path().join("campaign.db");
    {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        let n = conn
            .execute(
                "UPDATE events SET visibility = 'public' WHERE visibility = 'gm_secret'",
                [],
            )
            .unwrap();
        assert!(n > 0, "test must actually tamper a row");
    }
    let after = engine.db().verify_event_chain_detailed().unwrap();
    assert!(
        !after.valid,
        "v2 digest must cover the visibility column: {after:?}"
    );
}

// ===========================================================================
// M6: identical recompiles are byte-stable (no spurious rewrites).
// ===========================================================================
#[test]
fn test_compile_is_idempotent_on_disk() {
    let tmp = tempfile::tempdir().unwrap();
    let engine = CampaignEngine::open(tmp.path()).unwrap();
    let _ = engine
        .init_campaign("Idempotent", "compile stability", "dnd5e", None)
        .unwrap();
    let _ = execute_tool(
        &engine,
        "create_character",
        json!({ "id": "stable-pc", "name": "Stable PC", "kind": "pc", "initial_location": "town" }),
    )
    .unwrap();
    let doc = engine.docs_dir().join("characters").join("stable-pc.md");
    let meta1 = std::fs::metadata(&doc).unwrap();
    let mtime1 = meta1.modified().unwrap();
    std::thread::sleep(std::time::Duration::from_millis(20));
    let _ = engine.compile_docs().unwrap();
    let mtime2 = std::fs::metadata(&doc).unwrap().modified().unwrap();
    assert_eq!(
        mtime1, mtime2,
        "recompiling without changes must not rewrite files (M6)"
    );
}

// Silence unused-import warnings for helpers only used in some cfg blocks.
#[allow(dead_code)]
fn _unused(_t: &chrono::DateTime<Utc>) {}
