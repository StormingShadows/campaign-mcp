//! C3: Centralized diegetic refusal voice for in-world mechanical & epistemic blocks.
//!
//! Scope rule (intentional):
//! - **Use this module** for in-world impossibility, scarcity, cooldowns, unread texts,
//!   impassable routes, dead actors, and epistemic knowledge boundaries.
//! - **Do NOT use this module** for JSON/schema/parameter/type validation errors
//!   (`mcp_schema.rs`, `dispatch_rules.rs`, `args.rs`), which must stay machine-readable
//!   self-correction payloads for the caller.

use anyhow::{anyhow, Error};

/// Canonical prefix for every in-world mechanical or epistemic refusal.
pub const WORLD_REFUSAL_PREFIX: &str = "[The World refuses]";

/// Formats a generic in-world refusal with the canonical `[The World refuses]` prefix.
pub fn world_refuses(message: impl std::fmt::Display) -> Error {
    anyhow!("{WORLD_REFUSAL_PREFIX} {message}")
}

/// Epistemic guard: an actor tried to act on a knowledge claim they have never learned.
pub fn epistemic_unknown_claim(actor_id: &str, claim_id: &str) -> Error {
    world_refuses(format!(
        "'{actor_id}' has never learned '{claim_id}' and cannot act on knowledge beyond their ken."
    ))
}

/// Epistemic guard: an actor tried to truthfully spread a claim they do not hold.
pub fn epistemic_cannot_propagate(actor_id: &str, claim_id: &str) -> Error {
    world_refuses(format!(
        "'{actor_id}' does not know '{claim_id}' and cannot speak it as truth (set deceptive=true if fabricating a falsehood)."
    ))
}

/// Actor status guard: a deceased character cannot take living-world actions.
pub fn actor_deceased(actor_id: &str) -> Error {
    world_refuses(format!(
        "'{actor_id}' is deceased and cannot act in the living world."
    ))
}

/// Scarcity / atomic funds guard: owner lacks sufficient currency (even after denomination change).
pub fn insufficient_funds(
    owner_id: &str,
    currency: &str,
    has: i64,
    needed: i64,
    context: &str,
) -> Error {
    world_refuses(format!(
        "'{owner_id}' cannot afford {needed} {currency} ({context}; holds {has} {currency}). No coin or goods changed hands."
    ))
}

/// Inventory ownership guard: character does not carry the requested item.
pub fn item_not_possessed(owner_name: &str, item_name: &str) -> Error {
    world_refuses(format!(
        "{owner_name} does not carry '{item_name}' and cannot hand over what they do not hold."
    ))
}

/// Inventory quantity guard: character carries fewer units than requested.
pub fn insufficient_item_quantity(
    owner_name: &str,
    item_name: &str,
    has: i64,
    needed: i64,
) -> Error {
    world_refuses(format!(
        "{owner_name} carries only {has}x '{item_name}' and cannot part with {needed}."
    ))
}

/// Geography / logistics guard: no open route connects origin and destination.
pub fn route_impassable(from_place: &str, to_place: &str, detail: &str) -> Error {
    world_refuses(format!(
        "No passable road connects '{from_place}' to '{to_place}' ({detail})."
    ))
}

/// Two-phase reading gate: text has not been read or deciphered in play yet.
pub fn sealed_unread_text(text_id: &str, read_status: &str) -> Error {
    world_refuses(format!(
        "'{text_id}' remains sealed ({read_status}). Someone must read or decipher it in play via `record_text_reading` first (or pass `gm_override: true` for behind-the-screen GM inspection)."
    ))
}

/// GM-screen boundary: target lies behind the GM screen (`gm_secret` lore or `docs/gm/`).
pub fn sealed_gm_secret(kind: &str, id: &str) -> Error {
    world_refuses(format!(
        "That {kind} ('{id}') lies behind the GM screen. Pass `gm_override: true` for behind-the-screen GM inspection."
    ))
}

/// Technique resource guard: actor lacks the resource cost to invoke a technique.
pub fn technique_insufficient_resource(
    actor_name: &str,
    technique_name: &str,
    resource: &str,
    has: i64,
    cost: i64,
) -> Error {
    world_refuses(format!(
        "{actor_name} lacks the {resource} to invoke '{technique_name}' (requires {cost} {resource}; has {has})."
    ))
}

/// Technique cooldown guard: technique is still recovering from its previous invocation.
pub fn technique_on_cooldown(actor_name: &str, technique_name: &str, detail: &str) -> Error {
    world_refuses(format!(
        "{actor_name} cannot invoke '{technique_name}' yet — the technique is still recovering ({detail})."
    ))
}

/// Strict check grounding guard: referenced trait/skill/technique/gear does not exist on the actor.
pub fn strict_check_missing_refs(action: &str, missing: &str) -> Error {
    world_refuses(format!(
        "Cannot ground '{action}' in lived state: {missing}."
    ))
}
