//! M9: documentation drift guard. The tool counts cited in README.md must match
//! the actual MCP tool surface exported by this build. Run as part of `cargo test`
//! (and therefore CI) so adding/removing a tool without updating the README fails
//! the build instead of silently drifting.

use chronicle::mcp::{all_tool_definitions, tool_definitions_for_profile, ToolProfile};

fn tool_count(v: serde_json::Value) -> usize {
    v.get("tools")
        .and_then(|t| t.as_array())
        .map(|a| a.len())
        .unwrap_or_else(|| v.as_array().map(|a| a.len()).unwrap_or(0))
}

fn readme() -> String {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("README.md");
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("cannot read README.md: {e}"))
}

/// Extracts the leading number from phrases like `**98 tools**`, `all 98 tools`,
/// `98 tools are loaded` — the README's canonical "total tool count" claims.
fn total_tool_claims(text: &str) -> Vec<u64> {
    let lower = text.to_lowercase();
    let mut claims = Vec::new();
    for (idx, _) in lower.match_indices("tools").filter(|(i, _)| {
        let ctx = &lower[i.saturating_sub(4)..*i + 5];
        !(ctx.contains("toolset") || lower[*i..].starts_with("tools/')"))
    }) {
        // look at up to 24 chars before the word "tools"
        let start = idx.saturating_sub(24);
        let window: String = lower[start..idx]
            .chars()
            .rev()
            .take_while(|c| c.is_ascii_digit() || c.is_whitespace() || ">*#(".contains(*c))
            .collect::<String>()
            .chars()
            .rev()
            .collect();
        if let Ok(n) = window
            .trim()
            .trim_end_matches(|c: char| !c.is_ascii_digit())
            .trim()
            .parse::<u64>()
        {
            // only count claims about the TOTAL surface: "all N tools" or "**N tools**"
            let before = &lower[start..idx];
            if before.contains("all ") || text[..idx].rfind("**").map(|p| idx - p).unwrap_or(99) < 8
            {
                claims.push(n);
            }
        }
    }
    claims
}

#[test]
fn readme_total_tool_count_matches_actual_surface() {
    let actual = tool_count(all_tool_definitions());
    let claims = total_tool_claims(&readme());
    assert!(
        !claims.is_empty(),
        "README.md no longer cites a total tool count; update this guard alongside the README"
    );
    for claimed in claims {
        assert_eq!(
            claimed as usize, actual,
            "README.md claims {claimed} tools but the binary exposes {actual}; update README.md"
        );
    }
}

#[test]
fn readme_profile_tool_counts_match_actual_profiles() {
    let play = tool_count(tool_definitions_for_profile(ToolProfile::Play));
    let compact = tool_count(tool_definitions_for_profile(ToolProfile::CompactFull));
    let text = readme();
    // The tool-profile documentation cites the play/compact-full surface sizes.
    for (pattern, actual, profile) in [
        ("sanitized domain tools", play, "play"),
        ("play tools", play, "play"),
    ] {
        let lower = text.to_lowercase();
        let mut idx = 0;
        while let Some(pos) = lower[idx..].find(pattern) {
            let abs = idx + pos;
            let start = abs.saturating_sub(16);
            let window: String = lower[start..abs]
                .chars()
                .rev()
                .take_while(|c| c.is_ascii_digit() || c.is_whitespace() || "'(".contains(*c))
                .collect::<String>()
                .chars()
                .rev()
                .collect();
            if let Ok(n) = window.trim().parse::<u64>() {
                assert_eq!(
                    n as usize, actual,
                    "README.md claims {n} {pattern} but the {profile} profile exposes {actual}"
                );
            }
            idx = abs + pattern.len();
        }
        let _ = compact; // compact-full count not currently cited in README
    }
}

#[test]
fn readme_local_markdown_links_resolve_to_existing_files() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let text = readme();
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b']' && i + 1 < bytes.len() && bytes[i + 1] == b'(' {
            if let Some(end_rel) = text[i + 2..].find(')') {
                let target = text[i + 2..i + 2 + end_rel].trim();
                let is_external = target.starts_with("http://")
                    || target.starts_with("https://")
                    || target.starts_with('#')
                    || target.starts_with("mailto:");
                if !target.is_empty() && !is_external {
                    let path_part = target.split('#').next().unwrap_or(target);
                    let resolved = root.join(path_part);
                    assert!(
                        resolved.exists(),
                        "README.md links to '{target}' which does not exist at {}",
                        resolved.display()
                    );
                }
                i += 2 + end_rel + 1;
                continue;
            }
        }
        i += 1;
    }
}
