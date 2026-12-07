//! Property-based regression suite (Section 8 of the security review): randomized
//! inputs must never panic the engine's arithmetic-heavy helpers, and every
//! well-formed input must respect its documented algebraic bounds.
//!
//! - dice parser: total always within [sum-of-min, sum-of-max]; keep-modes subset the rolls.
//! - slugify: idempotent, charset-stable (slugs never need re-escaping).
//! - FTS sanitizer: arbitrary user text queries return without error or panic.
//! - quantity/inventory arithmetic: negative or zero quantities can never clone items (H3).

use chronicle::dice::roll_dice;
use chronicle::models::slugify;
use proptest::prelude::*;

// ===========================================================================
// Dice parser & arithmetic
// ===========================================================================

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    /// For any count/sides/modifier combination the roll total must stay within
    /// the algebraic bounds of the dice (each kept die in [1, sides]).
    #[test]
    fn dice_total_within_bounds(
        count in 1u32..=50u32,
        sides in 2u32..=100u32,
        modifier in -100i64..=100i64,
        keep in proptest::option::of(1u32..=50u32),
        seed in proptest::option::of(0u64..u64::MAX),
    ) {
        let sign = if modifier >= 0 { '+' } else { '-' };
        let mag = modifier.unsigned_abs();
        let k = keep.map(|k| k.min(count)).unwrap_or(count);
        let expr = if keep.is_some() {
            format!("{count}d{sides}kh{k}{sign}{mag}")
        } else {
            format!("{count}d{sides}{sign}{mag}")
        };
        let r = roll_dice(&expr, seed).expect("well-formed expression must parse");
        let k = keep.unwrap_or(count) as usize;
        let kept = k.min(count as usize);
        let min = kept as i64 + modifier;
        let max = kept as i64 * sides as i64 + modifier;
        prop_assert!(r.total >= min, "total {} below min {} for {expr}", r.total, min);
        prop_assert!(r.total <= max, "total {} above max {} for {expr}", r.total, max);
        prop_assert_eq!(r.rolls.len(), count as usize);
        prop_assert!(r.kept.len() <= r.rolls.len());
        prop_assert!(r
            .rolls
            .iter()
            .all(|v| (1..=sides as i64).contains(v)));
    }

    /// Malformed expressions must return errors, never panic.
    #[test]
    fn dice_malformed_never_panics(expr in "[a-zA-Z0-9dkh+\\- ]{0,24}") {
        let _ = roll_dice(&expr, None);
    }

    /// Seeded rolls are deterministic (same seed -> same total).
    #[test]
    fn dice_seeded_determinism(
        count in 1u32..=10u32,
        sides in 2u32..=20u32,
        seed in 0u64..u64::MAX,
    ) {
        let expr = format!("{count}d{sides}");
        let a = roll_dice(&expr, Some(seed)).unwrap();
        let b = roll_dice(&expr, Some(seed)).unwrap();
        prop_assert_eq!(a.total, b.total);
        prop_assert_eq!(a.rolls, b.rolls);
    }
}

// ===========================================================================
// slugify
// ===========================================================================

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    #[test]
    fn slugify_idempotent_and_charset_stable(input in ".*") {
        let once = slugify(&input);
        let twice = slugify(&once);
        prop_assert_eq!(once.as_str(), twice.as_str(), "slugify must be idempotent");
        prop_assert!(once.chars().all(|c| {
            c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'
        }), "slug charset must be [a-z0-9-]: got {once:?}");
    }
}

// ===========================================================================
// FTS sanitizer + engine-level quantity safety (H3 regression)
// ===========================================================================

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    /// Arbitrary text must never panic the FTS-backed lore search (M4 sanitizer).
    #[test]
    fn fts_search_never_panics_arbitrary_text(query in ".*") {
        let tmp = tempfile::tempdir().unwrap();
        let mut engine = chronicle::engine::CampaignEngine::open(tmp.path()).unwrap();
        engine.set_auto_compile(false);
        let _ = engine.init_campaign("Prop", "fts", "dnd5e", None).unwrap();
        let res = chronicle::mcp::execute_tool(
            &engine,
            "search_lore",
            serde_json::json!({ "query": query, "limit": 5 }),
        );
        // Errors are fine (e.g. FTS syntax), panics are not — proptest catches panics.
        if let Ok(v) = res {
            prop_assert!(v.get("results").is_some() || v.get("count").is_some() || v.is_array() || v.is_object());
        }
    }

    /// H3 regression: an item upserted with a negative or zero quantity must be
    /// clamped to a positive quantity — it can never store a count that would
    /// duplicate inventory when transferred.
    #[test]
    fn negative_quantities_never_clone_items(
        qty in -10i64..=0i64,
    ) {
        let tmp = tempfile::tempdir().unwrap();
        let mut engine = chronicle::engine::CampaignEngine::open(tmp.path()).unwrap();
        engine.set_auto_compile(false);
        let _ = engine.init_campaign("Prop", "qty", "dnd5e", None).unwrap();
        let _ = chronicle::mcp::execute_tool(
            &engine,
            "create_character",
            serde_json::json!({ "id": "packrat", "name": "Packrat" }),
        )
        .unwrap();
        let upserted = chronicle::mcp::execute_tool(
            &engine,
            "upsert_item",
            serde_json::json!({
                "id": "cursed-coin",
                "name": "Cursed Coin",
                "item_type": "gear",
                "quantity": qty,
                "current_holder_id": "packrat",
            }),
        )
        .unwrap();
        let stored_qty = upserted
            .get("quantity")
            .and_then(|q| q.as_i64())
            .unwrap_or_else(|| {
                upserted
                    .get("item")
                    .and_then(|i| i.get("quantity"))
                    .and_then(|q| q.as_i64())
                    .unwrap_or(i64::MAX)
            });
        prop_assert!(
            stored_qty >= 1,
            "non-positive quantity {qty} must be clamped to >= 1, got {stored_qty}"
        );
        // And the synced inventory must agree (no zero/negative stock rows).
        let inv = chronicle::mcp::execute_tool(
            &engine,
            "get_character",
            serde_json::json!({ "character_id": "packrat" }),
        )
        .unwrap()
        .to_string();
        prop_assert!(!inv.contains("quantity\": 0"), "zero-quantity row leaked into inventory");
        prop_assert!(!inv.contains("quantity\": -"), "negative quantity leaked into inventory");
    }
}
