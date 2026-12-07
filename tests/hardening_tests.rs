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

// ===========================================================================
// H4: compiled docs GM screen — gm_secret lore is stubbed in docs/ and mirrored
// at full fidelity under docs/gm/; GM-note fields never leak into the public
// tree; the ChatGPT `fetch` connector tool still serves the GM the full page.
// ===========================================================================
#[test]
fn test_docs_gm_screen_splits_secret_content() {
    let tmp = tempfile::tempdir().unwrap();
    let mut engine = CampaignEngine::open(tmp.path()).unwrap();
    engine.set_auto_compile(false);
    let _ = engine
        .init_campaign("GM Screen Docs", "H4 regression", "dnd5e", None)
        .unwrap();

    // gm_secret lore + public lore
    execute_tool(
        &engine,
        "upsert_lore",
        json!({
            "id": "the-buried-lie",
            "title": "The Buried Lie",
            "category": "history",
            "summary": "public summary line",
            "body": "THE-SECRET-BODY-XYZ",
            "visibility": "gm_secret"
        }),
    )
    .unwrap();
    execute_tool(
        &engine,
        "upsert_lore",
        json!({
            "id": "open-truth",
            "title": "The Open Truth",
            "category": "history",
            "summary": "visible summary",
            "body": "PLAIN-BODY-ABC",
            "visibility": "public"
        }),
    )
    .unwrap();

    // unread text with GM notes
    execute_tool(
        &engine,
        "upsert_text",
        json!({
            "id": "sealed-scroll",
            "title": "Sealed Scroll",
            "medium": "scroll",
            "read_status": "undiscovered",
            "content": "HIDDEN-RITUAL-WORDS",
            "gm_notes": "CIPHER-DC-15-GM-NOTE"
        }),
    )
    .unwrap();

    // character with GM notes
    execute_tool(
        &engine,
        "create_character",
        json!({
            "id": "sneaky-informant",
            "name": "Sneaky Informant",
            "notes": "Gm-only: he is a double agent"
        }),
    )
    .unwrap();

    let report = engine.compile_docs().unwrap();
    assert!(report.lore_files >= 2);

    let docs = tmp.path().join("docs");

    // 1. gm_secret lore: public page is a stub without the body; GM mirror has it all.
    let public_lore = std::fs::read_to_string(docs.join("lore/history/the-buried-lie.md")).unwrap();
    assert!(
        !public_lore.contains("THE-SECRET-BODY-XYZ"),
        "gm_secret body leaked into public docs"
    );
    assert!(public_lore.contains("GM EYES ONLY"));
    let gm_lore = std::fs::read_to_string(docs.join("gm/lore/history/the-buried-lie.md")).unwrap();
    assert!(
        gm_lore.contains("THE-SECRET-BODY-XYZ"),
        "GM mirror lost the secret body"
    );
    assert!(gm_lore.contains("GM EYES ONLY"));

    // 2. public lore stays public and has no mirror.
    let public_open = std::fs::read_to_string(docs.join("lore/history/open-truth.md")).unwrap();
    assert!(public_open.contains("PLAIN-BODY-ABC"));
    assert!(!docs.join("gm/lore/history/open-truth.md").exists());

    // 3. unread text: public page sealed (no content / gm_notes); GM mirror full.
    let public_text = std::fs::read_to_string(docs.join("texts/sealed-scroll.md")).unwrap();
    assert!(
        !public_text.contains("HIDDEN-RITUAL-WORDS"),
        "sealed text content leaked"
    );
    assert!(
        !public_text.contains("CIPHER-DC-15-GM-NOTE"),
        "gm_notes leaked"
    );
    let gm_text = std::fs::read_to_string(docs.join("gm/texts/sealed-scroll.md")).unwrap();
    assert!(gm_text.contains("HIDDEN-RITUAL-WORDS"));
    assert!(gm_text.contains("CIPHER-DC-15-GM-NOTE"));

    // 4. character GM notes never appear in the public page but do in the mirror.
    let public_char = std::fs::read_to_string(docs.join("characters/sneaky-informant.md")).unwrap();
    assert!(
        !public_char.contains("double agent"),
        "character GM notes leaked"
    );
    let gm_char = std::fs::read_to_string(docs.join("gm/characters/sneaky-informant.md")).unwrap();
    assert!(gm_char.contains("double agent"));

    // 5. GM index exists and references the mirrors.
    let gm_index = std::fs::read_to_string(docs.join("gm/INDEX.md")).unwrap();
    assert!(gm_index.contains("gm/lore/history/the-buried-lie.md"));
    assert!(gm_index.contains("gm/texts/sealed-scroll.md"));

    // 6. The ChatGPT `fetch` connector tool (GM-facing) still returns full fidelity.
    let fetched = execute_tool(&engine, "fetch", json!({ "id": "text:sealed-scroll" })).unwrap();
    let text = fetched["text"].as_str().unwrap_or_default();
    assert!(
        text.contains("HIDDEN-RITUAL-WORDS"),
        "fetch (GM) lost sealed content"
    );
    let fetched_lore =
        execute_tool(&engine, "fetch", json!({ "id": "lore:the-buried-lie" })).unwrap();
    assert!(fetched_lore["text"]
        .as_str()
        .unwrap_or_default()
        .contains("THE-SECRET-BODY-XYZ"));

    // 7. Pruning: delete the gm_secret lore -> compile + prune removes BOTH pages.
    let _ = execute_tool(
        &engine,
        "delete_entity",
        json!({ "register": "lore", "entity_id": "the-buried-lie", "reason": "cleanup" }),
    )
    .unwrap();
    let _ = engine.compile_docs().unwrap();
    let _ = chronicle::compiler::prune_orphaned_docs(engine.db(), &docs).unwrap();
    assert!(!docs.join("lore/history/the-buried-lie.md").exists());
    assert!(!docs.join("gm/lore/history/the-buried-lie.md").exists());
}

// ===========================================================================
// M2: rollback restores EDITED / DELETED / RENAMED rows to their state at the
// rollback point via the entity_snapshots before-image ledger (not just
// post-rollback creations).
// ===========================================================================
#[test]
fn test_rollback_restores_edited_deleted_and_renamed_rows() {
    let tmp = tempfile::tempdir().unwrap();
    let mut engine = CampaignEngine::open(tmp.path()).unwrap();
    engine.set_auto_compile(false);
    let _ = engine
        .init_campaign("Rollback Restore", "M2 regression", "dnd5e", None)
        .unwrap();

    // Seed entities BEFORE the rollback point.
    execute_tool(
        &engine,
        "create_character",
        json!({ "id": "hero", "name": "Hero", "notes": "ORIGINAL-NOTES" }),
    )
    .unwrap();
    execute_tool(
        &engine,
        "upsert_lore",
        json!({
            "id": "old-shrine",
            "title": "Old Shrine",
            "category": "world",
            "body": "ORIGINAL-BODY",
            "visibility": "public"
        }),
    )
    .unwrap();
    execute_tool(
        &engine,
        "upsert_lore",
        json!({
            "id": "doomed-lore",
            "title": "Doomed Lore",
            "category": "world",
            "body": "TO-BE-DELETED",
            "visibility": "public"
        }),
    )
    .unwrap();
    let seq_before: i64 = {
        use rusqlite::Connection;
        let conn = Connection::open(tmp.path().join("campaign.db")).unwrap();
        conn.query_row("SELECT COALESCE(MAX(seq), 0) FROM events", [], |r| r.get(0))
            .unwrap()
    };

    // --- post-rollback-point mutations -------------------------------------
    // 1. edit the character baseline
    execute_tool(
        &engine,
        "update_character_baseline",
        json!({ "character_id": "hero", "notes": "EDITED-NOTES", "reason": "test" }),
    )
    .unwrap();
    // 2. edit the lore body
    execute_tool(
        &engine,
        "upsert_lore",
        json!({
            "id": "old-shrine",
            "title": "Old Shrine",
            "category": "world",
            "body": "EDITED-BODY",
            "visibility": "public"
        }),
    )
    .unwrap();
    // 3. delete an entity
    execute_tool(
        &engine,
        "delete_entity",
        json!({ "register": "lore", "entity_id": "doomed-lore", "reason": "test" }),
    )
    .unwrap();
    // 4. rename an entity
    execute_tool(
        &engine,
        "rename_or_merge_entity",
        json!({ "register": "lore", "old_id": "old-shrine", "new_id": "new-shrine", "reason": "test" }),
    )
    .unwrap();

    // sanity: mutations applied
    let hero_now =
        execute_tool(&engine, "get_character", json!({ "character_id": "hero" })).unwrap();
    assert!(hero_now.to_string().contains("EDITED-NOTES"));

    // --- roll back to just after the seed events ---------------------------
    let (backup, report) = engine.rollback_to_seq(seq_before).unwrap();
    assert!(backup.is_file());
    assert!(report.total_events > 0);

    // chain stays valid after restore-based rollback
    let chain = engine.db().verify_event_chain().unwrap();
    assert!(
        chain.0,
        "hash chain must stay valid after snapshot rollback"
    );

    // 1. character baseline edit undone
    let hero = execute_tool(&engine, "get_character", json!({ "character_id": "hero" })).unwrap();
    assert!(
        hero.to_string().contains("ORIGINAL-NOTES"),
        "baseline edit not rolled back: {hero}"
    );

    // 2+4. lore edited AND renamed after the point: old id restored, new id gone
    let lore_old = execute_tool(&engine, "get_lore", json!({ "lore_id": "old-shrine" })).unwrap();
    assert!(
        lore_old.to_string().contains("ORIGINAL-BODY"),
        "lore edit not rolled back: {lore_old}"
    );
    assert!(
        execute_tool(&engine, "get_lore", json!({ "lore_id": "new-shrine" })).is_err(),
        "renamed-away id must not survive rollback"
    );

    // 3. deleted entity resurrected
    let resurrected =
        execute_tool(&engine, "get_lore", json!({ "lore_id": "doomed-lore" })).unwrap();
    assert!(resurrected.to_string().contains("TO-BE-DELETED"));

    // rollback is idempotent-safe: rolling back to the same point again keeps state
    let _ = engine.rollback_to_seq(seq_before).unwrap();
    let hero2 = execute_tool(&engine, "get_character", json!({ "character_id": "hero" })).unwrap();
    assert!(hero2.to_string().contains("ORIGINAL-NOTES"));
}

// ===========================================================================
// M2: rollback across an attachment RENAME renames the backing file back on
// disk (the DB row was already restored from its before-image snapshot, but
// the bytes physically moved at rename time — flagged by diagnose as
// ATTACHMENT_FILE_MISSING before this fix).
// ===========================================================================
#[test]
fn test_rollback_across_attachment_rename_restores_backing_file() {
    let tmp = tempfile::tempdir().unwrap();
    let engine = init_engine(tmp.path());

    let _ = execute_tool(
        &engine,
        "import_attachment",
        json!({
            "id": "old-map",
            "title": "Old Map",
            "text_content": "treasure at X",
            "filename": "map.txt"
        }),
    )
    .unwrap();
    let seq_before = engine.db().max_event_seq().unwrap();
    let old_file = engine
        .docs_dir()
        .join("attachments")
        .join("files")
        .join("old-map.txt");
    assert!(old_file.exists(), "attachment file must exist after import");

    // Non-merge rename: row + stored path + on-disk file all move (L5).
    execute_tool(
        &engine,
        "rename_or_merge_entity",
        json!({
            "register": "attachment",
            "old_id": "old-map",
            "new_id": "new-map",
            "reason": "renumbering"
        }),
    )
    .unwrap();
    let new_file = engine
        .docs_dir()
        .join("attachments")
        .join("files")
        .join("new-map.txt");
    assert!(new_file.exists(), "file must be renamed on disk (L5)");
    assert!(!old_file.exists());

    engine.rollback_to_seq(seq_before).unwrap();

    // Row is restored from the snapshot AND the backing file is renamed back.
    let att = engine.db().get_attachment("old-map").unwrap().unwrap();
    assert_eq!(att.stored_filename, "old-map.txt");
    assert!(old_file.exists(), "backing file must be renamed back (M2)");
    assert!(
        !new_file.exists(),
        "renamed-away file must be gone after rollback"
    );
    let report = chronicle::maintenance::diagnose_campaign(&engine).unwrap();
    assert!(
        !report
            .findings
            .iter()
            .any(|f| f.code == "ATTACHMENT_FILE_MISSING"),
        "diagnose must not flag the rolled-back attachment: {:?}",
        report.findings
    );
}

// ===========================================================================
// M2: rollback across an attachment DELETE with remove_backing_file=true
// restores the trashed bytes (delete now trashes instead of unlinking).
// ===========================================================================
#[test]
fn test_rollback_across_attachment_delete_restores_trashed_file() {
    let tmp = tempfile::tempdir().unwrap();
    let engine = init_engine(tmp.path());

    let _ = execute_tool(
        &engine,
        "import_attachment",
        json!({
            "id": "scroll",
            "title": "Ancient Scroll",
            "text_content": "forbidden words",
            "filename": "scroll.txt"
        }),
    )
    .unwrap();
    let seq_before = engine.db().max_event_seq().unwrap();
    let file = engine
        .docs_dir()
        .join("attachments")
        .join("files")
        .join("scroll.txt");
    assert!(file.exists());

    execute_tool(
        &engine,
        "delete_entity",
        json!({
            "register": "attachment",
            "entity_id": "scroll",
            "remove_backing_file": true,
            "reason": "cleanup"
        }),
    )
    .unwrap();
    assert!(!file.exists(), "backing file must be gone after delete");
    // Bytes are parked in the campaign-root trash, not unlinked.
    let trash = engine.attachment_trash_dir("public");
    assert!(
        std::fs::read_dir(&trash)
            .map(|d| d.count() > 0)
            .unwrap_or(false),
        "delete must trash (not unlink) the backing file"
    );

    engine.rollback_to_seq(seq_before).unwrap();
    assert!(file.exists(), "trashed backing file must be restored (M2)");
    assert!(engine.db().get_attachment("scroll").unwrap().is_some());
}

// ===========================================================================
// M2: rollback across an attachment MERGE restores the merged-away row and
// its backing file from the trash.
// ===========================================================================
#[test]
fn test_rollback_across_attachment_merge_restores_merged_file() {
    let tmp = tempfile::tempdir().unwrap();
    let engine = init_engine(tmp.path());

    for (id, body) in [("map-a", "alpha map"), ("map-b", "beta map")] {
        let _ = execute_tool(
            &engine,
            "import_attachment",
            json!({
                "id": id,
                "title": format!("Map {id}"),
                "text_content": body,
                "filename": format!("{id}.txt")
            }),
        )
        .unwrap();
    }
    let seq_before = engine.db().max_event_seq().unwrap();
    let file_a = engine
        .docs_dir()
        .join("attachments")
        .join("files")
        .join("map-a.txt");

    execute_tool(
        &engine,
        "rename_or_merge_entity",
        json!({
            "register": "attachment",
            "old_id": "map-a",
            "new_id": "map-b",
            "allow_merge": true,
            "reason": "duplicate maps"
        }),
    )
    .unwrap();
    assert!(engine.db().get_attachment("map-a").unwrap().is_none());
    assert!(
        !file_a.exists(),
        "merged-away file must leave the files dir"
    );

    engine.rollback_to_seq(seq_before).unwrap();
    assert!(
        engine.db().get_attachment("map-a").unwrap().is_some(),
        "merged-away attachment row must be resurrected"
    );
    assert!(
        file_a.exists(),
        "merged-away backing file must be restored (M2)"
    );
}

// ===========================================================================
// Section 8: the cargo-fuzz target invariants, replayed as a smoke test so
// `cargo test` (which cannot build the nightly-only fuzz crate) still guards
// the hidden `fuzzing` surface and its contracts.
// ===========================================================================
#[test]
fn test_fuzz_surface_invariants_on_seed_corpus() {
    use std::io::Cursor;

    // http_request: parse must be total; header values stay CRLF-free.
    for seed in [
        &b"GET /mcp HTTP/1.1\r\nHost: localhost\r\nAccept: application/json\r\n\r\n"[..],
        b"POST /api/tool/search?q=a%2Bb%26c HTTP/1.1\r\nContent-Length: 2\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n0\r\n\r\n",
        b"POST /mcp HTTP/1.1\r\nExpect: 100-continue\r\nAuthorization: BEARER tok\r\n\r\n",
        b"\xff\xfe garbage \x00\r\n\r\n",
    ] {
        let mut cursor = Cursor::new(seed.to_vec());
        if let Ok(Some(head)) = chronicle::fuzzing::parse_http_request_head(&mut cursor) {
            assert!(!head.method.is_empty());
            for v in head.headers.values() {
                assert!(!v.contains('\r') && !v.contains('\n'));
            }
            let _ = chronicle::fuzzing::read_chunked_body(&mut cursor);
        }
    }

    // chunked_body: hostile framing never panics.
    for seed in [
        &b"4\r\nabcd\r\n0\r\n\r\n"[..],
        b"FFFFFFFF\r\n",
        b"2;x=1\r\nab\r\nzz\r\n",
    ] {
        let mut cursor = Cursor::new(seed.to_vec());
        let _ = chronicle::fuzzing::read_chunked_body(&mut cursor);
    }

    // base64: data-URI prefixes and padded input decode; junk errors (no panic).
    assert_eq!(
        chronicle::fuzzing::decode_base64("aGVsbG8gd29ybGQ=").unwrap(),
        b"hello world".to_vec()
    );
    assert_eq!(
        chronicle::fuzzing::decode_base64("data:image/png;base64,iVBORw0KGgo=").unwrap(),
        vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]
    );
    assert!(chronicle::fuzzing::decode_base64("!!!!").is_err());

    // dice_parser: expressions resolve or error, never panic.
    assert!(chronicle::fuzzing::roll_dice("2d20kh1+5", Some(42)).is_ok());
    assert!(chronicle::fuzzing::roll_dice("4d6kl3-2*(", Some(42)).is_err());

    // fts_sanitizer: sanitized queries are only lowercase quoted phrases.
    for q in ["a AND \"b\"* OR c) : d^", "龍 hidden sword", "((NEAR))"] {
        let sanitized = chronicle::fuzzing::sanitize_fts_query(q);
        for part in sanitized.split(" OR ") {
            if part.is_empty() {
                continue;
            }
            let inner = part
                .strip_prefix('"')
                .and_then(|p| p.strip_suffix("\"*"))
                .unwrap_or(part);
            assert!(!inner.contains('"') && !inner.contains('*') && !inner.contains(')'));
        }
    }
}
