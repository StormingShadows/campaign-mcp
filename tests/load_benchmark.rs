//! Optional load benchmark (Section 8 of the security review): exercise a large
//! synthetic campaign and report timings for the hot read paths. Not part of the
//! normal test run — execute explicitly with:
//!
//!     cargo test --test load_benchmark -- --ignored --nocapture

use chronicle::engine::CampaignEngine;
use serde_json::json;
use std::time::Instant;

#[test]
#[ignore = "load benchmark: run explicitly with --ignored --nocapture"]
fn benchmark_large_campaign_hot_paths() {
    let tmp = tempfile::tempdir().unwrap();
    let mut engine = CampaignEngine::open(tmp.path()).unwrap();
    engine.set_auto_compile(false);
    let _ = engine.init_campaign("Load Bench", "10k events / 300 entities", "dnd5e", None);

    let t0 = Instant::now();
    for i in 0..60 {
        let _ = chronicle::mcp::execute_tool(
            &engine,
            "create_character",
            json!({ "id": format!("npc-{i}"), "name": format!("NPC {i}") }),
        )
        .unwrap();
        let _ = chronicle::mcp::execute_tool(
            &engine,
            "create_place",
            json!({ "id": format!("place-{i}"), "name": format!("Place {i}") }),
        )
        .unwrap();
    }
    let seed_time = t0.elapsed();

    let t1 = Instant::now();
    for i in 0..2_500 {
        let _ = chronicle::mcp::execute_tool(
            &engine,
            "upsert_lore",
            json!({
                "id": format!("bulk-lore-{}", i % 40),
                "title": format!("Bulk Lore {i}"),
                "category": "history",
                "body": format!("Lorem ipsum event number {i} with searchable text."),
                "visibility": "public"
            }),
        )
        .unwrap();
        let _ = chronicle::mcp::execute_tool(
            &engine,
            "log_event",
            json!({
                "title": format!("bulk event {i}"),
                "details": format!("synthetic event {i}")
            }),
        )
        .unwrap();
        let _ = chronicle::mcp::execute_tool(
            &engine,
            "modify_character_resource",
            json!({
                "character_id": format!("npc-{}", i % 60),
                "resource": "hp",
                "delta": -1,
            }),
        )
        .unwrap();
    }
    let mutate_time = t1.elapsed();

    let t2 = Instant::now();
    for i in 0..30 {
        let _ = chronicle::mcp::execute_tool(
            &engine,
            "get_character",
            json!({ "character_id": format!("npc-{i}") }),
        )
        .unwrap();
    }
    let read_time = t2.elapsed();

    let t3 = Instant::now();
    let (valid, count) = engine.db().verify_event_chain().unwrap();
    let chain_time = t3.elapsed();
    assert!(valid);
    assert!(count >= 7_500, "expected a large ledger, got {count}");

    let t4 = Instant::now();
    let report = engine.compile_docs().unwrap();
    let compile_time = t4.elapsed();
    assert!(report.total_events >= 7_500);

    let t5 = Instant::now();
    let _ = chronicle::mcp::execute_tool(
        &engine,
        "search_lore",
        json!({ "query": "lorem", "limit": 20 }),
    )
    .unwrap();
    let fts_time = t5.elapsed();

    println!(
        "\n=== Chronicle load benchmark ({} events) ===",
        report.total_events
    );
    println!("seed 300 entities        : {:>10.2?}", seed_time);
    println!("7,500 mutations          : {:>10.2?}", mutate_time);
    println!("30 character reads       : {:>10.2?}", read_time);
    println!("hash chain verification  : {:>10.2?}", chain_time);
    println!("full docs compile        : {:>10.2?}", compile_time);
    println!("FTS lore search          : {:>10.2?}", fts_time);
}
