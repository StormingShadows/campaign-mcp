//! MCP `resources/list`, `resources/read` and `prompts/*`.
use super::*;

pub(crate) fn handle_resources_list(engine: &CampaignEngine) -> Result<Value> {
    let mut resources = vec![
        json!({
            "uri": "chronicle://index",
            "name": "Campaign Index",
            "description": "Master campaign overview, world clock, active clocks, and directory of all documents.",
            "mimeType": "text/markdown"
        }),
        json!({
            "uri": "chronicle://timeline",
            "name": "Master Campaign Timeline",
            "description": "Full chronological event ledger across all sessions.",
            "mimeType": "text/markdown"
        }),
    ];

    for c in engine.db().list_character_baselines()? {
        resources.push(json!({
            "uri": format!("chronicle://characters/{}", c.id),
            "name": format!("Character: {}", c.name),
            "description": format!("Initial profile, current projected status, and event log for {} ({}).", c.name, c.kind),
            "mimeType": "text/markdown"
        }));
    }
    for p in engine.db().list_place_baselines()? {
        resources.push(json!({
            "uri": format!("chronicle://places/{}", p.id),
            "name": format!("Place: {}", p.name),
            "description": format!("Terrain, seasonal profile, landmarks, current status, and history for {}.", p.name),
            "mimeType": "text/markdown"
        }));
    }
    for l in engine.db().list_lore(None)? {
        resources.push(json!({
            "uri": format!("chronicle://lore/{}", l.id),
            "name": format!("Lore [{}]: {}", l.category, l.title),
            "description": l.summary,
            "mimeType": "text/markdown"
        }));
    }
    for t in engine.db().list_texts()? {
        resources.push(json!({
            "uri": format!("chronicle://texts/{}", t.id),
            "name": format!("Text [{} / {}]: {}", t.medium, t.subject, t.title),
            "description": format!("{} ({}, status: {})", t.summary, t.language, t.read_status),
            "mimeType": "text/markdown"
        }));
    }
    for a in engine.db().list_attachments()? {
        resources.push(json!({
            "uri": format!("chronicle://attachments/{}", a.id),
            "name": format!("Attached Doc [{}]: {} ({})", a.category, a.title, a.original_filename),
            "description": format!("{} — copied at {}", a.summary, a.relative_path),
            "mimeType": "text/markdown"
        }));
    }
    for it in engine.db().list_catalog_items()? {
        resources.push(json!({
            "uri": format!("chronicle://items/{}", it.id),
            "name": format!("Item [{}]: {}", it.item_type, it.name),
            "description": format!("Holder: {} | {}", it.current_holder_id.as_deref().unwrap_or("unclaimed"), it.significance),
            "mimeType": "text/markdown"
        }));
    }

    Ok(json!({ "resources": resources }))
}

pub(crate) fn handle_resources_read(engine: &CampaignEngine, params: Value) -> Result<Value> {
    let uri = params
        .get("uri")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow!("Missing resource uri"))?;

    // Serve the compiled docs without forcing a recompile: every mutation already
    // recompiles via `maybe_compile`, so reads stay cheap (M6). Only a missing index
    // (fresh campaign / manually wiped docs) triggers a one-off rebuild.
    let docs = engine.docs_dir();
    if !docs.join("INDEX.md").exists() {
        let _ = engine.compile_docs()?;
    }

    let path = if uri == "chronicle://index" {
        docs.join("INDEX.md")
    } else if uri == "chronicle://timeline" {
        docs.join("TIMELINE.md")
    } else if let Some(id) = uri.strip_prefix("chronicle://characters/") {
        docs.join("characters").join(format!("{}.md", slugify(id)))
    } else if let Some(id) = uri.strip_prefix("chronicle://places/") {
        docs.join("places").join(format!("{}.md", slugify(id)))
    } else if let Some(id) = uri.strip_prefix("chronicle://lore/") {
        let entry = engine.get_lore(id)?;
        docs.join("lore")
            .join(slugify(&entry.category))
            .join(format!("{}.md", entry.id))
    } else if let Some(id) = uri.strip_prefix("chronicle://texts/") {
        docs.join("texts").join(format!("{}.md", slugify(id)))
    } else if let Some(id) = uri.strip_prefix("chronicle://items/") {
        docs.join("items").join(format!("{}.md", slugify(id)))
    } else if let Some(id) = uri.strip_prefix("chronicle://attachments/") {
        docs.join("attachments").join(format!("{}.md", slugify(id)))
    } else {
        return Err(anyhow!("Unknown resource URI: {uri}"));
    };

    let text = std::fs::read_to_string(&path)?;
    Ok(json!({
        "contents": [{
            "uri": uri,
            "mimeType": "text/markdown",
            "text": text
        }]
    }))
}

pub(crate) fn prompt_definitions() -> Value {
    json!([
        {
            "name": "gm-start-session",
            "description": "Load full campaign continuity and start or resume a roleplay session cleanly across chats.",
            "arguments": [
                { "name": "place_id", "description": "Optional active place slug", "required": false }
            ]
        },
        {
            "name": "gm-turn-protocol",
            "description": "Strict GM adjudication loop ensuring zero hallucinated stats, equipment, weather, or timeline drift.",
            "arguments": []
        }
    ])
}

pub(crate) fn handle_prompt_get(params: Value) -> Result<Value> {
    let name = params
        .get("name")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow!("Missing prompt name"))?;
    match name {
        "gm-start-session" => {
            let place = params
                .get("arguments")
                .and_then(|a| a.get("place_id"))
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let place_hint = if place.is_empty() {
                String::new()
            } else {
                format!(" Focus on place_id='{place}'.")
            };
            Ok(json!({
                "description": "Start or resume a consistent campaign session",
                "messages": [{
                    "role": "user",
                    "content": {
                        "type": "text",
                        "text": format!(
                            "You are the Game Master using Chronicle. Call `campaign_status` and `get_scene_context` now to load the canonical world clock, season, active place, character sheets, knowledge graph, triggered lore, and active clocks.{place_hint} Summarize where we left off in 3-5 atmospheric sentences and prompt the player for their action. Never invent stats, equipment, or past events not backed by Chronicle."
                        )
                    }
                }]
            }))
        }
        "gm-turn-protocol" => Ok(json!({
            "description": "Strict GM turn consistency loop",
            "messages": [{
                "role": "user",
                "content": {
                    "type": "text",
                    "text": "On every roleplay turn: (1) Call `get_scene_context` with the player's latest action text to retrieve triggered lore, exact vitals, equipment, techniques, terrain/season effects, and graph relations. (2) If an outcome is uncertain, call `roll_dice` first before narrating. (3) Immediately commit every consequence using Chronicle mutation tools (`modify_character_resource`, `update_character_condition`, `update_character_equipment`, `move_character`, `update_place`, `advance_time`, `manage_clock`, `upsert_relation`, `log_event`). (4) Only then present vivid narrative prose that strictly reflects the committed state."
                }
            }]
        })),
        _ => Err(anyhow!("Unknown prompt: {name}")),
    }
}
