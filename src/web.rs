use crate::context::{render_scene_context_markdown, SceneContextRequest};
use crate::engine::CampaignEngine;
use crate::maintenance::diagnose_campaign;
use crate::mcp::{
    all_tool_definitions, enforce_tool_scope, execute_tool, execute_tool_with_policy,
    export_tool_schemas, handle_mcp_jsonrpc_message_with_scope, is_supported_protocol_version,
    ScopedToken, ToolScope, LATEST_PROTOCOL_VERSION, SUPPORTED_PROTOCOL_VERSIONS,
};
use crate::oauth::{constant_time_eq, OAuthStore};
use crate::search::{
    AttachmentSearchFilter, CharacterSearchFilter, EventSearchFilter, HistorySearchFilter,
    ItemSearchFilter, LoreSearchFilter, PlaceSearchFilter, RelationSearchFilter, TextSearchFilter,
};
use anyhow::{anyhow, bail, Context, Result};
use rand::Rng;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const INDEX_HTML: &str = include_str!("ui.html");

#[derive(Debug, Clone)]
pub struct ServerOptions {
    pub host: String,
    pub port: u16,
    /// Optional static Bearer token to protect `/mcp` and `/api/*` when exposed via HTTPS tunnel.
    pub bearer_token: Option<String>,
    /// Optional public origin URL (e.g. https://my-tunnel.trycloudflare.com) for OAuth metadata & ChatGPT `search`/`fetch` URLs.
    pub public_url: Option<String>,
    /// Enable built-in OAuth 2.1 + PKCE + Dynamic Client Registration for remote web-hosted MCP clients (ChatGPT/Claude/Antigravity).
    pub oauth_enabled: bool,
    /// Passphrase required on `/oauth/authorize` consent page (auto-generated if omitted while `oauth_enabled` is true).
    pub oauth_secret: Option<String>,
    /// Allow `import_attachment(source_path)` to read arbitrary local host files over HTTP (disabled by default for safety).
    pub allow_local_file_import: bool,
    /// Cross-origin browser origins allowed to call the API (CORS is deny-by-default;
    /// only origins listed here are echoed back in `Access-Control-Allow-Origin`).
    pub allowed_origins: Vec<String>,
    /// Explicit escape hatch for the non-loopback auth requirement: the operator accepts
    /// that anyone who can reach the bound address can read and rewrite the campaign.
    pub unsafe_allow_unauthenticated_bind: bool,
    /// Optional per-model / per-client scoped tokens (`label:scope:secret`, P3).
    pub scoped_tokens: Vec<ScopedToken>,
    /// Optional HMAC-SHA256 signing key for tamper-evident audit logs (P3).
    pub audit_key: Option<String>,
    /// Optional at-rest encryption key for `gm_secret` content in SQLite (P3).
    pub secret_key: Option<String>,
}

/// Authenticated caller identity & permission scope resolved per HTTP request.
#[derive(Debug, Clone)]
pub struct CallerIdentity {
    pub label: String,
    pub scope: ToolScope,
}

impl Default for CallerIdentity {
    fn default() -> Self {
        Self {
            label: "local".to_string(),
            scope: ToolScope::Admin,
        }
    }
}

/// True when `host` can only be reached from this machine (loopback IPs / `localhost`).
/// Wildcard binds (`0.0.0.0`, `::`), LAN and public addresses are NOT loopback.
fn is_loopback_bind_host(host: &str) -> bool {
    let h = host.trim();
    if h.eq_ignore_ascii_case("localhost") {
        return true;
    }
    let ip = h.trim_start_matches('[').trim_end_matches(']');
    match ip.parse::<std::net::IpAddr>() {
        Ok(addr) => addr.is_loopback(),
        Err(_) => false,
    }
}

/// Upper bound on simultaneously served HTTP connections (M7: bounded resources).
const MAX_ACTIVE_CONNECTIONS: usize = 64;

/// Decrements the active-connection counter when a handler thread finishes.
struct ConnCounterGuard(std::sync::Arc<std::sync::atomic::AtomicUsize>);
impl Drop for ConnCounterGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
    }
}

/// Starts the built-in Chronicle GM Studio Web GUI + REST / OpenAPI 3.1 + MCP Streamable HTTP server (with optional OAuth 2.1).
pub fn run_web_server(campaign_dir: &Path, opts: ServerOptions) -> Result<()> {
    // C1: refuse to expose the GM engine on a non-loopback address without authentication.
    // Browsers on the same LAN/VPN could otherwise read and rewrite the whole campaign.
    let has_auth = opts
        .bearer_token
        .as_deref()
        .map(|t| !t.trim().is_empty())
        .unwrap_or(false)
        || opts.oauth_enabled
        || !opts.scoped_tokens.is_empty();
    if !is_loopback_bind_host(&opts.host) && !has_auth && !opts.unsafe_allow_unauthenticated_bind {
        bail!(
            "Refusing to bind Chronicle on non-loopback address '{}' without authentication.\n\
             Anyone who can reach this address would be able to read and rewrite your campaign.\n\
             - pass --token <secret> (static Bearer auth), or\n\
             - pass --oauth (OAuth 2.1 + PKCE + GM passphrase), or\n\
             - pass --unsafe-expose to explicitly accept the risk.",
            opts.host
        );
    }
    // L3: a friendly, actionable error beats serving a GUI against an empty database.
    let engine = CampaignEngine::open_initialized(campaign_dir)?;
    if let Some(ref ak) = opts.audit_key {
        if !ak.trim().is_empty() {
            engine.db().set_audit_key(Some(ak.as_bytes().to_vec()));
        }
    }
    if let Some(ref sk) = opts.secret_key {
        if !sk.trim().is_empty() {
            engine.db().set_secret_key(Some(sk.as_bytes().to_vec()));
        }
    }
    if engine.db().has_audit_key() {
        println!("  Audit Signing  : HMAC-SHA256 enabled");
    }
    if engine.db().has_secret_key() {
        println!("  Secret Crypto  : at-rest GM secret encryption enabled");
    }
    if !opts.scoped_tokens.is_empty() {
        let summary: Vec<String> = opts
            .scoped_tokens
            .iter()
            .map(|t| format!("{} ({})", t.label, t.scope))
            .collect();
        println!("  Scoped Clients : {}", summary.join(", "));
    }
    // Ensure docs exist on boot if campaign is already initialized
    if engine.db().is_initialized()? {
        let _ = engine.compile_docs();
    }
    let addr = format!("{}:{}", opts.host, opts.port);
    let listener = TcpListener::bind(&addr)
        .with_context(|| format!("Failed to bind Chronicle GM Studio on http://{addr}"))?;

    let public_base = opts
        .public_url
        .clone()
        .unwrap_or_else(|| format!("http://{addr}"));

    let oauth_store: Option<Arc<Mutex<OAuthStore>>> = if opts.oauth_enabled {
        let secret = opts
            .oauth_secret
            .clone()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| OAuthStore::generate_random_secret("gm-"));
        println!("Chronicle GM Studio & Hosted MCP Server running at: http://{addr}");
        println!("  Campaign       : {}", campaign_dir.display());
        println!("  Web GM Studio  : http://{addr}/");
        println!(
            "  MCP Streamable : {}/mcp",
            public_base.trim_end_matches('/')
        );
        println!(
            "  OAuth 2.1 Meta : {}/.well-known/oauth-protected-resource",
            public_base.trim_end_matches('/')
        );
        println!("  OpenAPI 3.1    : http://{addr}/api/openapi.json");
        // Secrets go to stderr so piped/redirected stdout (logs, scripts) never captures them (L4).
        eprintln!("  OAuth Secret   : {secret}  (enter on /oauth/authorize consent screen)");
        if opts.bearer_token.is_some() {
            println!("  Static Bearer  : enabled (also accepted alongside OAuth tokens)");
        }
        println!("Press Ctrl+C to stop.");
        Some(Arc::new(Mutex::new(OAuthStore::with_persistence(
            secret,
            campaign_dir.join(".oauth_state.db"),
        ))))
    } else {
        println!("Chronicle GM Studio & MCP Server running at: http://{addr}");
        println!("  Campaign       : {}", campaign_dir.display());
        println!("  Web GM Studio  : http://{addr}/");
        println!(
            "  MCP Streamable : http://{addr}/mcp  (ChatGPT Web/Desktop, Antigravity & Codex CLI)"
        );
        println!("  REST API       : http://{addr}/api/status");
        println!("  OpenAPI 3.1    : http://{addr}/api/openapi.json");
        if opts.bearer_token.is_some() {
            println!("  Auth           : Static Bearer token enabled");
        }
        println!("Press Ctrl+C to stop.");
        None
    };

    let shared = Arc::new(Mutex::new(engine));
    let root_path = campaign_dir.to_path_buf();
    let bearer = Arc::new(opts.bearer_token);
    let explicit_public = Arc::new(opts.public_url);
    let fallback_base = Arc::new(public_base);
    let allow_local_file_import = opts.allow_local_file_import;
    let allowed_origins = Arc::new(opts.allowed_origins.clone());
    let scoped_tokens = Arc::new(opts.scoped_tokens.clone());
    let active_conns = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    if allowed_origins.is_empty() {
        println!(
            "  CORS          : deny-by-default (pass --cors-origin <origin> to allow browser origins)"
        );
    } else {
        println!("  CORS          : {}", allowed_origins.join(", "));
    }
    if !allow_local_file_import {
        println!("  HTTP File Guard: import_attachment(source_path) disabled over HTTP (use inline text/base64 or --allow-local-file-import)");
    }

    // Best-effort IPv6 loopback listener when bound to 127.0.0.1 / localhost so reverse proxies
    // like `cloudflared` configured with `http://localhost:<port>` work even if `localhost`
    // resolves to IPv6 `::1` first (common on Linux / Google Colab).
    if opts.host == "127.0.0.1" || opts.host.eq_ignore_ascii_case("localhost") {
        let ipv6_addr = format!("[::1]:{}", opts.port);
        if let Ok(v6_listener) = TcpListener::bind(&ipv6_addr) {
            let eng6 = Arc::clone(&shared);
            let root6 = root_path.clone();
            let tok6 = Arc::clone(&bearer);
            let pub6 = Arc::clone(&explicit_public);
            let fb6 = Arc::clone(&fallback_base);
            let oa6 = oauth_store.clone();
            let cors6 = Arc::clone(&allowed_origins);
            let sc6 = Arc::clone(&scoped_tokens);
            let act6 = Arc::clone(&active_conns);
            std::thread::spawn(move || {
                for stream_res in v6_listener.incoming() {
                    let stream = match stream_res {
                        Ok(s) => s,
                        Err(_) => continue,
                    };
                    if act6.load(std::sync::atomic::Ordering::Relaxed) >= MAX_ACTIVE_CONNECTIONS {
                        let _ = write_service_unavailable(&stream);
                        continue;
                    }
                    act6.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let eng = Arc::clone(&eng6);
                    let root = root6.clone();
                    let tok = Arc::clone(&tok6);
                    let pub_opt = Arc::clone(&pub6);
                    let fb_base = Arc::clone(&fb6);
                    let oa = oa6.clone();
                    let cors = Arc::clone(&cors6);
                    let sc = Arc::clone(&sc6);
                    let guard = ConnCounterGuard(Arc::clone(&act6));
                    std::thread::spawn(move || {
                        let _guard = guard;
                        if let Err(e) = handle_connection(
                            stream,
                            eng,
                            &root,
                            tok.as_deref(),
                            &sc,
                            pub_opt.as_deref(),
                            fb_base.as_str(),
                            oa,
                            allow_local_file_import,
                            &cors,
                        ) {
                            eprintln!("[chronicle-ui] request error: {e}");
                        }
                    });
                }
            });
        }
    }

    for stream_res in listener.incoming() {
        let stream = match stream_res {
            Ok(s) => s,
            Err(e) => {
                eprintln!("[chronicle-ui] accept error: {e}");
                continue;
            }
        };
        if active_conns.load(std::sync::atomic::Ordering::Relaxed) >= MAX_ACTIVE_CONNECTIONS {
            let _ = write_service_unavailable(&stream);
            continue;
        }
        active_conns.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let guard = ConnCounterGuard(Arc::clone(&active_conns));
        let eng = Arc::clone(&shared);
        let root = root_path.clone();
        let tok = Arc::clone(&bearer);
        let pub_opt = Arc::clone(&explicit_public);
        let fb_base = Arc::clone(&fallback_base);
        let oa = oauth_store.clone();
        let cors = Arc::clone(&allowed_origins);
        let sc = Arc::clone(&scoped_tokens);
        let _ = std::thread::Builder::new()
            .name("chronicle-http".to_string())
            .stack_size(8 * 1024 * 1024)
            .spawn(move || {
                let _guard = guard;
                if let Err(e) = handle_connection(
                    stream,
                    eng,
                    &root,
                    tok.as_deref(),
                    &sc,
                    pub_opt.as_deref(),
                    fb_base.as_str(),
                    oa,
                    allow_local_file_import,
                    &cors,
                ) {
                    eprintln!("[chronicle-ui] request error: {e}");
                }
            });
    }

    Ok(())
}

/// Minimal 503 response used when the connection cap is reached.
fn write_service_unavailable(mut stream: &TcpStream) -> Result<()> {
    stream.write_all(
        b"HTTP/1.1 503 Service Unavailable\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: 13\r\nRetry-After: 5\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\nOverloaded!\r\n",
    )?;
    stream.flush()?;
    Ok(())
}

struct HttpRequest {
    method: String,
    path: String,
    query: BTreeMap<String, String>,
    headers: BTreeMap<String, String>,
    body: Vec<u8>,
}

struct HttpOutcome {
    status: u16,
    status_text: &'static str,
    content_type: String,
    body: Vec<u8>,
    extra_headers: Vec<(String, String)>,
}

fn infer_request_origin(
    req: &HttpRequest,
    explicit_public_url: Option<&str>,
    fallback_base: &str,
) -> String {
    if let Some(p) = explicit_public_url {
        if !p.trim().is_empty() {
            return p.trim_end_matches('/').to_string();
        }
    }
    if let Some(host) = req.headers.get("host") {
        let proto = req
            .headers
            .get("x-forwarded-proto")
            .map(|s| s.split(',').next().unwrap_or("https").trim())
            .unwrap_or_else(|| {
                if host.starts_with("127.0.0.1") || host.starts_with("localhost") {
                    "http"
                } else {
                    "https"
                }
            });
        return format!("{proto}://{host}");
    }
    fallback_base.trim_end_matches('/').to_string()
}

fn is_mcp_path(path: &str) -> bool {
    path == "/mcp" || path == "/mcp/"
}

fn handle_oauth_endpoint(
    req: &HttpRequest,
    origin: &str,
    bearer_token: Option<&str>,
    oauth: Option<&Arc<Mutex<OAuthStore>>>,
) -> Option<HttpOutcome> {
    let path = req.path.as_str();
    if (req.method == "GET" || req.method == "HEAD") && path == "/health" {
        let body = if req.method == "HEAD" {
            vec![]
        } else {
            json!({ "status": "ok", "oauth_enabled": oauth.is_some() })
                .to_string()
                .into_bytes()
        };
        return Some(HttpOutcome {
            status: 200,
            status_text: "OK",
            content_type: "application/json; charset=utf-8".to_string(),
            body,
            extra_headers: vec![],
        });
    }

    if req.method == "POST" && path == "/oauth/ui-login" {
        if let Some(store_arc) = oauth {
            let mut store = store_arc.lock().ok()?;
            let r = store.handle_ui_login(&req.body, bearer_token);
            return Some(HttpOutcome {
                status: r.status,
                status_text: r.status_text,
                content_type: r.content_type,
                body: r.body,
                extra_headers: r.extra_headers,
            });
        }
        if let Some(expected) = bearer_token {
            let provided = serde_json::from_slice::<Value>(&req.body)
                .ok()
                .and_then(|v| {
                    v.get("passphrase")
                        .or_else(|| v.get("token"))
                        .and_then(|s| s.as_str())
                        .map(|s| s.trim().to_string())
                })
                .unwrap_or_default();
            if constant_time_eq(provided.as_bytes(), expected.as_bytes()) {
                return Some(HttpOutcome {
                    status: 200,
                    status_text: "OK",
                    content_type: "application/json; charset=utf-8".to_string(),
                    body: json!({
                        "access_token": expected,
                        "token_type": "Bearer",
                        "expires_in": 86400
                    })
                    .to_string()
                    .into_bytes(),
                    extra_headers: vec![],
                });
            }
            return Some(HttpOutcome {
                status: 403,
                status_text: "Forbidden",
                content_type: "application/json; charset=utf-8".to_string(),
                body: json!({ "error": "Invalid Bearer token." })
                    .to_string()
                    .into_bytes(),
                extra_headers: vec![],
            });
        }
        return Some(HttpOutcome {
            status: 200,
            status_text: "OK",
            content_type: "application/json; charset=utf-8".to_string(),
            body: json!({ "access_token": "", "token_type": "None" })
                .to_string()
                .into_bytes(),
            extra_headers: vec![],
        });
    }

    let store_arc = oauth?;
    if req.method == "GET"
        && (path == "/.well-known/oauth-protected-resource"
            || path == "/.well-known/oauth-protected-resource/mcp"
            || path == "/.well-known/oauth-protected-resource/mcp/"
            || path == "/mcp/.well-known/oauth-protected-resource")
    {
        let meta = OAuthStore::protected_resource_metadata(origin);
        return Some(HttpOutcome {
            status: 200,
            status_text: "OK",
            content_type: "application/json; charset=utf-8".to_string(),
            body: serde_json::to_vec(&meta).unwrap_or_default(),
            extra_headers: vec![],
        });
    }
    if req.method == "GET"
        && (path == "/.well-known/oauth-authorization-server"
            || path == "/.well-known/oauth-authorization-server/mcp"
            || path == "/mcp/.well-known/oauth-authorization-server"
            || path == "/.well-known/openid-configuration"
            || path == "/.well-known/openid-configuration/mcp"
            || path == "/mcp/.well-known/openid-configuration")
    {
        let meta = OAuthStore::authorization_server_metadata(origin);
        return Some(HttpOutcome {
            status: 200,
            status_text: "OK",
            content_type: "application/json; charset=utf-8".to_string(),
            body: serde_json::to_vec(&meta).unwrap_or_default(),
            extra_headers: vec![],
        });
    }
    if req.method == "POST" && path == "/oauth/register" {
        let mut store = store_arc.lock().ok()?;
        let r = store.handle_register(&req.body);
        return Some(HttpOutcome {
            status: r.status,
            status_text: r.status_text,
            content_type: r.content_type,
            body: r.body,
            extra_headers: r.extra_headers,
        });
    }
    if req.method == "GET" && path == "/oauth/authorize" {
        let store = store_arc.lock().ok()?;
        let r = store.handle_authorize_get(&req.query);
        return Some(HttpOutcome {
            status: r.status,
            status_text: r.status_text,
            content_type: r.content_type,
            body: r.body,
            extra_headers: r.extra_headers,
        });
    }
    if req.method == "POST" && path == "/oauth/authorize" {
        let mut store = store_arc.lock().ok()?;
        let r = store.handle_authorize_post(&req.body);
        return Some(HttpOutcome {
            status: r.status,
            status_text: r.status_text,
            content_type: r.content_type,
            body: r.body,
            extra_headers: r.extra_headers,
        });
    }
    if req.method == "POST" && path == "/oauth/token" {
        let mut store = store_arc.lock().ok()?;
        let r = store.handle_token(&req.headers, &req.body);
        return Some(HttpOutcome {
            status: r.status,
            status_text: r.status_text,
            content_type: r.content_type,
            body: r.body,
            extra_headers: r.extra_headers,
        });
    }
    None
}

/// Extracts the raw token from an `Authorization` header value, accepting the `Bearer`
/// scheme case-insensitively (L6: `BEARER x`, `Bearer x`, `bearer x` are all valid per RFC 9110).
fn extract_bearer_token(auth_header: &str) -> Option<&str> {
    let trimmed = auth_header.trim();
    let (scheme, rest) = trimmed.split_once(char::is_whitespace)?;
    if !scheme.eq_ignore_ascii_case("bearer") {
        return None;
    }
    let token = rest.trim();
    if token.is_empty() {
        None
    } else {
        Some(token)
    }
}

fn validate_bearer_identity(
    provided: &str,
    bearer_token: Option<&str>,
    scoped_tokens: &[ScopedToken],
    oauth: Option<&Arc<Mutex<OAuthStore>>>,
) -> Option<CallerIdentity> {
    if provided.is_empty() {
        return None;
    }
    if let Some(expected) = bearer_token {
        // L6: constant-time comparison so byte-by-byte timing cannot leak the token.
        if constant_time_eq(provided.as_bytes(), expected.as_bytes()) {
            return Some(CallerIdentity {
                label: "static-admin".to_string(),
                scope: ToolScope::Admin,
            });
        }
    }
    for st in scoped_tokens {
        if constant_time_eq(provided.as_bytes(), st.secret.as_bytes()) {
            return Some(CallerIdentity {
                label: st.label.clone(),
                scope: st.scope,
            });
        }
    }
    if let Some(store_arc) = oauth {
        let mut store = store_arc.lock().unwrap_or_else(|p| p.into_inner());
        if let Some((client_id, scope)) = store.validate_access_token(provided) {
            return Some(CallerIdentity {
                label: format!("oauth:{client_id}"),
                scope,
            });
        }
    }
    None
}

fn check_authorization(
    req: &HttpRequest,
    origin: &str,
    bearer_token: Option<&str>,
    scoped_tokens: &[ScopedToken],
    oauth: Option<&Arc<Mutex<OAuthStore>>>,
) -> std::result::Result<CallerIdentity, HttpOutcome> {
    if bearer_token.is_none() && oauth.is_none() && scoped_tokens.is_empty() {
        return Ok(CallerIdentity::default());
    }
    let protected = is_mcp_path(&req.path) || req.path.starts_with("/api/");
    if !protected {
        return Ok(CallerIdentity::default());
    }
    let provided = req
        .headers
        .get("authorization")
        .and_then(|s| extract_bearer_token(s))
        .unwrap_or("");

    if let Some(identity) = validate_bearer_identity(provided, bearer_token, scoped_tokens, oauth) {
        return Ok(identity);
    }

    let www_auth = if oauth.is_some() {
        format!(
            "Bearer realm=\"chronicle-mcp\", resource_metadata=\"{}/.well-known/oauth-protected-resource\"",
            origin.trim_end_matches('/')
        )
    } else {
        "Bearer realm=\"chronicle-mcp\"".to_string()
    };

    Err(HttpOutcome {
        status: 401,
        status_text: "Unauthorized",
        content_type: "application/json; charset=utf-8".to_string(),
        body: json!({ "error": "Unauthorized: missing or invalid Bearer / OAuth access token" })
            .to_string()
            .into_bytes(),
        extra_headers: vec![("WWW-Authenticate".to_string(), www_auth)],
    })
}

/// CORS is deny-by-default: only origins explicitly listed via `--cors-origin` (or
/// `CHRONICLE_CORS_ORIGINS`) are echoed back in `Access-Control-Allow-Origin`. Without an
/// allowlist no cross-origin browser page can read API responses, which closes the
/// drive-by attack surface of unauthenticated local deployments. Non-browser MCP
/// clients (Codex CLI, ChatGPT connectors, scripts) are unaffected by CORS at all.
fn cors_origin_allowed(req: &HttpRequest, allowed: &[String]) -> Option<String> {
    let origin = req.headers.get("origin")?.trim().to_string();
    if origin.is_empty() || allowed.is_empty() {
        return None;
    }
    let origin_norm = origin.trim_end_matches('/').to_ascii_lowercase();
    let wildcard = allowed.iter().any(|a| a.trim() == "*");
    let exact = allowed
        .iter()
        .any(|a| a.trim().trim_end_matches('/').to_ascii_lowercase() == origin_norm);
    if wildcard || exact {
        Some(origin)
    } else {
        None
    }
}

/// Public OAuth 2.1 discovery / registration / token endpoints that remote MCP connectors
/// (including browser-hosted model platforms and MCP Inspector) must be able to read cross-origin.
fn is_public_oauth_cors_path(path: &str) -> bool {
    path.starts_with("/.well-known/")
        || matches!(
            path,
            "/oauth/register"
                | "/oauth/token"
                | "/mcp/.well-known/oauth-authorization-server"
                | "/mcp/.well-known/openid-configuration"
                | "/mcp/.well-known/oauth-protected-resource"
        )
}

/// Computes the `Access-Control-Allow-Origin` value for a request:
/// 1. Explicit `--cors-origin` matches are always honored.
/// 2. Public OAuth 2.1 metadata/DCR/token endpoints and Bearer/OAuth-protected `/mcp` endpoints
///    (when authentication is enabled — never unauthenticated localhost) echo the caller's
///    `Origin` (or `*`) so browser-hosted model platforms and MCP connectors work out of the box.
/// 3. Unauthenticated localhost and `/api/*` remain deny-by-default (C1 drive-by protection).
fn effective_cors_origin(
    req: &HttpRequest,
    allowed_origins: &[String],
    auth_enabled: bool,
) -> Option<String> {
    if let Some(explicit) = cors_origin_allowed(req, allowed_origins) {
        return Some(explicit);
    }
    if is_public_oauth_cors_path(&req.path) || (auth_enabled && is_mcp_path(&req.path)) {
        if let Some(origin) = req
            .headers
            .get("origin")
            .map(|s| s.trim())
            .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("null"))
        {
            return Some(origin.to_string());
        }
        return Some("*".to_string());
    }
    None
}

/// Extracts the authority (`host[:port]`) of an absolute URI such as an `Origin` value.
fn uri_authority(uri: &str) -> Option<String> {
    let rest = uri.trim().split_once("://")?.1;
    let auth = rest.split(['/', '?', '#']).next().unwrap_or("");
    if auth.is_empty() {
        None
    } else {
        Some(auth.to_ascii_lowercase())
    }
}

/// C1 (CSRF): rejects browser-initiated cross-site state-changing requests. Two independent
/// signals are honored, either of which blocks the request:
/// 1. `Sec-Fetch-Site` (Fetch Metadata, sent by all modern browsers) not in
///    {`same-origin`, `same-site`, `none`} — i.e. the request originated from another page.
/// 2. An `Origin` header whose authority matches neither the request `Host`, the effective
///    public origin (explicit `--public-url` / inferred), nor the `--cors-origin` allowlist.
///
/// Non-browser MCP clients (Codex CLI, ChatGPT connectors, curl) send neither header and
/// are unaffected. GET/HEAD navigations (e.g. the OAuth consent screen linked from remote
/// clients) are intentionally not guarded; cross-origin reads are already blocked by
/// deny-by-default CORS.
fn cross_site_blocked(
    req: &HttpRequest,
    allowed_origins: &[String],
    expected_origins: &[&str],
) -> bool {
    if !matches!(req.method.as_str(), "POST" | "PUT" | "PATCH" | "DELETE") {
        return false;
    }
    let mut origin_explicitly_accepted = false;
    if let Some(origin_hdr) = req.headers.get("origin") {
        let o = origin_hdr.trim();
        // `null` origins come from sandboxed iframes / data: pages — treat as cross-site.
        if o.is_empty() || o.eq_ignore_ascii_case("null") {
            return true;
        }
        let Some(origin_auth) = uri_authority(o) else {
            return true;
        };
        let mut accepted = false;
        if let Some(host) = req.headers.get("host") {
            if origin_auth == host.trim().to_ascii_lowercase() {
                accepted = true;
            }
        }
        if !accepted {
            for exp in expected_origins {
                if uri_authority(exp).as_deref() == Some(origin_auth.as_str()) {
                    accepted = true;
                    break;
                }
            }
        }
        if !accepted {
            for allowed in allowed_origins {
                if allowed.trim() == "*" {
                    accepted = true;
                    break;
                }
                if uri_authority(allowed).as_deref() == Some(origin_auth.as_str()) {
                    accepted = true;
                    break;
                }
            }
        }
        if !accepted {
            return true;
        }
        origin_explicitly_accepted = true;
    }
    if !origin_explicitly_accepted {
        if let Some(sfs) = req.headers.get("sec-fetch-site") {
            let v = sfs.trim().to_ascii_lowercase();
            if !matches!(v.as_str(), "same-origin" | "same-site" | "none") {
                return true;
            }
        }
    }
    false
}

fn cross_site_guard_outcome() -> HttpOutcome {
    HttpOutcome {
        status: 403,
        status_text: "Forbidden",
        content_type: "application/json; charset=utf-8".to_string(),
        body: json!({ "error": "Cross-site request rejected (CSRF protection). The Chronicle API only accepts same-origin browser requests; remote clients must authenticate with a Bearer/OAuth token." })
            .to_string()
            .into_bytes(),
        extra_headers: vec![],
    }
}

/// Standard security headers attached to every response (L7) plus optional CORS and
/// per-content-type hardening: `sandbox` CSP for stored attachment bytes so saved
/// HTML/SVG can never execute in the app origin, and a locked-down CSP for served HTML.
fn security_headers(
    cors: Option<&str>,
    is_html: bool,
    is_attachment_file: bool,
    is_oauth_authorize: bool,
) -> Vec<(String, String)> {
    let mut h = vec![
        ("X-Content-Type-Options".to_string(), "nosniff".to_string()),
        (
            "Referrer-Policy".to_string(),
            "strict-origin-when-cross-origin".to_string(),
        ),
    ];
    if let Some(origin) = cors {
        h.push((
            "Access-Control-Allow-Origin".to_string(),
            origin.to_string(),
        ));
        h.push(("Vary".to_string(), "Origin".to_string()));
        h.push((
            "Access-Control-Allow-Methods".to_string(),
            "GET, POST, DELETE, OPTIONS".to_string(),
        ));
        h.push((
            "Access-Control-Allow-Headers".to_string(),
            "Content-Type, Authorization, Accept, Mcp-Session-Id, MCP-Protocol-Version, Last-Event-ID"
                .to_string(),
        ));
        h.push((
            "Access-Control-Expose-Headers".to_string(),
            "Mcp-Session-Id, MCP-Protocol-Version".to_string(),
        ));
    }
    if is_attachment_file {
        h.push(("Content-Security-Policy".to_string(), "sandbox".to_string()));
    } else if is_html {
        // Chromium enforces `form-action 'self'` across 302 redirects returned by a form POST,
        // which breaks OAuth 2.1 callback redirects back to https://chatgpt.com / https://claude.ai.
        let csp = if is_oauth_authorize {
            "default-src 'self'; img-src 'self' data: blob:; style-src 'self' 'unsafe-inline'; \
             script-src 'self' 'unsafe-inline'; connect-src 'self'; font-src 'self' data:; \
             object-src 'none'; base-uri 'self'; frame-ancestors 'none'"
        } else {
            "default-src 'self'; img-src 'self' data: blob:; style-src 'self' 'unsafe-inline'; \
             script-src 'self' 'unsafe-inline'; connect-src 'self'; font-src 'self' data:; \
             object-src 'none'; base-uri 'self'; form-action 'self'; frame-ancestors 'self'"
        };
        h.push(("Content-Security-Policy".to_string(), csp.to_string()));
    }
    h
}

/// Sends an `HttpOutcome` with security/CORS/attachment-disposition headers applied.
fn send_outcome(
    stream: &mut TcpStream,
    req: &HttpRequest,
    outcome: HttpOutcome,
    cors: Option<&str>,
) -> Result<()> {
    let is_html = outcome.content_type.starts_with("text/html");
    let is_attachment_file = req.method == "GET"
        && req.path.starts_with("/api/attachments/")
        && req.path.ends_with("/file");
    let mut headers = outcome.extra_headers;
    if is_attachment_file {
        // Images render inline (the GM Studio previews them); every other stored file is
        // forced to download so an uploaded HTML/SVG/PDF can never execute in the app origin.
        let dispo = if outcome.content_type.starts_with("image/") {
            "inline".to_string()
        } else {
            let raw_id = req
                .path
                .trim_start_matches("/api/attachments/")
                .trim_end_matches("/file");
            let safe_name: String = raw_id
                .chars()
                .map(|c| {
                    if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                        c
                    } else {
                        '_'
                    }
                })
                .collect();
            format!("attachment; filename=\"{safe_name}\"")
        };
        headers.push(("Content-Disposition".to_string(), dispo));
    }
    let is_oauth_authorize = req.path == "/oauth/authorize";
    // M-6: never allow proxies/intermediaries to cache API, MCP, or OAuth responses (may carry GM secrets).
    let is_sensitive_path =
        req.path.starts_with("/api/") || is_mcp_path(&req.path) || req.path.starts_with("/oauth/");
    if is_sensitive_path
        && !headers
            .iter()
            .any(|(k, _)| k.eq_ignore_ascii_case("cache-control"))
    {
        headers.push(("Cache-Control".to_string(), "no-store".to_string()));
    }
    headers.extend(security_headers(
        cors,
        is_html,
        is_attachment_file,
        is_oauth_authorize,
    ));
    send_response(
        stream,
        outcome.status,
        outcome.status_text,
        &outcome.content_type,
        &outcome.body,
        &headers,
    )
}

#[allow(clippy::too_many_arguments)]
fn handle_connection(
    mut stream: TcpStream,
    engine_mutex: Arc<Mutex<CampaignEngine>>,
    campaign_dir: &Path,
    bearer_token: Option<&str>,
    scoped_tokens: &[ScopedToken],
    explicit_public_url: Option<&str>,
    fallback_base: &str,
    oauth: Option<Arc<Mutex<OAuthStore>>>,
    allow_local_file_import: bool,
    allowed_origins: &[String],
) -> Result<()> {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(30)));
    let req = match read_http_request(&mut stream) {
        Ok(Some(r)) => r,
        Ok(None) => return Ok(()),
        Err(e) => {
            let msg = format!("Bad Request: {e}");
            let body = json!({ "error": msg }).to_string().into_bytes();
            let _ = send_response(
                &mut stream,
                400,
                "Bad Request",
                "application/json; charset=utf-8",
                &body,
                &security_headers(None, false, false, false),
            );
            return Err(e);
        }
    };

    let auth_enabled = bearer_token.is_some() || oauth.is_some() || !scoped_tokens.is_empty();
    let cors = effective_cors_origin(&req, allowed_origins, auth_enabled);

    // Handle CORS preflight: allowed origins (including OAuth 2.1 & authenticated /mcp) get 204;
    // unauthenticated /api/* without --cors-origin is refused (C1 drive-by protection).
    if req.method == "OPTIONS" {
        let (status, text) = if cors.is_some() {
            (204, "No Content")
        } else {
            (403, "Forbidden")
        };
        log_http_request(&req.method, &req.path, status, 0);
        let headers = security_headers(cors.as_deref(), false, false, false);
        return send_response(
            &mut stream,
            status,
            text,
            "text/plain; charset=utf-8",
            b"",
            &headers,
        );
    }

    let origin = infer_request_origin(&req, explicit_public_url, fallback_base);

    let is_protected = is_mcp_path(&req.path) || req.path.starts_with("/api/");
    // OAuth 2.1 endpoints do not rely on ambient cookies:
    // - /oauth/register (RFC 7591 DCR) and /oauth/token (PKCE S256) are cross-origin connector endpoints.
    // - /oauth/authorize requires the explicit GM passphrase + PKCE S256 + brute-force lockout, and
    //   browsers/webviews opened via cross-site OAuth redirects frequently send Origin: null or
    //   Sec-Fetch-Site: cross-site on the consent form POST.
    let is_oauth_endpoint = req.method == "POST"
        && matches!(
            req.path.as_str(),
            "/oauth/register" | "/oauth/token" | "/oauth/authorize"
        );
    let provided_bearer = req
        .headers
        .get("authorization")
        .and_then(|s| extract_bearer_token(s))
        .unwrap_or("");
    let has_valid_bearer = auth_enabled
        && validate_bearer_identity(provided_bearer, bearer_token, scoped_tokens, oauth.as_ref())
            .is_some();

    // When auth is enabled on /mcp or /api/*, run authorization before CSRF so:
    // 1. Remote MCP connectors with a valid Bearer/OAuth/Scoped token are never rejected as CSRF.
    // 2. Unauthenticated initial probes to /mcp receive 401 + WWW-Authenticate (RFC 9728 OAuth
    //    discovery) instead of a 403 CSRF error that prevents OAuth from starting.
    if auth_enabled && is_protected && !has_valid_bearer {
        if let Err(unauth) =
            check_authorization(&req, &origin, bearer_token, scoped_tokens, oauth.as_ref())
        {
            log_http_outcome(&req, &unauth);
            return send_outcome(&mut stream, &req, unauth, cors.as_deref());
        }
    }

    // C1 (CSRF): reject unauthenticated browser cross-site POST/PUT/PATCH/DELETE before any handler runs.
    // OAuth 2.1 endpoints (passphrase/PKCE-guarded) and explicitly Bearer-authenticated requests
    // are not ambient-credential CSRF vectors.
    if !is_oauth_endpoint
        && !has_valid_bearer
        && cross_site_blocked(&req, allowed_origins, &[origin.as_str(), fallback_base])
    {
        let outcome = cross_site_guard_outcome();
        log_http_outcome(&req, &outcome);
        return send_outcome(&mut stream, &req, outcome, cors.as_deref());
    }

    // OAuth 2.1 discovery, dynamic client registration, consent & token endpoints (+ /health & /oauth/ui-login)
    if let Some(outcome) = handle_oauth_endpoint(&req, &origin, bearer_token, oauth.as_ref()) {
        log_http_outcome(&req, &outcome);
        return send_outcome(&mut stream, &req, outcome, cors.as_deref());
    }

    // Enforce Bearer / Scoped Token / OAuth access token on /mcp and /api/*
    let caller =
        match check_authorization(&req, &origin, bearer_token, scoped_tokens, oauth.as_ref()) {
            Ok(c) => c,
            Err(unauth) => {
                log_http_outcome(&req, &unauth);
                return send_outcome(&mut stream, &req, unauth, cors.as_deref());
            }
        };

    let outcome = route_http_full(
        &req,
        &engine_mutex,
        campaign_dir,
        &origin,
        allow_local_file_import,
        &caller,
    );
    log_http_outcome(&req, &outcome);
    send_outcome(&mut stream, &req, outcome, cors.as_deref())
}

fn log_http_request(method: &str, path: &str, status: u16, bytes: usize) {
    println!("[chronicle-http] {method} {path} -> {status} ({bytes}B)");
    let _ = std::io::stdout().flush();
}

/// Logs an HTTP response with concise, secret-free diagnostics for OAuth redirects, MCP methods,
/// and any 4xx/5xx error responses so connector handshakes can be diagnosed immediately.
fn log_http_outcome(req: &HttpRequest, outcome: &HttpOutcome) {
    let mut detail = String::new();
    if is_mcp_path(&req.path) && req.method == "POST" {
        if let Ok(v) = serde_json::from_slice::<Value>(&req.body) {
            if let Some(m) = v.get("method").and_then(|x| x.as_str()) {
                if m == "tools/call" {
                    let tool = v
                        .get("params")
                        .and_then(|p| p.get("name"))
                        .and_then(|n| n.as_str())
                        .unwrap_or("?");
                    detail = format!(" [tools/call: {tool}]");
                } else if m == "initialize" {
                    let req_pv = v
                        .get("params")
                        .and_then(|p| p.get("protocolVersion"))
                        .and_then(|s| s.as_str())
                        .unwrap_or("-");
                    let hdr_pv = req
                        .headers
                        .get("mcp-protocol-version")
                        .map(|s| s.as_str())
                        .unwrap_or("-");
                    detail = format!(" [initialize pv={req_pv} hdr={hdr_pv}]");
                } else {
                    detail = format!(" [{m}]");
                }
            } else if v.is_array() {
                detail = format!(" [batch: {}]", v.as_array().map(|a| a.len()).unwrap_or(0));
            }
        }
    } else if req.path == "/oauth/authorize" && outcome.status == 302 {
        if let Some((_, loc)) = outcome
            .extra_headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("location"))
        {
            if let Some(host) = uri_authority(loc) {
                detail = format!(" [redirect->{host}]");
            }
        }
    }

    let mut suffix = String::new();
    if outcome.status >= 400 {
        if let Ok(v) = serde_json::from_slice::<Value>(&outcome.body) {
            let err_str = v
                .get("error_description")
                .and_then(|x| x.as_str())
                .or_else(|| {
                    v.get("error").and_then(|e| {
                        e.get("message")
                            .and_then(|x| x.as_str())
                            .or_else(|| e.as_str())
                    })
                });
            if let Some(msg) = err_str {
                let short: String = msg.chars().take(160).collect();
                suffix = format!(" | {short}");
            }
        }
    }

    println!(
        "[chronicle-http] {} {}{} -> {} ({}B){}",
        req.method,
        req.path,
        detail,
        outcome.status,
        outcome.body.len(),
        suffix
    );
    let _ = std::io::stdout().flush();
}

/// Public in-process HTTP router with OAuth 2.1 + headers support for deterministic testing.
pub fn dispatch_http_with_oauth(
    engine: &CampaignEngine,
    oauth: &Arc<Mutex<OAuthStore>>,
    public_origin: &str,
    method: &str,
    target: &str,
    headers: BTreeMap<String, String>,
    body: &[u8],
) -> (u16, String, Vec<(String, String)>, Vec<u8>) {
    let (raw_path, raw_query) = match target.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (target, None),
    };
    let mut query = BTreeMap::new();
    if let Some(q) = raw_query {
        for pair in q.split('&') {
            if pair.is_empty() {
                continue;
            }
            if let Some((k, v)) = pair.split_once('=') {
                query.insert(url_decode(k), url_decode(v));
            } else {
                query.insert(url_decode(pair), String::new());
            }
        }
    }
    let req = HttpRequest {
        method: method.to_uppercase(),
        path: raw_path.to_string(),
        query,
        headers,
        body: body.to_vec(),
    };
    if let Some(out) = handle_oauth_endpoint(&req, public_origin, None, Some(oauth)) {
        return (out.status, out.content_type, out.extra_headers, out.body);
    }
    let caller = match check_authorization(&req, public_origin, None, &[], Some(oauth)) {
        Ok(c) => c,
        Err(unauth) => {
            return (
                unauth.status,
                unauth.content_type,
                unauth.extra_headers,
                unauth.body,
            );
        }
    };
    if is_mcp_path(&req.path) {
        let out = handle_mcp_http(&req, engine, public_origin, false, &caller);
        return (out.status, out.content_type, out.extra_headers, out.body);
    }
    match route_request_with_engine(&req, engine, engine.root_dir(), false, &caller) {
        Ok((ct, bytes)) => (200, ct, vec![], bytes),
        Err(e) => (
            if e.to_string().starts_with("Forbidden:") {
                403
            } else {
                400
            },
            "application/json; charset=utf-8".to_string(),
            vec![],
            json!({ "error": e.to_string() }).to_string().into_bytes(),
        ),
    }
}

/// Public in-process HTTP router with scoped per-model tokens for deterministic testing.
pub fn dispatch_http_with_scoped_tokens(
    engine: &CampaignEngine,
    scoped_tokens: &[ScopedToken],
    method: &str,
    target: &str,
    headers: BTreeMap<String, String>,
    body: &[u8],
) -> (u16, String, Vec<u8>) {
    let (raw_path, raw_query) = match target.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (target, None),
    };
    let mut query = BTreeMap::new();
    if let Some(q) = raw_query {
        for pair in q.split('&') {
            if pair.is_empty() {
                continue;
            }
            if let Some((k, v)) = pair.split_once('=') {
                query.insert(url_decode(k), url_decode(v));
            } else {
                query.insert(url_decode(pair), String::new());
            }
        }
    }
    let req = HttpRequest {
        method: method.to_uppercase(),
        path: raw_path.to_string(),
        query,
        headers,
        body: body.to_vec(),
    };
    let caller = match check_authorization(&req, "http://127.0.0.1:7878", None, scoped_tokens, None)
    {
        Ok(c) => c,
        Err(unauth) => return (unauth.status, unauth.content_type, unauth.body),
    };
    if is_mcp_path(&req.path) {
        let out = handle_mcp_http(&req, engine, "http://127.0.0.1:7878", false, &caller);
        return (out.status, out.content_type, out.body);
    }
    match route_request_with_engine(&req, engine, engine.root_dir(), false, &caller) {
        Ok((ct, bytes)) => (200, ct, bytes),
        Err(e) => (
            if e.to_string().starts_with("Forbidden:") {
                403
            } else {
                400
            },
            "application/json; charset=utf-8".to_string(),
            json!({ "error": e.to_string() }).to_string().into_bytes(),
        ),
    }
}

/// Public in-process HTTP router for deterministic testing and embedding without requiring a socket.
/// Supports all Web GUI, REST, OpenAPI, AND Streamable HTTP MCP (`/mcp`) endpoints.
pub fn dispatch_http(
    engine: &CampaignEngine,
    method: &str,
    target: &str,
    body: &[u8],
) -> (u16, String, Vec<u8>) {
    let (raw_path, raw_query) = match target.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (target, None),
    };
    let mut query = BTreeMap::new();
    if let Some(q) = raw_query {
        for pair in q.split('&') {
            if pair.is_empty() {
                continue;
            }
            if let Some((k, v)) = pair.split_once('=') {
                query.insert(url_decode(k), url_decode(v));
            } else {
                query.insert(url_decode(pair), String::new());
            }
        }
    }
    let req = HttpRequest {
        method: method.to_uppercase(),
        path: raw_path.to_string(),
        query,
        headers: BTreeMap::new(),
        body: body.to_vec(),
    };
    if req.method == "OPTIONS" {
        return (204, "text/plain; charset=utf-8".to_string(), Vec::new());
    }
    let local_caller = CallerIdentity::default();
    if is_mcp_path(&req.path) {
        let out = handle_mcp_http(&req, engine, "http://127.0.0.1:7878", false, &local_caller);
        return (out.status, out.content_type, out.body);
    }
    match route_request_with_engine(&req, engine, engine.root_dir(), false, &local_caller) {
        Ok((ct, bytes)) => (200, ct, bytes),
        Err(e) => (
            400,
            "application/json; charset=utf-8".to_string(),
            json!({ "error": e.to_string() }).to_string().into_bytes(),
        ),
    }
}

fn route_http_full(
    req: &HttpRequest,
    engine_mutex: &Arc<Mutex<CampaignEngine>>,
    campaign_dir: &Path,
    base_url: &str,
    allow_local_file_import: bool,
    caller: &CallerIdentity,
) -> HttpOutcome {
    if is_mcp_path(&req.path) {
        // L-9: recover from mutex poisoning cleanly — TxGuard rolls back any open DB transaction on unwind.
        let engine = engine_mutex.lock().unwrap_or_else(|p| p.into_inner());
        return handle_mcp_http(req, &engine, base_url, allow_local_file_import, caller);
    }

    match route_request(
        req,
        engine_mutex,
        campaign_dir,
        allow_local_file_import,
        caller,
    ) {
        Ok((ct, bytes)) => HttpOutcome {
            status: 200,
            status_text: "OK",
            content_type: ct,
            body: bytes,
            extra_headers: vec![],
        },
        Err(e) => {
            let is_forbidden = e.to_string().starts_with("Forbidden:");
            HttpOutcome {
                status: if is_forbidden { 403 } else { 400 },
                status_text: if is_forbidden {
                    "Forbidden"
                } else {
                    "Bad Request"
                },
                content_type: "application/json; charset=utf-8".to_string(),
                body: json!({ "error": e.to_string() }).to_string().into_bytes(),
                extra_headers: vec![],
            }
        }
    }
}

/// Implements MCP Streamable HTTP Transport (`2025-03-26` / `2025-06-18`) on `/mcp`:
/// - `POST /mcp`: JSON-RPC 2.0 single request, notification (`202 Accepted`), or batch array.
/// - `GET /mcp`: Server metadata / `405 Method Not Allowed` for stateless SSE polling.
/// - `DELETE /mcp`: Clean session teardown (`200 OK`).
fn handle_mcp_http(
    req: &HttpRequest,
    engine: &CampaignEngine,
    base_url: &str,
    allow_local_file_import: bool,
    caller: &CallerIdentity,
) -> HttpOutcome {
    let incoming_session = req.headers.get("mcp-session-id").cloned();

    match req.method.as_str() {
        "DELETE" => HttpOutcome {
            status: 200,
            status_text: "OK",
            content_type: "application/json; charset=utf-8".to_string(),
            body: b"{}".to_vec(),
            extra_headers: vec![],
        },
        "GET" => HttpOutcome {
            status: 405,
            status_text: "Method Not Allowed",
            content_type: "application/json; charset=utf-8".to_string(),
            body: json!({
                "error": "Use POST /mcp with JSON-RPC 2.0 payloads (MCP Streamable HTTP)."
            })
            .to_string()
            .into_bytes(),
            extra_headers: vec![("Allow".to_string(), "POST, DELETE, OPTIONS".to_string())],
        },
        "POST" => {
            let parsed: Value = match serde_json::from_slice(&req.body) {
                Ok(v) => v,
                Err(e) => {
                    return HttpOutcome {
                        status: 400,
                        status_text: "Bad Request",
                        content_type: "application/json; charset=utf-8".to_string(),
                        body: json!({
                            "jsonrpc": "2.0",
                            "id": Value::Null,
                            "error": { "code": -32700, "message": format!("Parse error: {e}") }
                        })
                        .to_string()
                        .into_bytes(),
                        extra_headers: vec![],
                    };
                }
            };

            // L8: validate the MCP-Protocol-Version header clients MUST send on every
            // post-initialize request (Streamable HTTP). `initialize` itself is where version
            // negotiation occurs, so it is allowed through to negotiate down to LATEST_PROTOCOL_VERSION.
            let is_initialize = parsed.get("method").and_then(|m| m.as_str()) == Some("initialize");
            if !is_initialize {
                if let Some(pv) = req.headers.get("mcp-protocol-version") {
                    if !is_supported_protocol_version(pv) {
                        return HttpOutcome {
                            status: 400,
                            status_text: "Bad Request",
                            content_type: "application/json; charset=utf-8".to_string(),
                            body: json!({
                                "jsonrpc": "2.0",
                                "id": Value::Null,
                                "error": {
                                    "code": -32000,
                                    "message": format!(
                                        "Unsupported MCP-Protocol-Version '{}'. Supported versions: {} (latest: {}).",
                                        pv.trim(),
                                        SUPPORTED_PROTOCOL_VERSIONS.join(", "),
                                        LATEST_PROTOCOL_VERSION
                                    )
                                }
                            })
                            .to_string()
                            .into_bytes(),
                            extra_headers: vec![],
                        };
                    }
                }
            }

            let session_id = incoming_session.unwrap_or_else(generate_session_id);
            let response_pv = req
                .headers
                .get("mcp-protocol-version")
                .map(|s| s.trim())
                .filter(|s| is_supported_protocol_version(s))
                .unwrap_or(LATEST_PROTOCOL_VERSION)
                .to_string();
            let session_hdr = vec![
                ("Mcp-Session-Id".to_string(), session_id),
                ("MCP-Protocol-Version".to_string(), response_pv),
            ];
            let wants_sse_only = req
                .headers
                .get("accept")
                .map(|a| {
                    let lower = a.to_lowercase();
                    lower.contains("text/event-stream")
                        && !lower.contains("application/json")
                        && !lower.contains("*/*")
                })
                .unwrap_or(false);

            let make_mcp_ok = |payload: Value, hdrs: Vec<(String, String)>| {
                let json_bytes = serde_json::to_vec(&payload).unwrap_or_default();
                if wants_sse_only {
                    let mut sse = Vec::with_capacity(json_bytes.len() + 32);
                    sse.extend_from_slice(b"event: message\ndata: ");
                    sse.extend_from_slice(&json_bytes);
                    sse.extend_from_slice(b"\n\n");
                    HttpOutcome {
                        status: 200,
                        status_text: "OK",
                        content_type: "text/event-stream; charset=utf-8".to_string(),
                        body: sse,
                        extra_headers: hdrs,
                    }
                } else {
                    HttpOutcome {
                        status: 200,
                        status_text: "OK",
                        content_type: "application/json; charset=utf-8".to_string(),
                        body: json_bytes,
                        extra_headers: hdrs,
                    }
                }
            };

            // Support JSON-RPC 2.0 batch arrays as well as single objects
            if let Value::Array(items) = parsed {
                let mut responses = Vec::new();
                for item in items {
                    if let Some(resp) = handle_mcp_jsonrpc_message_with_scope(
                        engine,
                        item,
                        Some(base_url),
                        allow_local_file_import,
                        caller.scope,
                        &caller.label,
                    ) {
                        responses.push(resp);
                    }
                }
                if responses.is_empty() {
                    return HttpOutcome {
                        status: 202,
                        status_text: "Accepted",
                        content_type: "application/json; charset=utf-8".to_string(),
                        body: vec![],
                        extra_headers: session_hdr,
                    };
                }
                return make_mcp_ok(Value::Array(responses), session_hdr);
            }

            match handle_mcp_jsonrpc_message_with_scope(
                engine,
                parsed,
                Some(base_url),
                allow_local_file_import,
                caller.scope,
                &caller.label,
            ) {
                Some(resp) => make_mcp_ok(resp, session_hdr),
                None => HttpOutcome {
                    status: 202,
                    status_text: "Accepted",
                    content_type: "application/json; charset=utf-8".to_string(),
                    body: vec![],
                    extra_headers: session_hdr,
                },
            }
        }
        _ => HttpOutcome {
            status: 405,
            status_text: "Method Not Allowed",
            content_type: "application/json; charset=utf-8".to_string(),
            body: json!({ "error": "Method not allowed on /mcp" })
                .to_string()
                .into_bytes(),
            extra_headers: vec![("Allow".to_string(), "POST, DELETE, OPTIONS".to_string())],
        },
    }
}

fn generate_session_id() -> String {
    let mut rng = rand::thread_rng();
    let a: u64 = rng.gen();
    let b: u64 = rng.gen();
    format!("chronicle-{a:016x}{b:016x}")
}

fn route_request(
    req: &HttpRequest,
    engine_mutex: &Arc<Mutex<CampaignEngine>>,
    campaign_dir: &Path,
    allow_local_file_import: bool,
    caller: &CallerIdentity,
) -> Result<(String, Vec<u8>)> {
    let path = req.path.as_str();
    if req.method == "GET" && (path == "/" || path == "/index.html") {
        return Ok((
            "text/html; charset=utf-8".to_string(),
            INDEX_HTML.as_bytes().to_vec(),
        ));
    }
    if req.method == "GET" && path == "/api/openapi.json" {
        let spec = build_openapi_spec();
        return Ok((
            "application/json; charset=utf-8".to_string(),
            serde_json::to_vec_pretty(&spec)?,
        ));
    }
    if req.method == "GET" && path == "/api/tools" {
        let fmt = req.query.get("format").map(|s| s.as_str()).unwrap_or("mcp");
        let schemas = export_tool_schemas(fmt)?;
        return Ok((
            "application/json; charset=utf-8".to_string(),
            serde_json::to_vec_pretty(&schemas)?,
        ));
    }
    let engine = engine_mutex.lock().unwrap_or_else(|p| p.into_inner());
    route_request_with_engine(req, &engine, campaign_dir, allow_local_file_import, caller)
}

fn route_request_with_engine(
    req: &HttpRequest,
    engine: &CampaignEngine,
    campaign_dir: &Path,
    allow_local_file_import: bool,
    caller: &CallerIdentity,
) -> Result<(String, Vec<u8>)> {
    let path = req.path.as_str();

    // Enforce scope on mutating REST endpoints (other than /api/context and /api/tool/* which check per-tool scope)
    if matches!(req.method.as_str(), "POST" | "PUT" | "PATCH" | "DELETE")
        && path.starts_with("/api/")
        && path != "/api/context"
        && !path.starts_with("/api/tool/")
        && caller.scope < ToolScope::Write
    {
        return Err(anyhow!(
            "Forbidden: client '{}' (scope '{}') cannot invoke mutating REST endpoint '{}'",
            caller.label,
            caller.scope,
            path
        ));
    }

    // Static embedded SPA
    if req.method == "GET" && (path == "/" || path == "/index.html") {
        return Ok((
            "text/html; charset=utf-8".to_string(),
            INDEX_HTML.as_bytes().to_vec(),
        ));
    }

    if req.method == "GET" && path == "/api/openapi.json" {
        let spec = build_openapi_spec();
        return Ok((
            "application/json; charset=utf-8".to_string(),
            serde_json::to_vec_pretty(&spec)?,
        ));
    }

    if req.method == "GET" && path == "/api/tools" {
        let fmt = req.query.get("format").map(|s| s.as_str()).unwrap_or("mcp");
        let schemas = export_tool_schemas(fmt)?;
        return Ok((
            "application/json; charset=utf-8".to_string(),
            serde_json::to_vec_pretty(&schemas)?,
        ));
    }

    if req.method == "GET" && path == "/api/status" {
        let data = execute_tool(engine, "scene", json!({ "op": "status" }))?;
        return json_bytes(&data);
    }

    if req.method == "GET" && path == "/api/admin/supervision" {
        if caller.scope < ToolScope::Read {
            return Err(anyhow!(
                "Forbidden: client '{}' (scope '{}') cannot inspect supervision telemetry",
                caller.label,
                caller.scope
            ));
        }
        let db = engine.db();
        let chain = db.verify_event_chain_detailed_cached()?;
        let max_seq = db.max_event_seq()?;
        let proj_wm = db
            .projection_watermark("character")
            .ok()
            .flatten()
            .map(|(seq, _, _)| seq);
        let pub_idx = campaign_dir.join("docs").join("INDEX.md").is_file();
        let gm_idx = campaign_dir
            .join("docs")
            .join("gm")
            .join("INDEX.md")
            .is_file();
        let trash_root = campaign_dir.join(".attachment-trash");
        let mut trash_files: Vec<Value> = Vec::new();
        let mut trash_bytes: u64 = 0;
        for sub in ["public", "gm_secret"] {
            let dir = trash_root.join(sub);
            if let Ok(entries) = std::fs::read_dir(&dir) {
                for entry in entries.flatten() {
                    if let Ok(meta) = entry.metadata() {
                        if meta.is_file() {
                            trash_bytes += meta.len();
                            trash_files.push(json!({
                                "bucket": sub,
                                "filename": entry.file_name().to_string_lossy(),
                                "size_bytes": meta.len()
                            }));
                        }
                    }
                }
            }
        }
        let scoped_clients: Vec<Value> = std::env::var("CHRONICLE_SCOPED_TOKENS")
            .ok()
            .map(|raw| {
                raw.split(',')
                    .filter_map(|s| ScopedToken::parse(s).ok())
                    .map(|t| json!({ "label": t.label, "scope": t.scope.as_str() }))
                    .collect()
            })
            .unwrap_or_default();

        return json_bytes(&json!({
            "version": env!("CARGO_PKG_VERSION"),
            "tool_profile": crate::mcp::active_tool_profile().to_string(),
            "total_tools": crate::mcp::tool_definitions_for_profile(crate::mcp::active_tool_profile()).as_array().map(|a| a.len()).unwrap_or(0),
            "caller": { "label": caller.label, "scope": caller.scope.as_str() },
            "audit_signing": {
                "enabled": db.has_audit_key(),
                "valid": chain.valid,
                "total_events": chain.total_events,
                "signed_events": chain.signed_events.unwrap_or(0),
                "unsigned_events": chain.unsigned_events.unwrap_or(chain.total_events),
                "hmac_verified": chain.hmac_verified
            },
            "secret_encryption": {
                "enabled": db.has_secret_key()
            },
            "projections": {
                "watermark_seq": proj_wm,
                "max_event_seq": max_seq,
                "up_to_date": proj_wm == Some(max_seq)
            },
            "docs": {
                "public_index_exists": pub_idx,
                "gm_index_exists": gm_idx
            },
            "attachment_trash": {
                "count": trash_files.len(),
                "total_bytes": trash_bytes,
                "files": trash_files
            },
            "scoped_clients": scoped_clients
        }));
    }

    if req.method == "POST" && path == "/api/admin/rebuild-projections" {
        if caller.scope < ToolScope::Admin {
            return Err(anyhow!(
                "Forbidden: client '{}' (scope '{}') requires 'admin' scope to rebuild projections",
                caller.label,
                caller.scope
            ));
        }
        let db = engine.db();
        let t0 = std::time::Instant::now();
        db.wipe_projections()?;
        let chars = crate::projection::load_all_character_projections(db, None)?;
        let places = crate::projection::load_all_place_projections(db, None)?;
        let seq = db.max_event_seq()?;
        return json_bytes(&json!({
            "ok": true,
            "elapsed_ms": t0.elapsed().as_millis(),
            "characters": chars.len(),
            "places": places.len(),
            "watermark_seq": seq
        }));
    }

    if req.method == "POST" && path == "/api/admin/encrypt-secrets" {
        if caller.scope < ToolScope::Admin {
            return Err(anyhow!(
                "Forbidden: client '{}' (scope '{}') requires 'admin' scope to encrypt secrets",
                caller.label,
                caller.scope
            ));
        }
        let (lore_n, text_n, prof_n) = engine.db().encrypt_all_gm_secrets()?;
        return json_bytes(&json!({
            "ok": true,
            "lore_encrypted": lore_n,
            "texts_encrypted": text_n,
            "profiles_encrypted": prof_n
        }));
    }

    if req.method == "POST" && path == "/api/admin/empty-trash" {
        if caller.scope < ToolScope::Admin {
            return Err(anyhow!(
                "Forbidden: client '{}' (scope '{}') requires 'admin' scope to empty attachment trash",
                caller.label,
                caller.scope
            ));
        }
        let trash_root = campaign_dir.join(".attachment-trash");
        let mut removed = 0usize;
        let mut bytes = 0u64;
        for sub in ["public", "gm_secret"] {
            let dir = trash_root.join(sub);
            if let Ok(entries) = std::fs::read_dir(&dir) {
                for entry in entries.flatten() {
                    if let Ok(meta) = entry.metadata() {
                        if meta.is_file() && std::fs::remove_file(entry.path()).is_ok() {
                            removed += 1;
                            bytes += meta.len();
                        }
                    }
                }
            }
        }
        return json_bytes(&json!({
            "ok": true,
            "removed_files": removed,
            "reclaimed_bytes": bytes
        }));
    }

    if req.method == "GET" && path == "/api/signals" {
        let persp = opt_q(&req.query, "perspective");
        let place_id = opt_q(&req.query, "place_id");
        let include_secrets = parse_opt_bool(&req.query, "include_gm_secrets").unwrap_or(true);
        let signals = engine.list_active_signals(
            persp.as_deref(),
            place_id.as_deref(),
            &[],
            include_secrets,
        )?;
        return json_bytes(&json!({ "count": signals.len(), "signals": signals }));
    }

    if req.method == "GET" && path == "/api/directives" {
        let status_filter = opt_q(&req.query, "status").map(|s| s.to_ascii_lowercase());
        let mut directives = engine.list_director_directives()?;
        if let Some(ref sf) = status_filter {
            if sf != "all" && !sf.is_empty() {
                directives.retain(|d| d.status.eq_ignore_ascii_case(sf));
            }
        }
        return json_bytes(&json!({ "count": directives.len(), "directives": directives }));
    }

    if req.method == "GET" && path == "/api/backups" {
        let mut backups: Vec<Value> = Vec::new();
        if let Ok(entries) = std::fs::read_dir(campaign_dir) {
            for entry in entries.flatten() {
                let fname = entry.file_name().to_string_lossy().to_string();
                if fname.starts_with("campaign.backup-") && fname.ends_with(".db") {
                    let meta = entry.metadata().ok();
                    let size_bytes = meta.as_ref().map(|m| m.len()).unwrap_or(0);
                    let modified_unix = meta
                        .and_then(|m| m.modified().ok())
                        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                        .map(|d| d.as_secs())
                        .unwrap_or(0);
                    backups.push(json!({
                        "filename": fname,
                        "size_bytes": size_bytes,
                        "modified_unix": modified_unix
                    }));
                }
            }
        }
        backups.sort_by(|a, b| {
            let ta = a.get("modified_unix").and_then(|v| v.as_u64()).unwrap_or(0);
            let tb = b.get("modified_unix").and_then(|v| v.as_u64()).unwrap_or(0);
            tb.cmp(&ta).then_with(|| {
                let fa = a.get("filename").and_then(|v| v.as_str()).unwrap_or("");
                let fb = b.get("filename").and_then(|v| v.as_str()).unwrap_or("");
                fb.cmp(fa)
            })
        });
        return json_bytes(&json!({ "count": backups.len(), "backups": backups }));
    }

    if req.method == "GET" && path == "/api/routines" {
        let cid = opt_q(&req.query, "character_id");
        let routines = engine.list_routines(cid.as_deref())?;
        return json_bytes(&json!({ "count": routines.len(), "routines": routines }));
    }

    if req.method == "GET" && path == "/api/diagnostics" {
        let report = diagnose_campaign(engine)?;
        return json_bytes(&serde_json::to_value(report)?);
    }

    if req.method == "GET" && path == "/api/search" {
        let q = req
            .query
            .get("q")
            .or_else(|| req.query.get("query"))
            .cloned()
            .unwrap_or_default();
        let limit = parse_opt_usize(&req.query, "limit").unwrap_or(15);
        let res = engine.search_omni(&q, limit)?;
        return json_bytes(&serde_json::to_value(res)?);
    }

    if req.method == "GET" && path == "/api/characters" {
        let filter = CharacterSearchFilter {
            query: opt_q(&req.query, "query"),
            kind: opt_q(&req.query, "kind"),
            alive_status: opt_q(&req.query, "alive_status"),
            location_id: opt_q(&req.query, "location_id"),
            faction: opt_q(&req.query, "faction"),
            has_item: opt_q(&req.query, "has_item"),
            equipped_only: parse_opt_bool(&req.query, "equipped_only"),
            has_skill: opt_q(&req.query, "has_skill"),
            has_technique: opt_q(&req.query, "has_technique"),
            has_condition: opt_q(&req.query, "has_condition"),
            tag: opt_q(&req.query, "tag"),
            stat_name: opt_q(&req.query, "stat_name"),
            stat_min: parse_opt_i64(&req.query, "stat_min"),
            resource_name: opt_q(&req.query, "resource_name"),
            resource_below_pct: parse_opt_u8(&req.query, "resource_below_pct"),
        };
        let list = engine.search_characters_by(&filter)?;
        return json_bytes(&json!({ "count": list.len(), "characters": list }));
    }

    if req.method == "GET" && path.starts_with("/api/characters/") {
        let id = url_decode(&path["/api/characters/".len()..]);
        let as_of = parse_opt_i64(&req.query, "as_of_seq");
        let proj = engine.get_character(&id, as_of)?;
        let personas = engine
            .db()
            .list_personas(Some(&proj.baseline.id))
            .unwrap_or_default();
        let all_personas = engine.db().list_personas(None).unwrap_or_default();
        let active_persona = personas.iter().find(|p| p.active).cloned();
        let mut rels = engine.db().list_relations_for_entity(&proj.baseline.id)?;
        for p in &personas {
            if let Ok(prels) = engine.db().list_relations_for_entity(&p.id) {
                for r in prels {
                    if !rels.iter().any(|x| {
                        x.source_id == r.source_id
                            && x.relation_type == r.relation_type
                            && x.target_id == r.target_id
                    }) {
                        rels.push(r);
                    }
                }
            }
        }
        let mut reputations = engine
            .db()
            .list_reputations(Some(&proj.baseline.id), None)
            .unwrap_or_default();
        let mut obligations = engine
            .db()
            .list_obligations(Some(&proj.baseline.id), None, None, None, true)
            .unwrap_or_default();
        for p in &personas {
            if let Ok(preps) = engine.db().list_reputations(Some(&p.id), None) {
                reputations.extend(preps);
            }
            if let Ok(pobs) = engine
                .db()
                .list_obligations(Some(&p.id), None, None, None, true)
            {
                for ob in pobs {
                    if !obligations.iter().any(|x| x.id == ob.id) {
                        obligations.push(ob);
                    }
                }
            }
        }
        let histories = engine.db().list_histories_for_entity(&proj.baseline.id)?;
        let progression_tracks = engine.db().list_character_progressions(&proj.baseline.id)?;
        let progression_ladders = engine.db().list_progression_ladders()?;
        let profile = engine.get_character_profile(&proj.baseline.id).ok();
        let mut equipment_fit: std::collections::BTreeMap<
            String,
            crate::autonomy::GarmentFitReport,
        > = std::collections::BTreeMap::new();
        let mut apparel_summary = crate::autonomy::EquippedApparelSummary::default();
        if let Some(ref prof) = profile {
            apparel_summary = crate::autonomy::evaluate_equipped_apparel_fit(
                &proj.current.equipment,
                &prof.avatar,
            );
            for it in &proj.current.equipment {
                if let Some(rep) = crate::autonomy::evaluate_garment_fit(it, &prof.avatar) {
                    equipment_fit.insert(it.name.clone(), rep);
                }
            }
        }
        let manuals: Vec<Value> = engine
            .db()
            .list_texts()?
            .into_iter()
            .map(|t| {
                json!({
                    "id": t.id,
                    "title": t.title,
                    "medium": t.medium,
                    "subject": t.subject,
                    "read_status": t.read_status
                })
            })
            .collect();
        let derived_mood = profile
            .as_ref()
            .map(|p| p.emotional_state.derived_mood())
            .unwrap_or_else(|| "Composed".to_string());
        let bond_stages: Vec<String> = rels
            .iter()
            .map(|r| r.dimensions.compute_bond_stage())
            .collect();
        return json_bytes(&json!({
            "character": proj,
            "profile": profile,
            "personas": personas,
            "all_personas": all_personas,
            "active_persona": active_persona,
            "reputations": reputations,
            "obligations": obligations,
            "derived_mood": derived_mood,
            "bond_stages": bond_stages,
            "equipment_fit": equipment_fit,
            "apparel_summary": apparel_summary,
            "relations": rels,
            "histories": histories,
            "progression_tracks": progression_tracks,
            "progression_ladders": progression_ladders,
            "manuals": manuals,
            "doc_path": format!("docs/characters/{}.md", proj.baseline.id)
        }));
    }

    if req.method == "GET" && path == "/api/pc" {
        let cid = opt_q(&req.query, "character_id");
        let sheet = engine.get_player_character_sheet(cid.as_deref())?;
        return json_bytes(&sheet);
    }

    if req.method == "GET" && path == "/api/world/movements" {
        let data = engine.list_npc_movements()?;
        return json_bytes(&data);
    }

    if req.method == "GET" && path == "/api/maps" {
        let data = engine.list_map_grids_overview()?;
        return json_bytes(&data);
    }

    if req.method == "GET" && path.starts_with("/api/maps/") {
        let id = url_decode(&path["/api/maps/".len()..]);
        let cx = parse_opt_i64(&req.query, "center_x").map(|n| n as i32);
        let cy = parse_opt_i64(&req.query, "center_y").map(|n| n as i32);
        let center = match (cx, cy) {
            (Some(x), Some(y)) => Some((x, y)),
            _ => None,
        };
        let radius = parse_opt_i64(&req.query, "radius").map(|n| n as i32);
        let include_gm = parse_opt_bool(&req.query, "include_gm_secrets").unwrap_or(true);
        let data = engine.get_map_grid_snapshot(&id, center, radius, include_gm)?;
        return json_bytes(&data);
    }

    if req.method == "GET" && path == "/api/progression" {
        let ladders = engine.db().list_progression_ladders()?;
        let tracks = if let Some(cid) = opt_q(&req.query, "character_id") {
            engine.db().list_character_progressions(&cid)?
        } else {
            engine.db().list_all_progressions()?
        };
        let manuals: Vec<Value> = engine
            .db()
            .list_texts()?
            .into_iter()
            .map(|t| {
                json!({
                    "id": t.id,
                    "title": t.title,
                    "medium": t.medium,
                    "subject": t.subject,
                    "read_status": t.read_status
                })
            })
            .collect();
        return json_bytes(&json!({
            "ladder_count": ladders.len(),
            "ladders": ladders,
            "track_count": tracks.len(),
            "tracks": tracks,
            "manuals": manuals
        }));
    }

    if req.method == "GET" && path == "/api/places" {
        let filter = PlaceSearchFilter {
            query: opt_q(&req.query, "query"),
            place_type: opt_q(&req.query, "place_type"),
            parent_place: opt_q(&req.query, "parent_place"),
            terrain: opt_q(&req.query, "terrain"),
            climate: opt_q(&req.query, "climate"),
            season_effect: opt_q(&req.query, "season_effect"),
            weather: opt_q(&req.query, "weather"),
            faction: opt_q(&req.query, "faction"),
            danger_level: opt_q(&req.query, "danger_level"),
            has_landmark: opt_q(&req.query, "has_landmark"),
            landmark_status: opt_q(&req.query, "landmark_status"),
            has_condition: opt_q(&req.query, "has_condition"),
            has_character: opt_q(&req.query, "has_character"),
            connected_to: opt_q(&req.query, "connected_to"),
            tag: opt_q(&req.query, "tag"),
        };
        let list = engine.search_places_by(&filter)?;
        return json_bytes(&json!({ "count": list.len(), "places": list }));
    }

    if req.method == "GET" && path.starts_with("/api/places/") {
        let id = url_decode(&path["/api/places/".len()..]);
        let as_of = parse_opt_i64(&req.query, "as_of_seq");
        let proj = engine.get_place(&id, as_of)?;
        let rels = engine.db().list_relations_for_entity(&proj.baseline.id)?;
        let histories = engine.db().list_histories_for_entity(&proj.baseline.id)?;
        return json_bytes(&json!({
            "place": proj,
            "relations": rels,
            "histories": histories,
            "doc_path": format!("docs/places/{}.md", proj.baseline.id)
        }));
    }

    if req.method == "GET" && path == "/api/lore" {
        let filter = LoreSearchFilter {
            query: opt_q(&req.query, "query"),
            category: opt_q(&req.query, "category"),
            visibility: opt_q(&req.query, "visibility"),
            keyword: opt_q(&req.query, "keyword"),
            tag: opt_q(&req.query, "tag"),
            related_to: opt_q(&req.query, "related_to"),
            always_include: parse_opt_bool(&req.query, "always_include"),
            limit: parse_opt_usize(&req.query, "limit"),
        };
        let list = engine.search_lore_by(&filter)?;
        return json_bytes(&json!({ "count": list.len(), "entries": list }));
    }

    if req.method == "GET" && path == "/api/texts" {
        let filter = TextSearchFilter {
            query: opt_q(&req.query, "query"),
            medium: opt_q(&req.query, "medium"),
            subject: opt_q(&req.query, "subject"),
            author: opt_q(&req.query, "author"),
            language: opt_q(&req.query, "language"),
            condition: opt_q(&req.query, "condition"),
            read_status: opt_q(&req.query, "read_status"),
            read_by: opt_q(&req.query, "read_by"),
            holder_or_location_id: opt_q(&req.query, "holder_or_location_id"),
            keyword: opt_q(&req.query, "keyword"),
            tag: opt_q(&req.query, "tag"),
            related_to: opt_q(&req.query, "related_to"),
            limit: parse_opt_usize(&req.query, "limit"),
        };
        let list = engine.search_texts_by(&filter)?;
        return json_bytes(&json!({ "count": list.len(), "texts": list }));
    }

    if req.method == "GET" && path.starts_with("/api/texts/") {
        let id = url_decode(&path["/api/texts/".len()..]);
        let text = engine.get_text(&id)?;
        let events = engine.db().list_events_for_entity(&text.id)?;
        let rels = engine.db().list_relations_for_entity(&text.id)?;
        let histories = engine.db().list_histories_for_entity(&text.id)?;
        return json_bytes(&json!({
            "text": text,
            "relations": rels,
            "histories": histories,
            "event_log": events,
            "doc_path": format!("docs/texts/{}.md", text.id)
        }));
    }

    if req.method == "GET" && path == "/api/items" {
        let split_csv = |key: &str| -> Vec<String> {
            opt_q(&req.query, key)
                .map(|s| {
                    s.split(',')
                        .map(|x| x.trim().to_string())
                        .filter(|x| !x.is_empty())
                        .collect()
                })
                .unwrap_or_default()
        };
        let filter = ItemSearchFilter {
            query: opt_q(&req.query, "query"),
            item_type: opt_q(&req.query, "item_type"),
            rarity_or_tier: opt_q(&req.query, "rarity_or_tier"),
            current_holder_id: opt_q(&req.query, "current_holder_id"),
            previous_owner: opt_q(&req.query, "previous_owner"),
            condition: opt_q(&req.query, "condition"),
            has_linked_text: parse_opt_bool(&req.query, "has_linked_text"),
            keyword: opt_q(&req.query, "keyword"),
            tag: opt_q(&req.query, "tag"),
            tags: split_csv("tags"),
            tag_match: opt_q(&req.query, "tag_match"),
            exclude_tags: split_csv("exclude_tags"),
            equipped: parse_opt_bool(&req.query, "equipped"),
            related_to: opt_q(&req.query, "related_to"),
            limit: parse_opt_usize(&req.query, "limit"),
        };
        let list = engine.search_items_by(&filter)?;
        let all_items = engine.db().list_catalog_items()?;
        let tag_facets = crate::search::compute_catalog_tag_facets(&all_items);
        return json_bytes(&json!({
            "count": list.len(),
            "total_count": all_items.len(),
            "tag_facets": tag_facets,
            "items": list
        }));
    }

    if req.method == "GET" && path == "/api/inventory" {
        let split_csv = |key: &str| -> Vec<String> {
            opt_q(&req.query, key)
                .map(|s| {
                    s.split(',')
                        .map(|x| x.trim().to_string())
                        .filter(|x| !x.is_empty())
                        .collect()
                })
                .unwrap_or_default()
        };
        let filter = crate::search::InventorySearchFilter {
            character_id: opt_q(&req.query, "character_id"),
            query: opt_q(&req.query, "query"),
            tag: opt_q(&req.query, "tag"),
            tags: split_csv("tags"),
            tag_match: opt_q(&req.query, "tag_match"),
            exclude_tags: split_csv("exclude_tags"),
            equipped: parse_opt_bool(&req.query, "equipped"),
            slot: opt_q(&req.query, "slot"),
            has_sizing: parse_opt_bool(&req.query, "has_sizing"),
            limit: parse_opt_usize(&req.query, "limit"),
        };
        let res = engine.search_inventory(&filter)?;
        return json_bytes(&serde_json::to_value(res)?);
    }

    if req.method == "GET" && path.starts_with("/api/items/") {
        let id = url_decode(&path["/api/items/".len()..]);
        let item = engine.get_catalog_item(&id)?;
        let histories = engine.db().list_histories_for_entity(&item.id)?;
        let rels = engine.db().list_relations_for_entity(&item.id)?;
        let events = engine.db().list_events_for_entity(&item.id)?;
        return json_bytes(&json!({
            "item": item,
            "histories": histories,
            "relations": rels,
            "event_log": events,
            "doc_path": format!("docs/items/{}.md", item.id)
        }));
    }

    if req.method == "GET" && path == "/api/histories" {
        let filter = HistorySearchFilter {
            query: opt_q(&req.query, "query"),
            entity_id: opt_q(&req.query, "entity_id"),
            entity_kind: opt_q(&req.query, "entity_kind"),
            era_or_date: opt_q(&req.query, "era_or_date"),
            visibility: opt_q(&req.query, "visibility"),
            related_to: opt_q(&req.query, "related_to"),
            limit: parse_opt_usize(&req.query, "limit"),
        };
        let list = engine.search_histories_by(&filter)?;
        return json_bytes(&json!({ "count": list.len(), "histories": list }));
    }

    if req.method == "GET" && path == "/api/attachments" {
        let filter = AttachmentSearchFilter {
            query: opt_q(&req.query, "query"),
            category: opt_q(&req.query, "category"),
            mime_type: opt_q(&req.query, "mime_type"),
            visibility: opt_q(&req.query, "visibility"),
            keyword: opt_q(&req.query, "keyword"),
            tag: opt_q(&req.query, "tag"),
            related_to: opt_q(&req.query, "related_to"),
            limit: parse_opt_usize(&req.query, "limit"),
        };
        let list = engine.search_attachments_by(&filter)?;
        return json_bytes(&json!({ "count": list.len(), "attachments": list }));
    }

    if req.method == "GET" && path.starts_with("/api/attachments/") {
        let rest = &path["/api/attachments/".len()..];
        if let Some(raw_id) = rest.strip_suffix("/file") {
            let id = url_decode(raw_id);
            let att = engine.get_attachment(&id)?;
            let file_path = engine.attachment_file_path(&att);
            let bytes = std::fs::read(&file_path)
                .with_context(|| format!("Attachment file missing: {}", file_path.display()))?;
            return Ok((att.mime_type, bytes));
        }
        let id = url_decode(rest);
        let att = engine.get_attachment(&id)?;
        let events = engine.db().list_events_for_entity(&att.id)?;
        let rels = engine.db().list_relations_for_entity(&att.id)?;
        let text_content =
            if att.mime_type.starts_with("text/") || att.mime_type == "application/json" {
                std::fs::read_to_string(engine.attachment_file_path(&att)).ok()
            } else {
                None
            };
        return json_bytes(&json!({
            "attachment": att,
            "text_content": text_content,
            "relations": rels,
            "event_log": events,
            "file_url": format!("/api/attachments/{}/file", att.id),
            "mcp_uri": format!("chronicle://attachments/{}", att.id)
        }));
    }

    if req.method == "GET" && path == "/api/relations" {
        let filter = RelationSearchFilter {
            entity_id: opt_q(&req.query, "entity_id"),
            source_id: opt_q(&req.query, "source_id"),
            target_id: opt_q(&req.query, "target_id"),
            relation_type: opt_q(&req.query, "relation_type"),
            min_strength: parse_opt_i64(&req.query, "min_strength"),
            max_strength: parse_opt_i64(&req.query, "max_strength"),
            query: opt_q(&req.query, "query"),
            hops: parse_opt_u8(&req.query, "hops"),
        };
        let list = engine.search_relations_by(&filter)?;
        let personas = engine.db().list_personas(None).unwrap_or_default();
        return json_bytes(
            &json!({ "count": list.len(), "relations": list, "personas": personas }),
        );
    }

    if req.method == "GET" && path == "/api/personas" {
        let owner = opt_q(&req.query, "character_id");
        let personas = engine.db().list_personas(owner.as_deref())?;
        return json_bytes(&json!({ "count": personas.len(), "personas": personas }));
    }

    if req.method == "POST" && path == "/api/personas/upsert" {
        let body: Value = serde_json::from_slice(&req.body).unwrap_or_else(|_| json!({}));
        let cid = body
            .get("character_id")
            .and_then(|v| v.as_str())
            .map(str::to_string);
        let out = engine.upsert_persona_action(cid.as_deref(), &body)?;
        return json_bytes(&out);
    }

    if req.method == "POST" && path == "/api/personas/activate" {
        let body: Value = serde_json::from_slice(&req.body).unwrap_or_else(|_| json!({}));
        let cid = body
            .get("character_id")
            .and_then(|v| v.as_str())
            .map(str::to_string);
        let out = engine.set_active_persona_action(cid.as_deref(), &body)?;
        return json_bytes(&out);
    }

    if req.method == "POST" && path == "/api/personas/reveal" {
        let body: Value = serde_json::from_slice(&req.body).unwrap_or_else(|_| json!({}));
        let out = engine.reveal_persona_action(&body)?;
        return json_bytes(&out);
    }

    if req.method == "POST" && path == "/api/relations/adjust_bond" {
        let body: Value = serde_json::from_slice(&req.body).unwrap_or_else(|_| json!({}));
        let out = engine.adjust_bond(&body)?;
        return json_bytes(&out);
    }

    if req.method == "POST" && path == "/api/characters/emotion" {
        let body: Value = serde_json::from_slice(&req.body).unwrap_or_else(|_| json!({}));
        let out = engine.adjust_character_emotion(&body)?;
        return json_bytes(&out);
    }

    if req.method == "GET" && path == "/api/events" {
        let filter = EventSearchFilter {
            query: opt_q(&req.query, "query"),
            entity_id: opt_q(&req.query, "entity_id"),
            location_id: opt_q(&req.query, "location_id"),
            event_type: opt_q(&req.query, "event_type"),
            session_number: parse_opt_u32(&req.query, "session_number"),
            world_time_contains: opt_q(&req.query, "world_time_contains"),
            seq_from: parse_opt_i64(&req.query, "seq_from"),
            seq_to: parse_opt_i64(&req.query, "seq_to"),
            limit: parse_opt_usize(&req.query, "limit").or(Some(100)),
            include_gm_secrets: !matches!(
                opt_q(&req.query, "perspective").as_deref(),
                Some(p) if !p.eq_ignore_ascii_case("gm")
            ),
        };
        let list = engine.search_events_by(&filter)?;
        return json_bytes(&json!({ "count": list.len(), "events": list }));
    }

    if req.method == "GET" && path == "/api/clocks" {
        let list = engine.db().list_clocks()?;
        return json_bytes(&json!({ "count": list.len(), "clocks": list }));
    }

    if req.method == "GET" && path == "/api/profiles" {
        let list = engine.list_ruleset_profiles()?;
        return json_bytes(&json!({ "count": list.len(), "profiles": list }));
    }

    if req.method == "GET" && path == "/api/tables" {
        let list = engine.list_random_tables()?;
        return json_bytes(&json!({ "count": list.len(), "tables": list }));
    }

    if req.method == "GET" && path == "/api/discoveries" {
        let st = opt_q(&req.query, "status");
        let list = engine.list_staged_discoveries(st.as_deref())?;
        return json_bytes(&json!({ "count": list.len(), "discoveries": list }));
    }

    if req.method == "GET" && path == "/api/encounters" {
        let st = opt_q(&req.query, "status");
        let list = engine.list_encounters(st.as_deref())?;
        return json_bytes(&json!({ "count": list.len(), "encounters": list }));
    }

    if req.method == "GET" && path == "/api/factions" {
        let list = engine.list_factions()?;
        return json_bytes(&json!({ "count": list.len(), "factions": list }));
    }

    if req.method == "GET" && path == "/api/knowledge" {
        let filter = crate::autonomy::KnowledgeSearchFilter {
            query: opt_q(&req.query, "query"),
            actor_id: opt_q(&req.query, "actor_id"),
            not_known_by: opt_q(&req.query, "not_known_by"),
            subject: opt_q(&req.query, "subject"),
            stance: opt_q(&req.query, "stance"),
            truth_status: opt_q(&req.query, "truth_status"),
            visibility: opt_q(&req.query, "visibility"),
            min_confidence: parse_opt_u8(&req.query, "min_confidence"),
            include_outdated: parse_opt_bool(&req.query, "include_outdated"),
            limit: parse_opt_usize(&req.query, "limit"),
        };
        let list = engine.search_knowledge(&filter)?;
        return json_bytes(&json!({ "count": list.len(), "records": list }));
    }

    if req.method == "GET" && path == "/api/routes" {
        let list = engine.all_effective_routes()?;
        return json_bytes(&json!({ "count": list.len(), "routes": list }));
    }

    if req.method == "GET" && path == "/api/markets" {
        let list = engine.db().list_markets()?;
        return json_bytes(&json!({ "count": list.len(), "markets": list }));
    }

    if req.method == "GET" && path == "/api/jurisdictions" {
        let list = engine.db().list_jurisdictions()?;
        return json_bytes(&json!({ "count": list.len(), "jurisdictions": list }));
    }

    if req.method == "GET" && path == "/api/injuries" {
        let cid = opt_q(&req.query, "character_id");
        let active_only = parse_opt_bool(&req.query, "active_only").unwrap_or(true);
        let list = engine.db().list_injuries(cid.as_deref(), active_only)?;
        return json_bytes(&json!({ "count": list.len(), "injuries": list }));
    }

    if req.method == "GET" && path.starts_with("/api/docs/") {
        let rel = url_decode(&path["/api/docs/".len()..]);
        if rel.contains("..") || rel.contains('\\') || rel.contains(':') || rel.starts_with('/') {
            return Err(anyhow!("Invalid doc path"));
        }
        let docs_root = campaign_dir.join("docs");
        let target: PathBuf = docs_root.join(&rel);
        // Canonicalize both sides so Windows drive-letter/UNC trickery (e.g. `C:\Windows`,
        // `\srv\share`) can never escape the docs directory — `join` with a prefixed
        // path silently REPLACES the base on Windows.
        let canon_root = std::fs::canonicalize(&docs_root)
            .with_context(|| format!("Campaign docs directory missing: {}", docs_root.display()))?;
        let canon_file = std::fs::canonicalize(&target)
            .with_context(|| format!("Document not found: {}", rel))?;
        if !canon_file.starts_with(&canon_root) {
            return Err(anyhow!("Invalid doc path"));
        }
        let text = std::fs::read_to_string(&canon_file)
            .with_context(|| format!("Document not found: {}", rel))?;
        return Ok((
            "text/markdown; charset=utf-8".to_string(),
            text.into_bytes(),
        ));
    }

    if req.method == "POST" && path == "/api/context" {
        let body: Value = parse_json_body(&req.body)?;
        let max_chars = body
            .get("max_chars")
            .and_then(|v| v.as_u64())
            .map(|n| n as usize);
        let ctx_req: SceneContextRequest = serde_json::from_value(body)?;
        let packet = engine.get_scene_context(&ctx_req)?;
        let markdown = render_scene_context_markdown(&packet, max_chars);
        let approx_tokens_md = markdown.len().div_ceil(4);
        let json_str = serde_json::to_string(&packet)?;
        let approx_tokens_json = json_str.len().div_ceil(4);
        return json_bytes(&json!({
            "packet": packet,
            "markdown": markdown,
            "stats": {
                "markdown_chars": markdown.len(),
                "approx_markdown_tokens": approx_tokens_md,
                "json_chars": json_str.len(),
                "approx_json_tokens": approx_tokens_json
            }
        }));
    }

    // Universal tool invocation endpoint: POST /api/tool/<tool_name>
    if req.method == "POST" && path.starts_with("/api/tool/") {
        let tool_name = url_decode(&path["/api/tool/".len()..]);
        let mut body = if req.body.is_empty() {
            json!({})
        } else {
            parse_json_body(&req.body)?
        };
        enforce_tool_scope(caller.scope, &caller.label, &tool_name, &mut body)?;
        let res = execute_tool_with_policy(engine, &tool_name, body, allow_local_file_import)?;
        return json_bytes(&res);
    }

    Err(anyhow!("Not found: {} {}", req.method, req.path))
}

fn json_bytes(v: &Value) -> Result<(String, Vec<u8>)> {
    Ok((
        "application/json; charset=utf-8".to_string(),
        serde_json::to_vec(v)?,
    ))
}

fn parse_json_body(bytes: &[u8]) -> Result<Value> {
    if bytes.is_empty() {
        return Ok(json!({}));
    }
    serde_json::from_slice(bytes).context("Invalid JSON request body")
}

const MAX_HTTP_BODY_BYTES: usize = 16 * 1024 * 1024; // 16 MiB safety cap
const MAX_HEADER_LINE_BYTES: usize = 16 * 1024; // per-line header size cap (M7)
const MAX_HEADER_COUNT: usize = 100; // total header count cap (M7)

/// A parsed HTTP/1.1 request head (request line + headers + query string) with
/// no socket I/O — split out of `read_http_request` (Section 8) so the fuzzer
/// can drive it entirely from bytes.
pub struct ParsedHttpHead {
    pub method: String,
    pub path: String,
    pub query: BTreeMap<String, String>,
    pub headers: BTreeMap<String, String>,
    pub content_length: usize,
    pub is_chunked: bool,
    pub expect_continue: bool,
}

/// Parses a request line + header block + query string from any buffered byte
/// reader. Enforces the M7 line/header-count/size limits. Returns `Ok(None)`
/// for an empty stream or a degenerate request line.
pub fn parse_http_request_head<R: BufRead>(reader: &mut R) -> Result<Option<ParsedHttpHead>> {
    let mut request_line = String::new();
    let n = reader.read_line(&mut request_line)?;
    if n == 0 {
        return Ok(None);
    }
    if n > MAX_HEADER_LINE_BYTES {
        return Err(anyhow!(
            "HTTP request line exceeds {MAX_HEADER_LINE_BYTES} byte limit"
        ));
    }
    let parts: Vec<&str> = request_line.split_whitespace().collect();
    if parts.len() < 2 {
        return Ok(None);
    }
    let method = parts[0].to_uppercase();
    let target = parts[1];
    let (raw_path, raw_query) = match target.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (target, None),
    };

    let mut content_length: Option<usize> = None;
    let mut is_chunked = false;
    let mut has_transfer_encoding = false;
    let mut expect_continue = false;
    let mut headers = BTreeMap::new();
    let mut header_count = 0usize;
    loop {
        let mut line = String::new();
        let read = reader.read_line(&mut line)?;
        if read == 0 || line == "\r\n" || line == "\n" {
            break;
        }
        if read > MAX_HEADER_LINE_BYTES {
            return Err(anyhow!(
                "HTTP header line exceeds {MAX_HEADER_LINE_BYTES} byte limit"
            ));
        }
        header_count += 1;
        if header_count > MAX_HEADER_COUNT {
            return Err(anyhow!(
                "HTTP request exceeds {MAX_HEADER_COUNT} header limit"
            ));
        }
        if let Some((k, v)) = line.split_once(':') {
            let key = k.trim().to_lowercase();
            if key.len() > 128 {
                return Err(anyhow!("HTTP header name exceeds 128 byte limit"));
            }
            let val = v.trim().to_string();
            if key == "content-length" {
                // M-1 (RFC 9112 §6.1): reject invalid or duplicate Content-Length headers.
                if content_length.is_some() {
                    return Err(anyhow!("Duplicate Content-Length header rejected"));
                }
                if val.is_empty() || !val.chars().all(|c| c.is_ascii_digit()) {
                    return Err(anyhow!("Invalid Content-Length header value"));
                }
                let parsed: usize = val
                    .parse()
                    .map_err(|_| anyhow!("Invalid Content-Length header value"))?;
                content_length = Some(parsed);
            } else if key == "transfer-encoding" {
                // M-2 (RFC 9112 §6.1): only plain `chunked` (or `identity, chunked`) is supported;
                // reject unimplemented transfer codings like `gzip, chunked` so we never treat
                // compressed wire bytes as a raw body.
                has_transfer_encoding = true;
                let tokens: Vec<String> = val
                    .split(',')
                    .map(|t| t.trim().to_ascii_lowercase())
                    .filter(|t| !t.is_empty())
                    .collect();
                if tokens.is_empty() || tokens.last().map(|s| s.as_str()) != Some("chunked") {
                    return Err(anyhow!("Unsupported or malformed Transfer-Encoding header"));
                }
                if tokens.len() > 1 && tokens[..tokens.len() - 1].iter().any(|t| t != "identity") {
                    return Err(anyhow!(
                        "Unsupported Transfer-Encoding coding (only chunked is supported)"
                    ));
                }
                is_chunked = true;
            } else if key == "expect" && val.to_lowercase().contains("100-continue") {
                expect_continue = true;
            }
            headers.insert(key, val);
        }
    }

    // M-1 (RFC 9112 §6.1): reject requests carrying both Content-Length and Transfer-Encoding.
    if has_transfer_encoding && content_length.is_some() {
        return Err(anyhow!(
            "Conflicting Content-Length and Transfer-Encoding headers rejected"
        ));
    }

    let mut query = BTreeMap::new();
    if let Some(q) = raw_query {
        for pair in q.split('&') {
            if pair.is_empty() {
                continue;
            }
            if let Some((k, v)) = pair.split_once('=') {
                query.insert(url_decode(k), url_decode(v));
            } else {
                query.insert(url_decode(pair), String::new());
            }
        }
    }

    Ok(Some(ParsedHttpHead {
        method,
        path: raw_path.to_string(),
        query,
        headers,
        content_length: content_length.unwrap_or(0),
        is_chunked,
        expect_continue,
    }))
}

fn read_http_request(stream: &mut TcpStream) -> Result<Option<HttpRequest>> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let Some(head) = parse_http_request_head(&mut reader)? else {
        return Ok(None);
    };

    if head.expect_continue {
        stream.write_all(b"HTTP/1.1 100 Continue\r\n\r\n")?;
        stream.flush()?;
    }

    let body = if head.is_chunked {
        read_chunked_body(&mut reader)?
    } else if head.content_length > 0 {
        if head.content_length > MAX_HTTP_BODY_BYTES {
            return Err(anyhow!(
                "HTTP request body exceeds {MAX_HTTP_BODY_BYTES} byte limit"
            ));
        }
        let mut buf = vec![0u8; head.content_length];
        reader.read_exact(&mut buf)?;
        buf
    } else {
        Vec::new()
    };

    Ok(Some(HttpRequest {
        method: head.method,
        path: head.path,
        query: head.query,
        headers: head.headers,
        body,
    }))
}

/// Decodes RFC 9112 `Transfer-Encoding: chunked` HTTP/1.1 request bodies strictly (H-3):
/// - Rejects premature EOF before the terminating `0`-chunk
/// - Rejects leading whitespace / blank lines in place of chunk sizes
/// - Requires exact `\r\n` framing after every chunk payload
pub fn read_chunked_body<R: BufRead>(reader: &mut R) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let mut size_line = String::new();
        let n = reader.read_line(&mut size_line)?;
        if n == 0 {
            return Err(anyhow!(
                "Truncated chunked HTTP body: unexpected EOF before terminating 0-chunk"
            ));
        }
        let line_no_eol = size_line
            .strip_suffix("\r\n")
            .ok_or_else(|| anyhow!("Malformed chunked HTTP body: chunk-size line missing CRLF"))?;
        if line_no_eol.is_empty() || line_no_eol.starts_with(char::is_whitespace) {
            return Err(anyhow!("Invalid HTTP chunk size line: '{line_no_eol}'"));
        }
        // Strip optional chunk extensions (`<hex>;ext=val`)
        let hex_part = line_no_eol.split(';').next().unwrap_or("");
        if hex_part.is_empty() || !hex_part.chars().all(|c| c.is_ascii_hexdigit()) {
            return Err(anyhow!("Invalid HTTP chunk size: '{line_no_eol}'"));
        }
        let chunk_size = usize::from_str_radix(hex_part, 16)
            .with_context(|| format!("Invalid HTTP chunk size: '{line_no_eol}'"))?;
        if chunk_size == 0 {
            // Drain optional trailer headers until empty CRLF line
            loop {
                let mut trailer = String::new();
                let tn = reader.read_line(&mut trailer)?;
                if tn == 0 || trailer == "\r\n" {
                    break;
                }
            }
            return Ok(out);
        }
        if out.len().saturating_add(chunk_size) > MAX_HTTP_BODY_BYTES {
            return Err(anyhow!(
                "Chunked HTTP request body exceeds {MAX_HTTP_BODY_BYTES} byte limit"
            ));
        }
        let start = out.len();
        out.resize(start + chunk_size, 0);
        reader
            .read_exact(&mut out[start..])
            .context("Truncated chunked HTTP body inside chunk payload")?;
        // H-3: strictly verify exact `\r\n` terminator after chunk payload
        let mut crlf = [0u8; 2];
        reader
            .read_exact(&mut crlf)
            .context("Truncated chunked HTTP body: missing CRLF after chunk payload")?;
        if crlf != *b"\r\n" {
            return Err(anyhow!(
                "Malformed chunked HTTP body: expected CRLF after chunk payload"
            ));
        }
    }
}

/// Strips every ASCII control character from a header value. Any stored string that
/// reaches a response header (e.g. an attachment's `mime_type`) is passed through this
/// so CRLF sequences can never split/inject additional headers.
pub fn sanitize_header_value(v: &str) -> String {
    v.chars()
        .map(|c| if c.is_ascii_control() { ' ' } else { c })
        .collect()
}

fn send_response(
    stream: &mut TcpStream,
    status: u16,
    status_text: &str,
    content_type: &str,
    body: &[u8],
    extra_headers: &[(String, String)],
) -> Result<()> {
    let content_type = sanitize_header_value(content_type);
    let status_text = sanitize_header_value(status_text);
    let mut header = format!(
        "HTTP/1.1 {status} {status_text}\r\n\
         Content-Type: {content_type}\r\n\
         Content-Length: {}\r\n",
        body.len()
    );
    for (k, v) in extra_headers {
        header.push_str(&format!(
            "{}: {}\r\n",
            sanitize_header_value(k),
            sanitize_header_value(v)
        ));
    }
    header.push_str("Connection: close\r\n\r\n");
    stream.write_all(header.as_bytes())?;
    stream.write_all(body)?;
    stream.flush()?;
    Ok(())
}

pub fn url_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                    if let Ok(val) = u8::from_str_radix(hex, 16) {
                        out.push(val);
                        i += 3;
                        continue;
                    }
                }
                out.push(bytes[i]);
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn opt_q(q: &BTreeMap<String, String>, key: &str) -> Option<String> {
    q.get(key).filter(|v| !v.trim().is_empty()).cloned()
}

fn parse_opt_i64(q: &BTreeMap<String, String>, key: &str) -> Option<i64> {
    q.get(key).and_then(|v| v.trim().parse().ok())
}

fn parse_opt_u32(q: &BTreeMap<String, String>, key: &str) -> Option<u32> {
    q.get(key).and_then(|v| v.trim().parse().ok())
}

fn parse_opt_u8(q: &BTreeMap<String, String>, key: &str) -> Option<u8> {
    q.get(key).and_then(|v| v.trim().parse().ok())
}

fn parse_opt_usize(q: &BTreeMap<String, String>, key: &str) -> Option<usize> {
    q.get(key).and_then(|v| v.trim().parse().ok())
}

fn parse_opt_bool(q: &BTreeMap<String, String>, key: &str) -> Option<bool> {
    q.get(key)
        .and_then(|v| match v.trim().to_lowercase().as_str() {
            "true" | "1" | "yes" => Some(true),
            "false" | "0" | "no" => Some(false),
            _ => None,
        })
}

/// Generates an OpenAPI 3.1 specification covering every Chronicle tool endpoint
/// so Custom GPTs, LangChain, CrewAI, AutoGen, n8n, or SillyTavern can integrate effortlessly.
pub fn build_openapi_spec() -> Value {
    let mut paths = serde_json::Map::new();
    if let Value::Array(tools) = all_tool_definitions() {
        for t in tools {
            if let Some(name) = t.get("name").and_then(|v| v.as_str()) {
                let desc = t.get("description").and_then(|v| v.as_str()).unwrap_or("");
                let schema = t.get("inputSchema").cloned().unwrap_or_else(|| json!({}));
                paths.insert(
                    format!("/api/tool/{name}"),
                    json!({
                        "post": {
                            "operationId": name,
                            "summary": desc,
                            "requestBody": {
                                "required": true,
                                "content": {
                                    "application/json": { "schema": schema }
                                }
                            },
                            "responses": {
                                "200": { "description": "Successful Chronicle tool response" }
                            }
                        }
                    }),
                );
            }
        }
    }

    json!({
        "openapi": "3.1.0",
        "info": {
            "title": "Chronicle RPG GM Engine API",
            "version": env!("CARGO_PKG_VERSION"),
            "description": "Event-sourced RPG state engine with Knowledge Graph, FTS5 Lorebook, multi-dimensional Search By filters, Deterministic Dice, Time-Travel Rollback, and Auto-Compiled Markdown Docs."
        },
        "paths": Value::Object(paths)
    })
}

#[cfg(test)]
mod web_hardening_tests {
    use super::*;

    fn req(method: &str, path: &str, headers: &[(&str, &str)]) -> HttpRequest {
        HttpRequest {
            method: method.to_string(),
            path: path.to_string(),
            query: BTreeMap::new(),
            headers: headers
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            body: Vec::new(),
        }
    }

    #[test]
    fn bearer_scheme_is_case_insensitive() {
        assert_eq!(extract_bearer_token("BEARER abc123"), Some("abc123"));
        assert_eq!(extract_bearer_token("Bearer abc123"), Some("abc123"));
        assert_eq!(extract_bearer_token("bearer\tabc123"), Some("abc123"));
        assert_eq!(extract_bearer_token("Basic abc123"), None);
        assert_eq!(extract_bearer_token("Bearer "), None);
        assert_eq!(extract_bearer_token(""), None);
    }

    #[test]
    fn constant_time_token_compare_matches_equality() {
        assert!(constant_time_eq(b"tok", b"tok"));
        assert!(!constant_time_eq(b"tok", b"toK"));
        assert!(!constant_time_eq(b"tok", b"tokk"));
        assert!(!constant_time_eq(b"", b"a"));
        assert!(constant_time_eq(b"", b""));
    }

    #[test]
    fn loopback_bind_detection() {
        assert!(is_loopback_bind_host("127.0.0.1"));
        assert!(is_loopback_bind_host("127.0.0.5"));
        assert!(is_loopback_bind_host("localhost"));
        assert!(is_loopback_bind_host("LOCALHOST"));
        assert!(is_loopback_bind_host("[::1]"));
        assert!(is_loopback_bind_host("::1"));
        assert!(!is_loopback_bind_host("0.0.0.0"));
        assert!(!is_loopback_bind_host("[::]"));
        assert!(!is_loopback_bind_host("192.168.1.5"));
        assert!(!is_loopback_bind_host("example.com"));
    }

    #[test]
    fn cross_site_requests_are_blocked() {
        let allowed: Vec<String> = vec![];
        let expected = ["http://127.0.0.1:7878"];

        // Same-origin browser POST with both signals -> allowed.
        assert!(!cross_site_blocked(
            &req(
                "POST",
                "/api/tool/scene",
                &[
                    ("sec-fetch-site", "same-origin"),
                    ("origin", "http://127.0.0.1:7878"),
                    ("host", "127.0.0.1:7878")
                ]
            ),
            &allowed,
            &expected
        ));

        // Cross-site browser POST (the CSRF case) -> blocked via Sec-Fetch-Site.
        assert!(cross_site_blocked(
            &req(
                "POST",
                "/api/tool/scene",
                &[("sec-fetch-site", "cross-site"), ("host", "127.0.0.1:7878")]
            ),
            &allowed,
            &expected
        ));

        // Cross-site Origin without Sec-Fetch-Site (older browsers) -> blocked.
        assert!(cross_site_blocked(
            &req(
                "POST",
                "/mcp",
                &[
                    ("origin", "https://evil.example"),
                    ("host", "127.0.0.1:7878")
                ]
            ),
            &allowed,
            &expected
        ));

        // Origin matching the explicit public tunnel URL -> allowed.
        assert!(!cross_site_blocked(
            &req(
                "POST",
                "/api/tool/scene",
                &[
                    ("origin", "https://my-tunnel.example.com"),
                    ("host", "my-tunnel.example.com")
                ]
            ),
            &["my-tunnel.example.com".to_string()],
            &["https://my-tunnel.example.com"]
        ));

        // Non-browser client: no Origin, no Sec-Fetch-Site -> allowed.
        assert!(!cross_site_blocked(
            &req("POST", "/mcp", &[("host", "127.0.0.1:7878")]),
            &allowed,
            &expected
        ));

        // GET navigations are never CSRF-guarded (OAuth consent flows rely on this).
        assert!(!cross_site_blocked(
            &req(
                "GET",
                "/oauth/authorize",
                &[("sec-fetch-site", "cross-site")]
            ),
            &allowed,
            &expected
        ));

        // `null` origin (sandboxed iframe) on a state-changing request -> blocked.
        assert!(cross_site_blocked(
            &req(
                "POST",
                "/api/tool/scene",
                &[("origin", "null"), ("host", "127.0.0.1:7878")]
            ),
            &allowed,
            &expected
        ));

        // Explicitly allowlisted CORS origin with Sec-Fetch-Site: cross-site -> allowed.
        assert!(!cross_site_blocked(
            &req(
                "POST",
                "/mcp",
                &[
                    ("origin", "https://chatgpt.com"),
                    ("sec-fetch-site", "cross-site"),
                    ("host", "my-box.ts.net")
                ]
            ),
            &["https://chatgpt.com".to_string()],
            &["https://my-box.ts.net"]
        ));

        // Unallowlisted Origin with Sec-Fetch-Site: cross-site -> blocked.
        assert!(cross_site_blocked(
            &req(
                "POST",
                "/mcp",
                &[
                    ("origin", "https://evil.example"),
                    ("sec-fetch-site", "cross-site"),
                    ("host", "my-box.ts.net")
                ]
            ),
            &["https://chatgpt.com".to_string()],
            &["https://my-box.ts.net"]
        ));
    }

    #[test]
    fn bearer_identity_validation_rejects_unconfigured_or_wrong_tokens() {
        assert!(validate_bearer_identity("fake", None, &[], None).is_none());
        assert!(validate_bearer_identity("wrong", Some("secret"), &[], None).is_none());
        let ok = validate_bearer_identity("secret", Some("secret"), &[], None).unwrap();
        assert_eq!(ok.scope, ToolScope::Admin);
    }

    #[test]
    fn mcp_protocol_version_negotiation() {
        assert!(crate::mcp::is_supported_protocol_version("2025-11-25"));
        assert!(crate::mcp::is_supported_protocol_version("2025-06-18"));
        assert!(crate::mcp::is_supported_protocol_version(" 2025-03-26 "));
        assert!(crate::mcp::is_supported_protocol_version("2026-03-26"));
        assert!(!crate::mcp::is_supported_protocol_version("1999-01-01"));
        assert!(!crate::mcp::is_supported_protocol_version(""));
    }

    #[test]
    fn effective_cors_allows_oauth_and_authenticated_mcp_only() {
        let no_allowlist: Vec<String> = vec![];
        // OAuth metadata & token endpoints always get CORS for remote connectors
        assert_eq!(
            effective_cors_origin(
                &req(
                    "GET",
                    "/.well-known/oauth-protected-resource",
                    &[("origin", "https://chatgpt.com")]
                ),
                &no_allowlist,
                true
            ),
            Some("https://chatgpt.com".to_string())
        );
        assert_eq!(
            effective_cors_origin(
                &req(
                    "OPTIONS",
                    "/oauth/token",
                    &[("origin", "https://claude.ai")]
                ),
                &no_allowlist,
                true
            ),
            Some("https://claude.ai".to_string())
        );
        // Authenticated /mcp allows CORS preflight/requests
        assert_eq!(
            effective_cors_origin(
                &req("OPTIONS", "/mcp", &[("origin", "https://chatgpt.com")]),
                &no_allowlist,
                true
            ),
            Some("https://chatgpt.com".to_string())
        );
        // Unauthenticated localhost /mcp and /api/* stay deny-by-default (C1)
        assert_eq!(
            effective_cors_origin(
                &req("POST", "/mcp", &[("origin", "https://evil.example")]),
                &no_allowlist,
                false
            ),
            None
        );
        assert_eq!(
            effective_cors_origin(
                &req("POST", "/api/status", &[("origin", "https://evil.example")]),
                &no_allowlist,
                true
            ),
            None
        );
    }
}
