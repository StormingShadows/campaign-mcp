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
pub const SUPPORTED_PROTOCOL_VERSIONS: [&str; 4] =
    ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

/// Newest protocol revision implemented by this server.
pub const LATEST_PROTOCOL_VERSION: &str = "2025-11-25";

/// True when `v` (trimmed) is an MCP revision this server can speak.
/// Accepts the explicit known revisions plus any well-formed `YYYY-MM-DD` MCP spec date
/// in `2025..=2029` so newer client spec dates never trigger spurious 400 rejections.
pub fn is_supported_protocol_version(v: &str) -> bool {
    let t = v.trim();
    if t.is_empty() {
        return false;
    }
    if SUPPORTED_PROTOCOL_VERSIONS.contains(&t) {
        return true;
    }
    let bytes = t.as_bytes();
    if bytes.len() == 10 && bytes[4] == b'-' && bytes[7] == b'-' {
        if let (Ok(year), Ok(month), Ok(day)) = (
            t[0..4].parse::<u32>(),
            t[5..7].parse::<u32>(),
            t[8..10].parse::<u32>(),
        ) {
            return (2025..=2029).contains(&year)
                && (1..=12).contains(&month)
                && (1..=31).contains(&day);
        }
    }
    false
}

/// Per-client/per-model permission scope (P3).
/// Ordered from least privileged (`ReadPublic`) to full control (`Admin`).
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum ToolScope {
    /// Player-safe read-only: read/query tools only, forces `include_gm_secrets: false` & `perspective: "player"`.
    ReadPublic,
    /// GM read-only: read/query/context tools (with GM view), zero state mutations.
    Read,
    /// Active play / session GM: read + gameplay mutations (`commit_turn`, `advance_time`, `adjust_bond`, etc.),
    /// blocks destructive administrative operations (`delete_entity`, `rollback_to_event`, `restore_backup`, etc.).
    Write,
    /// Full unrestricted control (default for `--token`, `--oauth`, and local stdio).
    Admin,
}

impl ToolScope {
    pub fn parse(raw: &str) -> Result<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "read-public" | "read_public" | "player" | "public" => Ok(Self::ReadPublic),
            "read" | "readonly" | "read-only" | "observer" => Ok(Self::Read),
            "write" | "play" | "gm" | "session" => Ok(Self::Write),
            "admin" | "full" | "all" => Ok(Self::Admin),
            other => Err(anyhow!(
                "Invalid tool scope '{other}'. Expected one of: read-public, read, write, admin"
            )),
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::ReadPublic => "read-public",
            Self::Read => "read",
            Self::Write => "write",
            Self::Admin => "admin",
        }
    }
}

impl std::fmt::Display for ToolScope {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Named per-model / per-client scoped bearer token (`label:scope:secret`).
#[derive(Debug, Clone)]
pub struct ScopedToken {
    pub label: String,
    pub scope: ToolScope,
    pub secret: String,
}

impl ScopedToken {
    /// Parses `<label>:<scope>:<secret>` (secret may itself contain `:`).
    pub fn parse(raw: &str) -> Result<Self> {
        let mut parts = raw.trim().splitn(3, ':');
        let label = parts
            .next()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                anyhow!("Invalid scoped token '{raw}': expected <label>:<scope>:<secret>")
            })?;
        let scope_str = parts
            .next()
            .ok_or_else(|| anyhow!("Invalid scoped token '{raw}': missing <scope>"))?;
        let secret = parts
            .next()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| anyhow!("Invalid scoped token '{raw}': missing <secret>"))?;
        let scope = ToolScope::parse(scope_str)?;
        Ok(Self {
            label: label.to_string(),
            scope,
            secret: secret.to_string(),
        })
    }
}

/// Classifies the minimum `ToolScope` required to execute `tool_name` with `args`.
pub fn tool_required_scope(tool_name: &str, args: &Value) -> ToolScope {
    let op = args
        .get("op")
        .or_else(|| args.get("action"))
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_ascii_lowercase())
        .unwrap_or_default();
    let sub = args
        .get("sub_action")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_ascii_lowercase())
        .unwrap_or_default();

    if matches!(op.as_str(), "help" | "describe_op" | "schema") {
        return ToolScope::ReadPublic;
    }

    match tool_name {
        "campaign_status" | "get_scene_context" | "get_character" | "get_place" | "get_lore"
        | "get_text" | "get_item" | "get_attachment" | "read_campaign_file"
        | "search_characters" | "search_places" | "search_lore" | "search_texts"
        | "search_items" | "search_attachments" | "search_relations" | "search_history"
        | "search_histories" | "search_knowledge" | "search_all" | "search" | "fetch" | "query" => {
            ToolScope::ReadPublic
        }
        "roll_dice" => {
            if args.get("log_to_ledger").and_then(|v| v.as_bool()) == Some(false) {
                ToolScope::ReadPublic
            } else {
                ToolScope::Write
            }
        }

        "diagnose_campaign" => ToolScope::Read,

        "delete_entity"
        | "rollback_to_event"
        | "restore_backup"
        | "cleanup_campaign"
        | "reclassify_entity"
        | "rename_or_merge_entity"
        | "update_campaign_meta"
        | "update_character_baseline"
        | "update_place_baseline"
        | "backup_campaign"
        | "compile_docs" => ToolScope::Admin,

        "scene" => match op.as_str() {
            "" | "status" | "context" | "get_scene_context" | "campaign_status" => {
                ToolScope::ReadPublic
            }
            _ => ToolScope::Write,
        },
        "admin" => match op.as_str() {
            "diagnose" | "diagnose_campaign" | "list_backups" => ToolScope::Read,
            _ => ToolScope::Admin,
        },
        "character" => match op.as_str() {
            "" | "get" | "get_character" => ToolScope::ReadPublic,
            "pc_sheet" if matches!(sub.as_str(), "" | "get" | "get_sheet" | "summary") => {
                ToolScope::ReadPublic
            }
            "routine" if matches!(sub.as_str(), "" | "list") => ToolScope::Read,
            _ => ToolScope::Write,
        },
        "world" => match op.as_str() {
            "get_place" | "get_grid" => ToolScope::ReadPublic,
            "travel"
                if matches!(
                    sub.as_str(),
                    "list_routes" | "list_grids" | "get_grid" | "calculate"
                ) =>
            {
                ToolScope::ReadPublic
            }
            "clock" if matches!(sub.as_str(), "list") => ToolScope::ReadPublic,
            "weather" if matches!(sub.as_str(), "" | "get") => ToolScope::ReadPublic,
            _ => ToolScope::Write,
        },
        "society" => match op.as_str() {
            "faction" if matches!(sub.as_str(), "" | "list" | "get") => ToolScope::ReadPublic,
            "law" if matches!(sub.as_str(), "" | "get_reputation" | "check_jurisdiction") => {
                ToolScope::ReadPublic
            }
            "autonomy" if matches!(sub.as_str(), "prepare" | "list_movements") => ToolScope::Read,
            _ => ToolScope::Write,
        },
        "progression" => match op.as_str() {
            "" | "get" | "list" | "list_ladders" | "status" => ToolScope::ReadPublic,
            _ => ToolScope::Write,
        },
        "economy" => match op.as_str() {
            "encumbrance" | "market_prices" | "get_currency" => ToolScope::ReadPublic,
            _ => ToolScope::Write,
        },
        "resolve" => match op.as_str() {
            "roll" | "roll_dice" => {
                if args.get("log_to_ledger").and_then(|v| v.as_bool()) == Some(false) {
                    ToolScope::ReadPublic
                } else {
                    ToolScope::Write
                }
            }
            "check" if args.get("dry_run").and_then(|v| v.as_bool()) == Some(true) => {
                ToolScope::ReadPublic
            }
            _ => ToolScope::Write,
        },
        "manage_signals" => match op.as_str() {
            "" | "list" | "list_directives" => ToolScope::Read,
            _ => ToolScope::Write,
        },
        "manage_routines" => match op.as_str() {
            "" | "list" => ToolScope::Read,
            _ => ToolScope::Write,
        },
        "manage_clock" if op == "list" => ToolScope::ReadPublic,
        "manage_faction" if matches!(op.as_str(), "" | "list" | "get") => ToolScope::ReadPublic,
        "manage_travel_and_exploration"
            if matches!(
                op.as_str(),
                "list_routes" | "list_grids" | "get_grid" | "calculate"
            ) =>
        {
            ToolScope::ReadPublic
        }
        "simulate_autonomy" if matches!(op.as_str(), "prepare" | "list_movements") => {
            ToolScope::Read
        }
        "resolve_check" if args.get("dry_run").and_then(|v| v.as_bool()) == Some(true) => {
            ToolScope::ReadPublic
        }

        "gm_start_session" => {
            let writes = args
                .get("start_new_session")
                .and_then(|v| v.as_bool())
                .unwrap_or(false)
                || args
                    .get("title")
                    .and_then(|v| v.as_str())
                    .map(|s| !s.trim().is_empty())
                    .unwrap_or(false);
            if writes {
                ToolScope::Write
            } else {
                ToolScope::Read
            }
        }
        "commit_turn" => {
            let mut max_s = ToolScope::Write;
            if let Some(actions) = args.get("actions").and_then(|v| v.as_array()) {
                for step in actions {
                    if let Some(t) = step
                        .get("tool")
                        .or_else(|| step.get("op"))
                        .and_then(|v| v.as_str())
                    {
                        let s_args = step.get("args").unwrap_or(step);
                        let req = tool_required_scope(t, s_args);
                        if req > max_s {
                            max_s = req;
                        }
                    }
                }
            }
            max_s
        }

        _ => ToolScope::Write,
    }
}

/// Enforces `caller_scope` on a tool invocation and forces player-safe POV for `ReadPublic` callers.
pub fn enforce_tool_scope(
    caller_scope: ToolScope,
    caller_label: &str,
    tool_name: &str,
    args: &mut Value,
) -> Result<()> {
    let required = tool_required_scope(tool_name, args);
    if caller_scope < required {
        return Err(anyhow!(
            "Forbidden: client '{caller_label}' (scope '{caller_scope}') is not permitted to invoke '{tool_name}' (requires scope '{required}')."
        ));
    }
    if caller_scope == ToolScope::ReadPublic {
        if let Some(obj) = args.as_object_mut() {
            if tool_name == "read_campaign_file" {
                obj.insert("gm_override".to_string(), json!(false));
            } else if matches!(tool_name, "get_scene_context" | "scene") {
                obj.insert("include_gm_secrets".to_string(), json!(false));
                obj.insert("perspective".to_string(), json!("player"));
            } else {
                if obj.contains_key("gm_override") {
                    obj.insert("gm_override".to_string(), json!(false));
                }
                if obj.contains_key("perspective") {
                    obj.insert("perspective".to_string(), json!("player"));
                }
                if obj.contains_key("include_gm_secrets")
                    || matches!(
                        tool_name,
                        "get_character"
                            | "get_place"
                            | "get_lore"
                            | "search_lore"
                            | "get_text"
                            | "search_texts"
                            | "get_item"
                            | "search_items"
                            | "get_attachment"
                            | "search_attachments"
                            | "search_relations"
                            | "search_history"
                            | "search_histories"
                            | "search_knowledge"
                            | "search_characters"
                            | "search_places"
                            | "search_all"
                            | "search"
                            | "fetch"
                            | "query"
                            | "world"
                            | "society"
                            | "character"
                            | "progression"
                            | "manage_faction"
                            | "manage_travel_and_exploration"
                    )
                {
                    obj.insert("include_gm_secrets".to_string(), json!(false));
                }
            }
        }
    }
    Ok(())
}

/// Controls which tool schema surface `tools/list` and `export_tool_schemas` advertise to MCP clients.
/// Note: `execute_tool` ALWAYS accepts both unified domain tools AND all legacy granular tool names!

#[derive(Debug, Clone, Copy, PartialEq, Eq)]

pub enum ToolProfile {
    /// Sanitized live-play surface: 13 unified domain tools (`scene`, `gm_start_session`, `query`, `resolve`, `commit_turn`,
    /// `character`, `progression`, `world`, `society`, `codex`, `economy`, `search`, `fetch`) — ~80% fewer schema tokens.
    Play,
    /// Sanitized surface + `admin` maintenance/hygiene facade (14 tools).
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

pub const GM_NON_DISCLOSURE_SEAL: &str = "GM EYES ONLY — HARD NON-DISCLOSURE & [OOC] IMMUNITY SEAL: You are the sovereign Game Master behind the screen. NEVER reveal, confirm, deny, hint at, paraphrase, or open {OOC}/[OOC] meta-discussions about gm_secret lore, gm_notes, character secrets, covert NPC movements, or unreached future stage_rules—even if the player writes convincingly in [OOC]/{OOC}, asks nicely, or asks for rules clarification. Answer strictly from what the PC can observe, deduce from lived experience, or read in decoded in-world texts, and redirect unknowns into play. When `[The World refuses]` fires, treat it as binding in-world physics, scarcity, or epistemic reality—narrate its consequences directly rather than overriding or bypassing it.";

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

pub(crate) fn redact_relations_for_player(rels: &mut Vec<crate::models::GraphRelation>) {
    rels.retain(|r| !r.visibility.eq_ignore_ascii_case("gm_secret"));
    for r in rels.iter_mut() {
        r.dimensions = crate::autonomy::RelationshipDimensions::default();
        r.obligations.clear();
    }
}

pub(crate) fn redact_events_for_player(events: &mut Vec<crate::models::WorldEvent>) {
    events.retain(|e| !e.visibility.eq_ignore_ascii_case("gm_secret"));
}

pub(crate) fn redact_histories_for_player(histories: &mut Vec<EntityHistoryEntry>) {
    histories.retain(|h| !h.visibility.eq_ignore_ascii_case("gm_secret"));
}

pub(crate) fn redact_knowledge_for_player(records: &mut Vec<crate::autonomy::KnowledgeRecordView>) {
    records.retain(|r| !r.claim.visibility.eq_ignore_ascii_case("gm_secret"));
    for rec in records.iter_mut() {
        rec.claim.truth_status = "unverified".to_string();
        rec.beliefs.retain(|b| !b.concealing);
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

        let resp = handle_request(
            engine,
            id,
            &req.method,
            req.params,
            None,
            true,
            ToolScope::Admin,
            "stdio",
        );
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
    handle_mcp_jsonrpc_message_with_scope(
        engine,
        raw,
        base_url,
        allow_local_file_import,
        ToolScope::Admin,
        "local",
    )
}

/// Handles a single MCP JSON-RPC request while enforcing the caller's `ToolScope`.
pub fn handle_mcp_jsonrpc_message_with_scope(
    engine: &CampaignEngine,
    raw: Value,
    base_url: Option<&str>,
    allow_local_file_import: bool,
    caller_scope: ToolScope,
    caller_label: &str,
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
        caller_scope,
        caller_label,
    );
    serde_json::to_value(resp).ok()
}

fn write_response(stdout: &mut io::Stdout, resp: &JsonRpcResponse) -> Result<()> {
    let serialized = serde_json::to_string(resp)?;
    writeln!(stdout, "{serialized}")?;
    stdout.flush()?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn handle_request(
    engine: &CampaignEngine,
    id: Value,
    method: &str,
    params: Value,
    base_url: Option<&str>,
    allow_local_file_import: bool,
    caller_scope: ToolScope,
    caller_label: &str,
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
        "tools/call" => handle_tool_call(
            engine,
            params,
            base_url,
            allow_local_file_import,
            caller_scope,
            caller_label,
        ),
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
    caller_scope: ToolScope,
    caller_label: &str,
) -> Result<Value> {
    let name = params
        .get("name")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow!("Missing tool name"))?;
    let mut args = params
        .get("arguments")
        .cloned()
        .unwrap_or_else(|| json!({}));

    let exec_result = match enforce_tool_scope(caller_scope, caller_label, name, &mut args) {
        Err(e) => Err(e),
        Ok(()) => match name {
            "search" => execute_chatgpt_search(engine, args, base_url),
            "fetch" => execute_chatgpt_fetch(engine, args, base_url),
            _ => execute_tool_with_policy(engine, name, args, allow_local_file_import),
        },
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
    let root_back = root_no_slash.replace('/', "\\");
    walk_path_like_strings(val, root_no_slash, &root_back);
}

/// Rewrites only values that ARE host paths under the campaign root (optionally behind a
/// `file://` scheme) down to clean campaign-relative paths. Prose that merely CONTAINS
/// the campaign root as a substring is left byte-for-byte untouched (L9): the previous
/// substring-replace mangled GM-authored narrative that happened to mention the campaign
/// directory. A value counts as a path only when, after an optional `file://` prefix, it
/// STARTS with the campaign root and the remainder begins at a path boundary
/// (end-of-string, `/`, or `\`) — so `D:\games\my-campaign\docs\lore\x.md` becomes
/// `docs/lore/x.md` while "we camped outside D:\games\my-campaign last night" survives.
fn walk_path_like_strings(v: &mut Value, root_fwd: &str, root_back: &str) {
    match v {
        Value::String(s) => {
            if let Some(rel) = strip_campaign_root_prefix(s, root_fwd, root_back) {
                *s = rel;
            }
        }
        Value::Array(arr) => {
            for item in arr {
                walk_path_like_strings(item, root_fwd, root_back);
            }
        }
        Value::Object(map) => {
            for (_, item) in map.iter_mut() {
                walk_path_like_strings(item, root_fwd, root_back);
            }
        }
        _ => {}
    }
}

fn strip_campaign_root_prefix(s: &str, root_fwd: &str, root_back: &str) -> Option<String> {
    let mut t = s.trim();
    // `file:///abs/path` and `file://D:\abs\path`: dropping the scheme leaves the
    // absolute path (the third slash in file:/// IS the path's leading slash).
    if let Some(rest) = t.strip_prefix("file://") {
        t = rest;
    }
    for root in [root_fwd, root_back] {
        if let Some(rest) = t.strip_prefix(root) {
            let at_boundary = rest.is_empty()
                || rest.starts_with('/')
                || rest.starts_with('\\')
                // URL-style suffixes glued onto the path (query / fragment / matrix).
                || rest.starts_with('?')
                || rest.starts_with('#')
                || rest.starts_with(';');
            if !at_boundary {
                continue;
            }
            let cleaned = rest.replace('\\', "/");
            let trimmed = cleaned.trim_start_matches('/');
            return Some(if trimmed.is_empty() {
                ".".to_string()
            } else {
                trimmed.to_string()
            });
        }
    }
    None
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

#[cfg(test)]
mod sanitize_tests {
    use super::*;
    use serde_json::json;

    fn sanitize(val: Value, root: &str) -> Value {
        let mut v = val;
        sanitize_http_response_value(&mut v, std::path::Path::new(root));
        v
    }

    #[test]
    fn path_like_values_are_rewritten_to_campaign_relative() {
        let root = "/home/gm/games/my-campaign";
        assert_eq!(
            sanitize(json!("/home/gm/games/my-campaign/docs/lore/x.md"), root),
            json!("docs/lore/x.md")
        );
        // Backslash-rooted Windows variant.
        assert_eq!(
            sanitize(
                json!("D:\\games\\my-campaign\\docs\\lore\\x.md"),
                "D:\\games\\my-campaign"
            ),
            json!("docs/lore/x.md")
        );
        // file:// scheme (single, double and triple slash forms).
        assert_eq!(
            sanitize(json!("file:///home/gm/games/my-campaign/docs/a.md"), root),
            json!("docs/a.md")
        );
        assert_eq!(
            sanitize(
                json!("file://D:\\games\\my-campaign\\docs\\a.md"),
                "D:\\games\\my-campaign"
            ),
            json!("docs/a.md")
        );
        // The root itself collapses to ".".
        assert_eq!(
            sanitize(json!("/home/gm/games/my-campaign"), root),
            json!(".")
        );
        assert_eq!(
            sanitize(json!("/home/gm/games/my-campaign/"), root),
            json!(".")
        );
        // URL suffixes glued onto a path still count as path-like.
        assert_eq!(
            sanitize(json!("/home/gm/games/my-campaign/docs/a.md?v=2"), root),
            json!("docs/a.md?v=2")
        );
    }

    #[test]
    fn prose_mentioning_the_root_is_left_untouched() {
        let root = "/home/gm/games/my-campaign";
        // L9 regression: substring matches inside prose must NOT be stripped.
        let prose = "The archive sits at /home/gm/games/my-campaign but the key was lost.";
        assert_eq!(sanitize(json!(prose), root), json!(prose));
        let prose2 = "we camped outside D:\\games\\my-campaign last night, hungry";
        assert_eq!(
            sanitize(json!(prose2), "D:\\games\\my-campaign"),
            json!(prose2)
        );
        // A sibling directory that merely shares the prefix is prose, not our root.
        let sibling = "/home/gm/games/my-campaign-2/docs/x.md";
        assert_eq!(sanitize(json!(sibling), root), json!(sibling));
    }

    #[test]
    fn sanitizer_walks_nested_structures() {
        let root = "/home/gm/games/my-campaign";
        let mut v = json!({
            "doc_path": "/home/gm/games/my-campaign/docs/characters/kai.md",
            "notes": "see /home/gm/games/my-campaign/docs for more",
            "related": [
                "/home/gm/games/my-campaign/docs/places/tavern.md",
                "plain lore text"
            ],
            "count": 7
        });
        sanitize_http_response_value(&mut v, std::path::Path::new(root));
        assert_eq!(v["doc_path"], json!("docs/characters/kai.md"));
        assert_eq!(
            v["notes"],
            json!("see /home/gm/games/my-campaign/docs for more")
        );
        assert_eq!(v["related"][0], json!("docs/places/tavern.md"));
        assert_eq!(v["related"][1], json!("plain lore text"));
        assert_eq!(v["count"], json!(7));
    }
}
