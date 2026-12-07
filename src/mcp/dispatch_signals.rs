//! Tool handlers moved verbatim from the former `mcp.rs` monolith.
use super::*;

/// Handler for the `manage_signals` tool (moved verbatim from the former
/// `mcp.rs` monolith dispatcher).
#[allow(unused_variables)]
pub(crate) fn tool_manage_signals(
    engine: &CampaignEngine,
    name: &str,
    args: &Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    execute_manage_signals(engine, args.clone())
}

/// Handler for the `manage_routines` tool (moved verbatim from the former
/// `mcp.rs` monolith dispatcher).
#[allow(unused_variables)]
pub(crate) fn tool_manage_routines(
    engine: &CampaignEngine,
    name: &str,
    args: &Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    execute_manage_routines(engine, args.clone())
}

/// Handler for the `scene` tool (moved verbatim from the former
/// `mcp.rs` monolith dispatcher).
#[allow(unused_variables)]
pub(crate) fn tool_scene(
    engine: &CampaignEngine,
    name: &str,
    args: &Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    execute_domain_scene(engine, args.clone(), allow_local_file_import)
}

/// Handler for the `query` tool (moved verbatim from the former
/// `mcp.rs` monolith dispatcher).
#[allow(unused_variables)]
pub(crate) fn tool_query(
    engine: &CampaignEngine,
    name: &str,
    args: &Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    execute_domain_query(engine, args.clone(), allow_local_file_import)
}

/// Handler for the `resolve` tool (moved verbatim from the former
/// `mcp.rs` monolith dispatcher).
#[allow(unused_variables)]
pub(crate) fn tool_resolve(
    engine: &CampaignEngine,
    name: &str,
    args: &Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    execute_domain_resolve(engine, args.clone(), allow_local_file_import)
}

/// Handler for the `character` tool (moved verbatim from the former
/// `mcp.rs` monolith dispatcher).
#[allow(unused_variables)]
pub(crate) fn tool_character(
    engine: &CampaignEngine,
    name: &str,
    args: &Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    execute_domain_character(engine, args.clone(), allow_local_file_import)
}

/// Handler for the `progression` tool (moved verbatim from the former
/// `mcp.rs` monolith dispatcher).
#[allow(unused_variables)]
pub(crate) fn tool_progression(
    engine: &CampaignEngine,
    name: &str,
    args: &Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    execute_domain_progression(engine, args.clone(), allow_local_file_import)
}

/// Handler for the `world` tool (moved verbatim from the former
/// `mcp.rs` monolith dispatcher).
#[allow(unused_variables)]
pub(crate) fn tool_world(
    engine: &CampaignEngine,
    name: &str,
    args: &Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    execute_domain_world(engine, args.clone(), allow_local_file_import)
}

/// Handler for the `society` tool (moved verbatim from the former
/// `mcp.rs` monolith dispatcher).
#[allow(unused_variables)]
pub(crate) fn tool_society(
    engine: &CampaignEngine,
    name: &str,
    args: &Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    execute_domain_society(engine, args.clone(), allow_local_file_import)
}

/// Handler for the `codex` tool (moved verbatim from the former
/// `mcp.rs` monolith dispatcher).
#[allow(unused_variables)]
pub(crate) fn tool_codex(
    engine: &CampaignEngine,
    name: &str,
    args: &Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    execute_domain_codex(engine, args.clone(), allow_local_file_import)
}

/// Handler for the `economy` tool (moved verbatim from the former
/// `mcp.rs` monolith dispatcher).
#[allow(unused_variables)]
pub(crate) fn tool_economy(
    engine: &CampaignEngine,
    name: &str,
    args: &Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    execute_domain_economy(engine, args.clone(), allow_local_file_import)
}

/// Handler for the `admin` tool (moved verbatim from the former
/// `mcp.rs` monolith dispatcher).
#[allow(unused_variables)]
pub(crate) fn tool_admin(
    engine: &CampaignEngine,
    name: &str,
    args: &Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    execute_domain_admin(engine, args.clone(), allow_local_file_import)
}
