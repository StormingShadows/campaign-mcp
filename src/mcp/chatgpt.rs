//! ChatGPT connector `search` / `fetch` tools.
use super::*;
use std::path::Path;

pub(crate) fn execute_chatgpt_search(
    engine: &CampaignEngine,
    args: Value,
    base_url: Option<&str>,
) -> Result<Value> {
    let query = opt_str(&args, "query").unwrap_or_default();
    let origin = base_url
        .map(|s| s.trim_end_matches('/').to_string())
        .unwrap_or_else(|| "http://127.0.0.1:7878".to_string());

    let allow_secrets = allow_gm_secrets(&args);
    let omni = engine.search_omni(&query, 10)?;
    let mut results = Vec::new();

    if query.trim().is_empty()
        || query.to_lowercase().contains("index")
        || query.to_lowercase().contains("overview")
        || query.to_lowercase().contains("campaign")
    {
        results.push(json!({
            "id": "index:campaign",
            "title": "Campaign Codex Index",
            "url": format!("{origin}/api/docs/INDEX.md")
        }));
    }
    if query.to_lowercase().contains("timeline") || query.to_lowercase().contains("history") {
        results.push(json!({
            "id": "timeline:campaign",
            "title": "Master Campaign Timeline",
            "url": format!("{origin}/api/docs/TIMELINE.md")
        }));
    }

    for c in omni.characters {
        results.push(json!({
            "id": format!("character:{}", c.id),
            "title": format!("Character: {} ({})", c.name, c.kind),
            "url": format!("{origin}/api/docs/characters/{}.md", c.id)
        }));
    }
    for p in omni.places {
        results.push(json!({
            "id": format!("place:{}", p.id),
            "title": format!("Place: {} ({})", p.name, p.place_type),
            "url": format!("{origin}/api/docs/places/{}.md", p.id)
        }));
    }
    for t in omni.texts {
        results.push(json!({
            "id": format!("text:{}", t.id),
            "title": format!("{} [{}]: {}", t.title, t.medium, t.subject),
            "url": format!("{origin}/api/docs/texts/{}.md", t.id)
        }));
    }
    for l in omni.lore {
        if !allow_secrets && l.visibility.eq_ignore_ascii_case("gm_secret") {
            continue;
        }
        let cat_slug = slugify(&l.category);
        results.push(json!({
            "id": format!("lore:{}", l.id),
            "title": format!("Lore [{}]: {}", l.category, l.title),
            "url": format!("{origin}/api/docs/lore/{cat_slug}/{}.md", l.id)
        }));
    }
    for a in omni.attachments {
        if !allow_secrets && a.visibility.eq_ignore_ascii_case("gm_secret") {
            continue;
        }
        results.push(json!({
            "id": format!("attachment:{}", a.id),
            "title": format!("Attached Doc [{}]: {} ({})", a.category, a.title, a.original_filename),
            "url": format!("{origin}/api/docs/attachments/{}.md", a.id)
        }));
    }
    for it in omni.items {
        results.push(json!({
            "id": format!("item:{}", it.id),
            "title": format!("Item [{}]: {}", it.item_type, it.name),
            "url": format!("{origin}/api/docs/items/{}.md", it.id)
        }));
    }

    Ok(json!({ "results": results }))
}

/// Reads a compiled doc page: prefers the full-fidelity GM mirror under `docs/gm/`
/// ONLY when `allow_secrets` is true, otherwise strictly serves the player-safe page.
fn read_doc_for_scope(docs: &Path, public_path: &Path, allow_secrets: bool) -> Result<String> {
    if allow_secrets {
        if let Ok(rel) = public_path.strip_prefix(docs) {
            let gm_path = docs.join("gm").join(rel);
            if gm_path.is_file() {
                return Ok(std::fs::read_to_string(&gm_path)?);
            }
        }
    }
    Ok(std::fs::read_to_string(public_path)?)
}

pub(crate) fn execute_chatgpt_fetch(
    engine: &CampaignEngine,
    args: Value,
    base_url: Option<&str>,
) -> Result<Value> {
    let raw_id = req_str(&args, "id")?;
    let allow_secrets = allow_gm_secrets(&args);
    let origin = base_url
        .map(|s| s.trim_end_matches('/').to_string())
        .unwrap_or_else(|| "http://127.0.0.1:7878".to_string());

    // Serve compiled Markdown docs without forcing a recompile (mutations keep them
    // fresh via `maybe_compile`); only rebuild when the docs index is missing (M6).
    let docs = engine.docs_dir();
    if !docs.join("INDEX.md").exists() {
        let _ = engine.compile_docs()?;
    }

    if raw_id == "index:campaign" || raw_id.eq_ignore_ascii_case("index") {
        let text = std::fs::read_to_string(docs.join("INDEX.md"))?;
        return Ok(json!({
            "id": "index:campaign",
            "title": "Campaign Codex Index",
            "text": text,
            "url": format!("{origin}/api/docs/INDEX.md"),
            "metadata": { "type": "index" }
        }));
    }
    if raw_id == "timeline:campaign" || raw_id.eq_ignore_ascii_case("timeline") {
        let text = std::fs::read_to_string(docs.join("TIMELINE.md"))?;
        return Ok(json!({
            "id": "timeline:campaign",
            "title": "Master Campaign Timeline",
            "text": text,
            "url": format!("{origin}/api/docs/TIMELINE.md"),
            "metadata": { "type": "timeline" }
        }));
    }

    if let Some(cid) = raw_id.strip_prefix("character:") {
        let proj = engine.get_character(cid, None)?;
        let path = docs
            .join("characters")
            .join(format!("{}.md", proj.baseline.id));
        let text = read_doc_for_scope(&docs, &path, allow_secrets)?;
        return Ok(json!({
            "id": format!("character:{}", proj.baseline.id),
            "title": proj.baseline.name,
            "text": text,
            "url": format!("{origin}/api/docs/characters/{}.md", proj.baseline.id),
            "metadata": {
                "type": "character",
                "kind": proj.baseline.kind,
                "status": proj.current.alive_status,
                "location": proj.current.current_location
            }
        }));
    }
    if let Some(pid) = raw_id.strip_prefix("place:") {
        let proj = engine.get_place(pid, None)?;
        let path = docs.join("places").join(format!("{}.md", proj.baseline.id));
        let text = read_doc_for_scope(&docs, &path, allow_secrets)?;
        return Ok(json!({
            "id": format!("place:{}", proj.baseline.id),
            "title": proj.baseline.name,
            "text": text,
            "url": format!("{origin}/api/docs/places/{}.md", proj.baseline.id),
            "metadata": {
                "type": "place",
                "place_type": proj.baseline.place_type,
                "terrain": proj.baseline.terrain,
                "season": proj.current.current_season,
                "weather": proj.current.current_weather
            }
        }));
    }
    if let Some(tid) = raw_id.strip_prefix("text:") {
        let t = engine.get_text(tid)?;
        let path = docs.join("texts").join(format!("{}.md", t.id));
        let text = read_doc_for_scope(&docs, &path, allow_secrets)?;
        return Ok(json!({
            "id": format!("text:{}", t.id),
            "title": t.title,
            "text": text,
            "url": format!("{origin}/api/docs/texts/{}.md", t.id),
            "metadata": {
                "type": "text",
                "medium": t.medium,
                "subject": t.subject,
                "language": t.language,
                "read_status": t.read_status,
                "holder_or_location_id": t.holder_or_location_id
            }
        }));
    }
    if let Some(lid) = raw_id.strip_prefix("lore:") {
        let l = engine.get_lore(lid)?;
        if !allow_secrets && l.visibility.eq_ignore_ascii_case("gm_secret") {
            return Err(anyhow!(
                "Lore '{}' is GM-secret and withheld under non-GM perspective.",
                l.id
            ));
        }
        let cat_slug = slugify(&l.category);
        let path = docs
            .join("lore")
            .join(&cat_slug)
            .join(format!("{}.md", l.id));
        let text = read_doc_for_scope(&docs, &path, allow_secrets)?;
        return Ok(json!({
            "id": format!("lore:{}", l.id),
            "title": l.title,
            "text": text,
            "url": format!("{origin}/api/docs/lore/{cat_slug}/{}.md", l.id),
            "metadata": {
                "type": "lore",
                "category": l.category,
                "visibility": l.visibility
            }
        }));
    }
    if let Some(aid) = raw_id
        .strip_prefix("attachment:")
        .or_else(|| raw_id.strip_prefix("doc:"))
    {
        let a = engine.get_attachment(aid)?;
        if !allow_secrets && a.visibility.eq_ignore_ascii_case("gm_secret") {
            return Err(anyhow!(
                "Attachment '{}' is GM-secret and withheld under non-GM perspective.",
                a.id
            ));
        }
        let card_path = docs.join("attachments").join(format!("{}.md", a.id));
        let mut text = read_doc_for_scope(&docs, &card_path, allow_secrets)?;
        // If it's a UTF-8 text/markdown/json file, append the copied file contents directly for convenience
        if a.mime_type.starts_with("text/") || a.mime_type == "application/json" {
            if let Ok(raw_text) = std::fs::read_to_string(engine.attachment_file_path(&a)) {
                text.push_str("\n---\n\n## Copied File Contents\n\n");
                text.push_str(&raw_text);
            }
        }
        return Ok(json!({
            "id": format!("attachment:{}", a.id),
            "title": a.title,
            "text": text,
            "url": format!("{origin}/api/attachments/{}/file", a.id),
            "metadata": {
                "type": "attachment",
                "category": a.category,
                "mime_type": a.mime_type,
                "relative_path": a.relative_path,
                "mcp_uri": format!("chronicle://attachments/{}", a.id),
                "file_url": format!("{origin}/api/attachments/{}/file", a.id),
                "sha256": a.sha256
            }
        }));
    }
    if let Some(iid) = raw_id.strip_prefix("item:") {
        let it = engine.get_catalog_item(iid)?;
        let path = docs.join("items").join(format!("{}.md", it.id));
        let text = read_doc_for_scope(&docs, &path, allow_secrets)?;
        return Ok(json!({
            "id": format!("item:{}", it.id),
            "title": it.name,
            "text": text,
            "url": format!("{origin}/api/docs/items/{}.md", it.id),
            "metadata": {
                "type": "item",
                "item_type": it.item_type,
                "current_holder_id": it.current_holder_id,
                "previous_owners": it.previous_owners,
                "linked_text_id": it.linked_text_id
            }
        }));
    }

    // Fallback: auto-detect bare slug across characters, places, texts, lore, items, and attachments
    let fwd = |prefixed: String| json!({ "id": prefixed, "include_gm_secrets": allow_secrets });
    if let Ok(proj) = engine.get_character(&raw_id, None) {
        return execute_chatgpt_fetch(
            engine,
            fwd(format!("character:{}", proj.baseline.id)),
            base_url,
        );
    }
    if let Ok(proj) = engine.get_place(&raw_id, None) {
        return execute_chatgpt_fetch(engine, fwd(format!("place:{}", proj.baseline.id)), base_url);
    }
    if let Ok(t) = engine.get_text(&raw_id) {
        return execute_chatgpt_fetch(engine, fwd(format!("text:{}", t.id)), base_url);
    }
    if let Ok(l) = engine.get_lore(&raw_id) {
        return execute_chatgpt_fetch(engine, fwd(format!("lore:{}", l.id)), base_url);
    }
    if let Ok(a) = engine.get_attachment(&raw_id) {
        return execute_chatgpt_fetch(engine, fwd(format!("attachment:{}", a.id)), base_url);
    }
    if let Ok(it) = engine.get_catalog_item(&raw_id) {
        return execute_chatgpt_fetch(engine, fwd(format!("item:{}", it.id)), base_url);
    }

    Err(anyhow!("Document '{raw_id}' not found. Pass an ID returned by `search` (e.g., character:<slug>, place:<slug>, text:<slug>, lore:<slug>, index:campaign, timeline:campaign)."))
}
