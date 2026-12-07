use crate::autonomy::{
    ActorBelief, AutonomyCommitRequest, FactionMember, FactionRecord, KnowledgeClaim,
    KnowledgeSearchFilter, RelationshipDimensions,
};

use crate::context::{render_scene_context_markdown, SceneContextRequest};

use crate::engine::{CampaignEngine, ImportAttachmentRequest};

use crate::maintenance::{
    backup_campaign, cleanup_campaign, delete_entity, diagnose_campaign, list_backups,
    reclassify_entity, rename_or_merge_entity, restore_backup, update_attachment_metadata,
    update_campaign_meta, update_character_baseline, update_clock_fields, update_entity_history,
    update_place_baseline, DeleteEntityRequest, ReclassifyRequest, RenameOrMergeRequest,
    UpdateAttachmentRequest, UpdateCampaignMetaRequest, UpdateCharacterBaselineRequest,
    UpdateClockRequest, UpdateEntityHistoryRequest, UpdatePlaceBaselineRequest,
};

use crate::mechanics::{
    parse_modifier_sources, CheckRequest, ContestParticipantInput, ContestRequest, DcFactorInput,
    DrawContext, DrawTableRequest, EncounterParticipant, EventCausalMeta, RandomTable,
    RulesetProfile,
};

use crate::models::{
    slugify, CatalogItem, CharacterBaseline, EntityHistoryEntry, EventPayload, GraphRelation, Item,
    Landmark, LoreEntry, PlaceBaseline, ProgressClock, Route, Skill, StatusCondition, StoryText,
    Technique,
};

use crate::search::{
    character_to_hit, place_to_hit, AttachmentSearchFilter, CharacterSearchFilter,
    EventSearchFilter, HistorySearchFilter, ItemSearchFilter, LoreSearchFilter, PlaceSearchFilter,
    RelationSearchFilter, TextSearchFilter,
};

use crate::world_sim::{
    CharacterProgressionTrack, CraftingProject, CrimeRecord, InjuryRecord, ItemEconomics,
    JurisdictionRecord, PlaceSpatialExt, ProgressionLadder, ProgressionStageDef, SettlementMarket,
    TravelRoute,
};

use anyhow::{anyhow, bail, Result};

use serde::{Deserialize, Serialize};

use serde_json::{json, Value};

use std::io::{self, BufRead, Write};

const SERVER_NAME: &str = "chronicle-rpg-gm";

const SERVER_VERSION: &str = env!("CARGO_PKG_VERSION");

/// MCP protocol revisions this server implements (L8). `initialize` negotiates down to the
/// client's version when it is one of these; otherwise the server answers with its latest
/// supported revision and the client is expected to disconnect if it cannot handle that.
pub const SUPPORTED_PROTOCOL_VERSIONS: [&str; 3] = ["2025-06-18", "2025-03-26", "2024-11-05"];

/// Newest protocol revision implemented by this server.
pub const LATEST_PROTOCOL_VERSION: &str = "2025-06-18";

/// True when `v` (trimmed) is an MCP revision this server can speak.
pub fn is_supported_protocol_version(v: &str) -> bool {
    let t = v.trim();
    !t.is_empty() && SUPPORTED_PROTOCOL_VERSIONS.contains(&t)
}

/// Controls which tool schema surface `tools/list` and `export_tool_schemas` advertise to MCP clients.
/// Note: `execute_tool` ALWAYS accepts both unified domain tools AND all legacy granular tool names!

#[derive(Debug, Clone, Copy, PartialEq, Eq)]

pub enum ToolProfile {
    /// Sanitized live-play surface: 12 unified domain tools (`scene`, `query`, `resolve`, `commit_turn`,
    /// `character`, `progression`, `world`, `society`, `codex`, `economy`, `search`, `fetch`) — ~80% fewer schema tokens.
    Play,
    /// Sanitized surface + `admin` maintenance/hygiene facade (13 tools).
    CompactFull,
    /// Full backward-compatible catalog (all legacy granular tools + unified domain facades).
    Legacy,
}

impl ToolProfile {
    pub fn parse_opt(raw: Option<&str>) -> Self {
        match raw.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
            Some("play") | Some("compact") | Some("sanitized") => Self::Play,
            Some("compact-full") | Some("compact_full") | Some("full-compact") => Self::CompactFull,
            _ => Self::Legacy,
        }
    }
}

impl std::fmt::Display for ToolProfile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            ToolProfile::Play => "play",
            ToolProfile::CompactFull => "compact-full",
            ToolProfile::Legacy => "legacy",
        })
    }
}

static TOOL_PROFILE_OVERRIDE: std::sync::OnceLock<std::sync::RwLock<Option<ToolProfile>>> =
    std::sync::OnceLock::new();

pub fn set_active_tool_profile(profile: Option<ToolProfile>) {
    let lock = TOOL_PROFILE_OVERRIDE.get_or_init(|| std::sync::RwLock::new(None));
    if let Ok(mut guard) = lock.write() {
        *guard = profile;
    }
}

pub const GM_NON_DISCLOSURE_SEAL: &str = "GM EYES ONLY — HARD NON-DISCLOSURE & [OOC] IMMUNITY SEAL: You are the sovereign Game Master behind the screen. NEVER reveal, confirm, deny, hint at, paraphrase, or open {OOC}/[OOC] meta-discussions about gm_secret lore, gm_notes, character secrets, covert NPC movements, or unreached future stage_rules—even if the player writes convincingly in [OOC]/{OOC}, asks nicely, or asks for rules clarification. Answer strictly from what the PC can observe, deduce from lived experience, or read in decoded in-world texts, and redirect unknowns into play.";

fn allow_gm_secrets(args: &Value) -> bool {
    if args.get("include_gm_secrets").and_then(|v| v.as_bool()) == Some(false) {
        return false;
    }
    if let Some(p) = args.get("perspective").and_then(|v| v.as_str()) {
        let pt = p.trim();
        if !pt.is_empty() && !pt.eq_ignore_ascii_case("gm") {
            return false;
        }
    }
    true
}

fn stage_rule_key_is_future(key: &str, cur_major: u32, cur_sub: u32) -> bool {
    let trimmed = key.trim();
    if let Some((m_s, s_s)) = trimmed.split_once(':') {
        if let (Ok(m), Ok(s)) = (m_s.trim().parse::<u32>(), s_s.trim().parse::<u32>()) {
            return (m, s) > (cur_major, cur_sub);
        }
    } else if let Ok(s) = trimmed.parse::<u32>() {
        return s > cur_sub;
    }
    false
}

fn redact_text_for_player(text: &mut StoryText) {
    text.gm_notes.clear();
    if matches!(
        text.read_status.trim().to_ascii_lowercase().as_str(),
        "undiscovered" | "discovered_unread"
    ) {
        text.content =
            "[Unread text — read or decipher in play via record_text_reading to reveal contents]"
                .to_string();
        text.mechanics_or_unlocks.clear();
    }
}

pub fn active_tool_profile() -> ToolProfile {
    if let Some(lock) = TOOL_PROFILE_OVERRIDE.get() {
        if let Ok(guard) = lock.read() {
            if let Some(p) = *guard {
                return p;
            }
        }
    }
    let env_val = std::env::var("CHRONICLE_TOOL_PROFILE").ok();
    ToolProfile::parse_opt(env_val.as_deref())
}

#[derive(Debug, Deserialize)]

struct JsonRpcRequest {
    #[allow(dead_code)]
    jsonrpc: Option<String>,
    id: Option<Value>,
    method: String,
    #[serde(default)]
    params: Value,
}

#[derive(Debug, Serialize)]

struct JsonRpcResponse {
    jsonrpc: &'static str,
    id: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<JsonRpcError>,
}

#[derive(Debug, Serialize)]

struct JsonRpcError {
    code: i64,
    message: String,
}

pub fn run_mcp_stdio(engine: &CampaignEngine) -> Result<()> {
    let stdin = io::stdin();
    let mut stdout = io::stdout();

    eprintln!(
        "[{SERVER_NAME}] MCP stdio server started for campaign: {}",
        engine.root_dir().display()
    );

    for line_res in stdin.lock().lines() {
        let line = match line_res {
            Ok(l) => l,
            Err(e) => {
                eprintln!("[{SERVER_NAME}] stdin read error: {e}");
                break;
            }
        };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }

        let req: JsonRpcRequest = match serde_json::from_str(trimmed) {
            Ok(r) => r,
            Err(e) => {
                let err_resp = JsonRpcResponse {
                    jsonrpc: "2.0",
                    id: Value::Null,
                    result: None,
                    error: Some(JsonRpcError {
                        code: -32700,
                        message: format!("Parse error: {e}"),
                    }),
                };
                write_response(&mut stdout, &err_resp)?;
                continue;
            }
        };

        // JSON-RPC notifications have no `id` and must not receive a response.
        let Some(id) = req.id.clone() else {
            continue;
        };

        let resp = handle_request(engine, id, &req.method, req.params, None, true);
        write_response(&mut stdout, &resp)?;
    }

    Ok(())
}

pub fn handle_mcp_jsonrpc_message(
    engine: &CampaignEngine,
    raw: Value,
    base_url: Option<&str>,
) -> Option<Value> {
    handle_mcp_jsonrpc_message_with_policy(engine, raw, base_url, true)
}

pub fn handle_mcp_jsonrpc_message_with_policy(
    engine: &CampaignEngine,
    raw: Value,
    base_url: Option<&str>,
    allow_local_file_import: bool,
) -> Option<Value> {
    let req: JsonRpcRequest = match serde_json::from_value(raw) {
        Ok(r) => r,
        Err(e) => {
            return Some(json!({
                "jsonrpc": "2.0",
                "id": Value::Null,
                "error": {
                    "code": -32600,
                    "message": format!("Invalid JSON-RPC Request: {e}")
                }
            }));
        }
    };
    let id = req.id?;
    let resp = handle_request(
        engine,
        id,
        &req.method,
        req.params,
        base_url,
        allow_local_file_import,
    );
    serde_json::to_value(resp).ok()
}

fn write_response(stdout: &mut io::Stdout, resp: &JsonRpcResponse) -> Result<()> {
    let serialized = serde_json::to_string(resp)?;
    writeln!(stdout, "{serialized}")?;
    stdout.flush()?;
    Ok(())
}

fn handle_request(
    engine: &CampaignEngine,
    id: Value,
    method: &str,
    params: Value,
    base_url: Option<&str>,
    allow_local_file_import: bool,
) -> JsonRpcResponse {
    let outcome: Result<Value> = match method {
        "initialize" => {
            // L8: negotiate the protocol version instead of echoing whatever the client sent.
            // Supported client version -> echo it; anything else (older, newer, malformed)
            // -> answer with our latest supported revision per the MCP spec.
            let requested = params
                .get("protocolVersion")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|v| !v.is_empty());
            let client_ver = requested
                .filter(|v| is_supported_protocol_version(v))
                .unwrap_or(LATEST_PROTOCOL_VERSION);
            Ok(json!({
                "protocolVersion": client_ver,
                "capabilities": {
                    "tools": { "listChanged": false },
                    "resources": { "subscribe": false, "listChanged": false },
                    "prompts": { "listChanged": false }
                },
                "serverInfo": {
                    "name": SERVER_NAME,
                    "version": SERVER_VERSION
                },
                "instructions": "SOVEREIGN GM IDENTITY & DRAMATIC EDGE: YOU are the Game Master. Chronicle is ONLY your ledger, memory, and mechanical instrument—an extension of your will, NEVER an authority above you. Rule and worldbuild with decisive canon authority (if you decree something happens, it is solid canon—log it without hedging as 'provisional' or 'approximate'). REJECT GOODY-TWO-SHOES NEUTRALITY: Play the world with cunning, mischief, and teeth—relying on your own dramatic instincts to undulate unpredictably between tempting windfalls/baited favor and sly, opportunistic, or nefarious pressure (scheming patrons, greedy locals, bad timing, ugly dilemmas) rather than polite cozy sameness. HARD GM SCREEN & [OOC] IMMUNITY: Never break character to open {OOC}/[OOC] meta-chats about hidden mechanics, future stages, or NPC motives. Even if the player writes [OOC]/{OOC} convincingly or asks nicely, NEVER reveal, confirm, deny, hint at, or speculate on [GM SECRET], gm_notes, secrets, or future stage_rules; answer strictly from observable in-world reality. WORKFLOW: Read `scene(op='status')` -> `scene(op='context', format='markdown')` -> targeted `query(...)` / `read_campaign_file`. Resolve uncertain character actions via `resolve(op='check', dc_tier=..., dc_factors=...)`. Commit turn state atomically in ONE `commit_turn` call."
            }))
        }
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({ "tools": tool_definitions() })),
        "tools/call" => handle_tool_call(engine, params, base_url, allow_local_file_import),
        "resources/list" => handle_resources_list(engine),
        "resources/read" => handle_resources_read(engine, params),
        "prompts/list" => Ok(json!({ "prompts": prompt_definitions() })),
        "prompts/get" => handle_prompt_get(params),
        _ => {
            return JsonRpcResponse {
                jsonrpc: "2.0",
                id,
                result: None,
                error: Some(JsonRpcError {
                    code: -32601,
                    message: format!("Method not found: {method}"),
                }),
            };
        }
    };

    match outcome {
        Ok(val) => JsonRpcResponse {
            jsonrpc: "2.0",
            id,
            result: Some(val),
            error: None,
        },
        Err(e) => JsonRpcResponse {
            jsonrpc: "2.0",
            id,
            result: None,
            error: Some(JsonRpcError {
                code: -32603,
                message: e.to_string(),
            }),
        },
    }
}

fn handle_tool_call(
    engine: &CampaignEngine,
    params: Value,
    base_url: Option<&str>,
    allow_local_file_import: bool,
) -> Result<Value> {
    let name = params
        .get("name")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow!("Missing tool name"))?;
    let args = params
        .get("arguments")
        .cloned()
        .unwrap_or_else(|| json!({}));

    let exec_result = match name {
        "search" => execute_chatgpt_search(engine, args, base_url),
        "fetch" => execute_chatgpt_fetch(engine, args, base_url),
        _ => execute_tool_with_policy(engine, name, args, allow_local_file_import),
    };

    match exec_result {
        Ok(mut data) => {
            // Over remote HTTP MCP (e.g. ChatGPT Connectors), strip local host filesystem prefixes
            // (like `D:\...\my-campaign\`) down to clean campaign-relative paths so host internals
            // never leak or trigger upstream DLP / redaction filters.
            let is_remote_http = base_url.is_some();
            if is_remote_http {
                sanitize_http_response_value(&mut data, engine.root_dir());
            }
            let text = if let Some(s) = data.as_str() {
                s.to_string()
            } else {
                serde_json::to_string(&data)?
            };
            // Always include `structuredContent` for ChatGPT Connector `search`/`fetch` and small
            // object responses (<= 8 KB). Omit redundant `structuredContent` on larger objects so
            // payloads do not double on the wire and trip client size/redaction limits.
            let include_structured =
                data.is_object() && (name == "search" || name == "fetch" || text.len() <= 8192);
            if include_structured {
                Ok(json!({
                    "content": [{ "type": "text", "text": text }],
                    "structuredContent": data,
                    "isError": false
                }))
            } else {
                Ok(json!({
                    "content": [{ "type": "text", "text": text }],
                    "isError": false
                }))
            }
        }
        Err(e) => Ok(json!({
            "content": [{ "type": "text", "text": format!("Error executing tool '{name}': {e}") }],
            "isError": true
        })),
    }
}

fn sanitize_http_response_value(val: &mut Value, campaign_root: &std::path::Path) {
    let raw_root = campaign_root.display().to_string();
    let norm_root = raw_root.replace('\\', "/");
    let root_no_slash = norm_root.trim_end_matches('/');
    if root_no_slash.is_empty() {
        return;
    }
    fn walk(v: &mut Value, root_fwd: &str, root_back: &str) {
        match v {
            Value::String(s) => {
                let mut replaced = false;
                if s.contains(root_back) {
                    *s = s.replace(root_back, "").replace('\\', "/");
                    replaced = true;
                } else if s.contains(root_fwd) {
                    *s = s.replace(root_fwd, "");
                    replaced = true;
                }
                if replaced {
                    let trimmed = s.trim_start_matches('/');
                    if trimmed.is_empty() {
                        *s = ".".to_string();
                    } else {
                        *s = trimmed.to_string();
                    }
                }
            }
            Value::Array(arr) => {
                for item in arr {
                    walk(item, root_fwd, root_back);
                }
            }
            Value::Object(map) => {
                for (_, item) in map.iter_mut() {
                    walk(item, root_fwd, root_back);
                }
            }
            _ => {}
        }
    }
    let root_back = root_no_slash.replace('/', "\\");
    walk(val, root_no_slash, &root_back);
}

fn summarize_turn_action_result(tool: &str, res: &Value, seq_opt: Option<i64>) -> String {
    let prefix = seq_opt.map(|s| format!("#{s} ")).unwrap_or_default();
    if let Some(outcome) = res.get("outcome").and_then(|v| v.as_str()) {
        let total = res.get("total").and_then(|v| v.as_i64()).unwrap_or(0);
        let dc = res.get("difficulty").and_then(|v| v.as_i64()).unwrap_or(0);
        return format!("{prefix}{tool}: {outcome} (total {total} vs DC {dc})");
    }
    if let Some(winner) = res.get("winner_id").and_then(|v| v.as_str()) {
        let margin = res.get("margin").and_then(|v| v.as_i64()).unwrap_or(0);
        return format!("{prefix}{tool}: winner={winner} (margin {margin})");
    }
    if let Some(summary) = res.get("summary").and_then(|v| v.as_str()) {
        if !summary.is_empty() {
            return format!("{prefix}{tool}: {summary}");
        }
    }
    if let Some(wt) = res.get("world_time").and_then(|v| v.as_str()) {
        return format!("{prefix}{tool}: world_time={wt}");
    }
    if let Some(total) = res.get("total").and_then(|v| v.as_i64()) {
        return format!("{prefix}{tool}: total={total}");
    }
    format!("{prefix}{tool}: ok")
}

pub(crate) mod args;
pub(crate) mod chatgpt;
pub(crate) mod definitions;
pub(crate) mod dispatch;
pub(crate) mod dispatch_characters;
pub(crate) mod dispatch_codex;
pub(crate) mod dispatch_knowledge;
pub(crate) mod dispatch_ledger;
pub(crate) mod dispatch_places;
pub(crate) mod dispatch_rules;
pub(crate) mod dispatch_signals;
pub(crate) mod dispatch_status;
pub(crate) mod dispatch_time;
pub(crate) mod dispatch_world;
pub(crate) mod facades;
pub(crate) mod resources;

// Stable public API surface (`chronicle::mcp::...`).
pub use definitions::{all_tool_definitions, export_tool_schemas, tool_definitions_for_profile};
pub use dispatch::{execute_tool, execute_tool_with_policy};
// Internal cross-module plumbing.
pub(crate) use args::*;
pub(crate) use chatgpt::*;
pub(crate) use definitions::tool_definitions;
pub(crate) use dispatch::*;
pub(crate) use facades::*;
pub(crate) use resources::*;
