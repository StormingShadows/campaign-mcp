//! Tool-profile enforcement (M8) lives in its own test binary on purpose: the active
//! profile is process-global state, and keeping these tests isolated means no other
//! test in another binary of the same `cargo test` run can observe a temporary
//! profile override.

use chronicle::engine::CampaignEngine;
use chronicle::mcp::{
    execute_tool, execute_tool_with_policy, set_active_tool_profile, ToolProfile,
};
use serde_json::json;

#[test]
fn test_tool_profiles_are_enforced_at_dispatch() {
    let tmp = tempfile::tempdir().unwrap();
    let mut engine = CampaignEngine::open(tmp.path()).unwrap();
    engine.set_auto_compile(false);
    let _ = engine
        .init_campaign("Profiles", "enforcement test", "dnd5e", None)
        .unwrap();

    // Baseline: legacy profile accepts everything.
    set_active_tool_profile(Some(ToolProfile::Legacy));
    assert!(execute_tool_with_policy(&engine, "campaign_status", json!({}), false).is_ok());

    // Play profile: granular legacy tools are rejected at the dispatch surface...
    set_active_tool_profile(Some(ToolProfile::Play));
    let blocked = execute_tool_with_policy(&engine, "campaign_status", json!({}), false);
    assert!(
        blocked.is_err(),
        "legacy tools must be rejected under the play profile"
    );
    let err_msg = format!("{}", blocked.unwrap_err());
    assert!(
        err_msg.contains("play"),
        "error must explain the profile restriction: {err_msg}"
    );

    // ...while the advertised unified facades and commit_turn/search/fetch stay callable.
    assert!(execute_tool_with_policy(&engine, "scene", json!({ "op": "status" }), false).is_ok());
    assert!(execute_tool_with_policy(
        &engine,
        "commit_turn",
        json!({ "log": { "title": "t" } }),
        false
    )
    .is_ok());

    // The CLI/internal surface (execute_tool) is NOT restricted: domain facades and
    // commit_turn actions resolve to legacy tool names internally.
    assert!(execute_tool(&engine, "campaign_status", json!({})).is_ok());

    // CompactFull adds the admin facade, which is advertised -> allowed.
    set_active_tool_profile(Some(ToolProfile::CompactFull));
    assert!(execute_tool_with_policy(&engine, "admin", json!({ "op": "help" }), false).is_ok());
    assert!(
        execute_tool_with_policy(&engine, "campaign_status", json!({}), false).is_err(),
        "granular tools stay blocked under compact-full"
    );
    // Transaction-exempt admin ops (backup, rollback, restore) must bypass the outer
    // BEGIN IMMEDIATE transaction so PRAGMA wal_checkpoint / VACUUM INTO never fail with
    // SQLITE_LOCKED ("database table is locked").
    let bak = execute_tool_with_policy(
        &engine,
        "admin",
        json!({ "op": "backup", "label": "compact-test" }),
        false,
    )
    .expect("admin(op=backup) must not fail inside an active transaction");
    let bak_path = bak["backup_path"].as_str().unwrap();
    let bak_file = std::path::Path::new(bak_path)
        .file_name()
        .unwrap()
        .to_string_lossy()
        .to_string();
    let ev = execute_tool_with_policy(
        &engine,
        "codex",
        json!({ "op": "log_event", "title": "after backup", "details": "rollback me" }),
        false,
    )
    .unwrap();
    let to_seq = ev["event_seq"].as_i64().unwrap() - 1;
    assert!(
        execute_tool_with_policy(
            &engine,
            "admin",
            json!({ "op": "rollback", "to_seq": to_seq }),
            false
        )
        .is_ok(),
        "admin(op=rollback) must not hit database table locked"
    );
    assert!(
        execute_tool_with_policy(
            &engine,
            "admin",
            json!({ "op": "restore", "backup_filename": bak_file }),
            false
        )
        .is_ok(),
        "admin(op=restore) must succeed cleanly"
    );

    // The advertised tool list for a sanitized profile must not contain legacy names.
    let play_defs = chronicle::mcp::tool_definitions_for_profile(ToolProfile::Play);
    let names: Vec<&str> = play_defs
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|d| d.get("name").and_then(|v| v.as_str()))
        .collect();
    assert!(!names.contains(&"campaign_status"));
    assert!(names.contains(&"scene"));
    assert!(names.contains(&"commit_turn"));
    assert!(names.contains(&"search"));
    assert!(names.contains(&"fetch"));

    // Always restore the default so later binaries in this process are unaffected.
    set_active_tool_profile(Some(ToolProfile::Legacy));
}
