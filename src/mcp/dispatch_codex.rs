//! Tool handlers moved verbatim from the former `mcp.rs` monolith.
use super::*;

/// Handler for the `upsert_lore` tool (moved verbatim from the former
/// `mcp.rs` monolith dispatcher).
#[allow(unused_variables)]
pub(crate) fn tool_upsert_lore(
    engine: &CampaignEngine,
    name: &str,
    args: &Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    {
        let notes = opt_str(args, "notes").unwrap_or_default();
        let entry = LoreEntry {
            id: opt_str(args, "id").unwrap_or_default(),
            title: req_str(args, "title")?,
            category: opt_str(args, "category").unwrap_or_else(|| "world".to_string()),
            summary: opt_str(args, "summary").unwrap_or_default(),
            body: req_str(args, "body")?,
            keywords: opt_str_vec(args, "keywords"),
            tags: opt_str_vec(args, "tags"),
            visibility: opt_str(args, "visibility").unwrap_or_else(|| "public".to_string()),
            always_include: args
                .get("always_include")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
            related_ids: opt_str_vec(args, "related_ids"),
            created_at_world_time: String::new(),
            updated_at_world_time: String::new(),
        };
        let (saved, ev) = engine.upsert_lore(entry, &notes)?;
        let doc_path = engine
            .docs_dir()
            .join("lore")
            .join(slugify(&saved.category))
            .join(format!("{}.md", saved.id));
        Ok(json!({
            "event_seq": ev.seq,
            "doc_path": doc_path.display().to_string(),
            "lore": saved
        }))
    }
}

/// Handler for the `search_lore` tool (moved verbatim from the former
/// `mcp.rs` monolith dispatcher).
#[allow(unused_variables)]
pub(crate) fn tool_search_lore(
    engine: &CampaignEngine,
    name: &str,
    args: &Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    {
        let allow_secrets = allow_gm_secrets(args);
        if let Some(id) = opt_str(args, "lore_id") {
            let entry = engine.get_lore(&id)?;
            if !allow_secrets && entry.visibility.eq_ignore_ascii_case("gm_secret") {
                return Err(anyhow!(
                    "Lore entry '{}' is GM-secret and withheld under non-GM perspective.",
                    entry.id
                ));
            }
            let mut val = serde_json::to_value(&entry)?;
            if allow_secrets && entry.visibility.eq_ignore_ascii_case("gm_secret") {
                if let Some(obj) = val.as_object_mut() {
                    obj.insert(
                        "_gm_non_disclosure_seal".to_string(),
                        Value::String(GM_NON_DISCLOSURE_SEAL.to_string()),
                    );
                }
            }
            return Ok(val);
        }
        let filter: LoreSearchFilter = serde_json::from_value(args.clone())?;
        let mut entries = engine.search_lore_by(&filter)?;
        if !allow_secrets {
            entries.retain(|e| !e.visibility.eq_ignore_ascii_case("gm_secret"));
        }
        let has_secrets = entries
            .iter()
            .any(|e| e.visibility.eq_ignore_ascii_case("gm_secret"));
        let mut out = json!({ "count": entries.len(), "entries": entries });
        if allow_secrets && has_secrets {
            if let Some(obj) = out.as_object_mut() {
                obj.insert(
                    "_gm_non_disclosure_seal".to_string(),
                    Value::String(GM_NON_DISCLOSURE_SEAL.to_string()),
                );
            }
        }
        Ok(out)
    }
}

/// Handler for the `upsert_text` tool (moved verbatim from the former
/// `mcp.rs` monolith dispatcher).
#[allow(unused_variables)]
pub(crate) fn tool_upsert_text(
    engine: &CampaignEngine,
    name: &str,
    args: &Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    {
        let notes = opt_str(args, "notes").unwrap_or_default();
        let text = StoryText {
            id: opt_str(args, "id").unwrap_or_default(),
            title: req_str(args, "title")?,
            medium: opt_str(args, "medium").unwrap_or_else(|| "book".to_string()),
            subject: opt_str(args, "subject").unwrap_or_else(|| "history".to_string()),
            author: opt_str(args, "author").unwrap_or_default(),
            language: opt_str(args, "language").unwrap_or_else(|| "Common".to_string()),
            condition: opt_str(args, "condition").unwrap_or_else(|| "Intact".to_string()),
            read_status: opt_str(args, "read_status").unwrap_or_else(|| "undiscovered".to_string()),
            read_by: opt_str_vec(args, "read_by"),
            holder_or_location_id: opt_str(args, "holder_or_location_id"),
            summary: opt_str(args, "summary").unwrap_or_default(),
            content: req_str(args, "content")?,
            mechanics_or_unlocks: opt_str_vec(args, "mechanics_or_unlocks"),
            gm_notes: opt_str(args, "gm_notes").unwrap_or_default(),
            keywords: opt_str_vec(args, "keywords"),
            tags: opt_str_vec(args, "tags"),
            related_ids: opt_str_vec(args, "related_ids"),
            created_at_world_time: String::new(),
            updated_at_world_time: String::new(),
        };
        let (saved, ev) = engine.upsert_text(text, &notes)?;
        let doc_path = engine
            .docs_dir()
            .join("texts")
            .join(format!("{}.md", saved.id));
        Ok(json!({
            "event_seq": ev.seq,
            "doc_path": doc_path.display().to_string(),
            "text": saved
        }))
    }
}

/// Handler for the `get_text` tool (moved verbatim from the former
/// `mcp.rs` monolith dispatcher).
#[allow(unused_variables)]
pub(crate) fn tool_get_text(
    engine: &CampaignEngine,
    name: &str,
    args: &Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    {
        let allow_secrets = allow_gm_secrets(args);
        let id = req_str(args, "text_id")?;
        let event_limit = args
            .get("event_log_limit")
            .and_then(|v| v.as_u64())
            .map(|n| n as usize)
            .unwrap_or(10);
        let mut text = engine.get_text(&id)?;
        let had_gm_notes = !text.gm_notes.trim().is_empty();
        if !allow_secrets {
            redact_text_for_player(&mut text);
        }
        let mut events = engine.db().list_events_for_entity(&text.id)?;
        if !allow_secrets {
            events.retain(|e| !e.visibility.eq_ignore_ascii_case("gm_secret"));
        }
        let total_event_count = events.len();
        if event_limit > 0 && events.len() > event_limit {
            events = events.split_off(events.len() - event_limit);
        }
        let rels = engine.db().list_relations_for_entity(&text.id)?;
        let mut out = json!({
            "doc_path": engine.docs_dir().join("texts").join(format!("{}.md", text.id)).display().to_string(),
            "total_event_count": total_event_count,
            "text": text,
            "relations": rels,
            "event_log": events
        });
        if allow_secrets && had_gm_notes {
            if let Some(obj) = out.as_object_mut() {
                obj.insert(
                    "_gm_non_disclosure_seal".to_string(),
                    Value::String(GM_NON_DISCLOSURE_SEAL.to_string()),
                );
            }
        }
        Ok(out)
    }
}

/// Handler for the `record_text_reading` tool (moved verbatim from the former
/// `mcp.rs` monolith dispatcher).
#[allow(unused_variables)]
pub(crate) fn tool_record_text_reading(
    engine: &CampaignEngine,
    name: &str,
    args: &Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    {
        let text_id = req_str(args, "text_id")?;
        let reader_id = opt_str(args, "reader_id");
        let read_status = opt_str(args, "read_status");
        let holder = opt_str(args, "holder_or_location_id");
        let condition = opt_str(args, "condition");
        let notes = opt_str(args, "notes").unwrap_or_default();
        let (saved, ev) = engine.record_text_reading(
            &text_id,
            reader_id,
            read_status,
            holder,
            condition,
            &notes,
        )?;
        Ok(json!({
            "event_seq": ev.seq,
            "summary": ev.summary,
            "text": saved
        }))
    }
}

/// Handler for the `search_texts` tool (moved verbatim from the former
/// `mcp.rs` monolith dispatcher).
#[allow(unused_variables)]
pub(crate) fn tool_search_texts(
    engine: &CampaignEngine,
    name: &str,
    args: &Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    {
        let allow_secrets = allow_gm_secrets(args);
        if let Some(id) = opt_str(args, "text_id") {
            let mut text = engine.get_text(&id)?;
            let had_gm_notes = !text.gm_notes.trim().is_empty();
            if !allow_secrets {
                redact_text_for_player(&mut text);
            }
            let mut val = serde_json::to_value(&text)?;
            if allow_secrets && had_gm_notes {
                if let Some(obj) = val.as_object_mut() {
                    obj.insert(
                        "_gm_non_disclosure_seal".to_string(),
                        Value::String(GM_NON_DISCLOSURE_SEAL.to_string()),
                    );
                }
            }
            return Ok(val);
        }
        let filter: TextSearchFilter = serde_json::from_value(args.clone())?;
        let mut texts = engine.search_texts_by(&filter)?;
        let had_gm_notes = texts.iter().any(|t| !t.gm_notes.trim().is_empty());
        if !allow_secrets {
            for t in &mut texts {
                redact_text_for_player(t);
            }
        }
        let mut out = json!({ "count": texts.len(), "texts": texts });
        if allow_secrets && had_gm_notes {
            if let Some(obj) = out.as_object_mut() {
                obj.insert(
                    "_gm_non_disclosure_seal".to_string(),
                    Value::String(GM_NON_DISCLOSURE_SEAL.to_string()),
                );
            }
        }
        Ok(out)
    }
}

/// Handler for the `import_attachment` tool (moved verbatim from the former
/// `mcp.rs` monolith dispatcher).
#[allow(unused_variables)]
pub(crate) fn tool_import_attachment(
    engine: &CampaignEngine,
    name: &str,
    args: &Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    {
        let source_path = opt_str(args, "source_path");
        if !allow_local_file_import && source_path.is_some() {
            return Err(anyhow!(
                    "Reading arbitrary host files via `import_attachment.source_path` is disabled over HTTP for security. Pass inline `text_content` or `base64_content`, use `create_reference_doc`, or start Chronicle with `--allow-local-file-import`."
                ));
        }
        let req = ImportAttachmentRequest {
            id: opt_str(args, "id"),
            title: req_str(args, "title")?,
            source_path,
            text_content: opt_str(args, "text_content"),
            base64_content: opt_str(args, "base64_content"),
            filename: opt_str(args, "filename"),
            category: opt_str(args, "category"),
            mime_type: opt_str(args, "mime_type"),
            summary: opt_str(args, "summary").unwrap_or_default(),
            extracted_notes: opt_str(args, "extracted_notes").unwrap_or_default(),
            visibility: opt_str(args, "visibility"),
            keywords: opt_str_vec(args, "keywords"),
            tags: opt_str_vec(args, "tags"),
            related_ids: opt_str_vec(args, "related_ids"),
            notes: opt_str(args, "notes").unwrap_or_default(),
        };
        let (att, abs_path, ev) = engine.import_attachment(req)?;
        Ok(json!({
            "event_seq": ev.seq,
            "id": att.id,
            "reference_id": format!("attachment:{}", att.id),
            "mcp_uri": format!("chronicle://attachments/{}", att.id),
            "relative_path": att.relative_path,
            "absolute_path": abs_path.display().to_string(),
            "doc_card_path": engine.docs_dir().join("attachments").join(format!("{}.md", att.id)).display().to_string(),
            "attachment": att
        }))
    }
}

/// Handler for the `get_attachment` tool (moved verbatim from the former
/// `mcp.rs` monolith dispatcher).
#[allow(unused_variables)]
pub(crate) fn tool_get_attachment(
    engine: &CampaignEngine,
    name: &str,
    args: &Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    {
        let id = req_str(args, "attachment_id")?;
        let allow_secrets = allow_gm_secrets(args);
        let include_text = args
            .get("include_text_content")
            .and_then(|v| v.as_bool())
            .unwrap_or(true);
        let offset_chars = args
            .get("offset_chars")
            .and_then(|v| v.as_u64())
            .unwrap_or(0) as usize;
        let max_chars = args
            .get("max_chars")
            .and_then(|v| v.as_u64())
            .map(|n| n as usize)
            .unwrap_or(6000);
        let event_limit = args
            .get("event_log_limit")
            .and_then(|v| v.as_u64())
            .map(|n| n as usize)
            .unwrap_or(10);
        let att = engine.get_attachment(&id)?;
        if !allow_secrets && att.visibility.eq_ignore_ascii_case("gm_secret") {
            bail!(
                "Attachment '{id}' is GM-secret. Pass perspective='gm' or \
                     include_gm_secrets=true to inspect it."
            );
        }
        let abs_path = engine.attachment_file_path(&att);
        let mut events = engine.db().list_events_for_entity(&att.id)?;
        let total_event_count = events.len();
        if event_limit > 0 && events.len() > event_limit {
            events = events.split_off(events.len() - event_limit);
        }
        let rels = engine.db().list_relations_for_entity(&att.id)?;
        let ext_is_text = abs_path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| {
                matches!(
                    e.to_lowercase().as_str(),
                    "md" | "markdown"
                        | "txt"
                        | "json"
                        | "yaml"
                        | "yml"
                        | "toml"
                        | "csv"
                        | "tsv"
                        | "xml"
                        | "html"
                        | "htm"
                        | "rst"
                        | "log"
                        | "ini"
                        | "cfg"
                )
            })
            .unwrap_or(false);
        let is_text_mime = att.mime_type.starts_with("text/")
            || att.mime_type == "application/json"
            || att.mime_type == "application/xml"
            || att.mime_type == "application/x-yaml"
            || ext_is_text;
        let mut text_total_chars: Option<usize> = None;
        let mut text_has_more = false;
        let mut text_next_offset: Option<usize> = None;
        let text_content = if include_text && is_text_mime {
            std::fs::read_to_string(&abs_path).ok().map(|full| {
                let total = full.chars().count();
                text_total_chars = Some(total);
                if max_chars == 0 && offset_chars == 0 {
                    full
                } else {
                    let safe_off = offset_chars.min(total);
                    let take_n = if max_chars == 0 { total } else { max_chars };
                    let slice: String = full.chars().skip(safe_off).take(take_n).collect();
                    let next = safe_off + slice.chars().count();
                    if next < total {
                        text_has_more = true;
                        text_next_offset = Some(next);
                    }
                    slice
                }
            })
        } else {
            None
        };
        Ok(json!({
            "id": att.id,
            "reference_id": format!("attachment:{}", att.id),
            "mcp_uri": format!("chronicle://attachments/{}", att.id),
            "relative_path": att.relative_path,
            "absolute_path": abs_path.display().to_string(),
            "total_event_count": total_event_count,
            "attachment": att,
            "verbatim": true,
            "text_content": text_content,
            "text_offset_chars": offset_chars,
            "text_total_chars": text_total_chars,
            "text_has_more": text_has_more,
            "text_next_offset_chars": text_next_offset,
            "relations": rels,
            "event_log": events
        }))
    }
}

/// Handler for the `read_campaign_file` tool (moved verbatim from the former
/// `mcp.rs` monolith dispatcher).
#[allow(unused_variables)]
pub(crate) fn tool_read_campaign_file(
    engine: &CampaignEngine,
    name: &str,
    args: &Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    {
        let target = if args.get("list").and_then(|v| v.as_bool()).unwrap_or(false) {
            "list".to_string()
        } else if let Some(t) = opt_str(args, "target") {
            t
        } else if let Some(aid) = opt_str(args, "attachment_id") {
            format!("attachment:{aid}")
        } else if let Some(tid) = opt_str(args, "text_id") {
            format!("text:{tid}")
        } else if let Some(lid) = opt_str(args, "lore_id") {
            format!("lore:{lid}")
        } else if let Some(dp) = opt_str(args, "doc_path") {
            format!("doc:{dp}")
        } else {
            "list".to_string()
        };
        let offset_chars = args
            .get("offset_chars")
            .and_then(|v| v.as_u64())
            .unwrap_or(0) as usize;
        let chunk_chars = args
            .get("chunk_chars")
            .and_then(|v| v.as_u64())
            .unwrap_or(6000) as usize;
        let gm_override = args
            .get("gm_override")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        engine.read_campaign_file_chunk(&target, offset_chars, chunk_chars, gm_override)
    }
}

/// Handler for the `search_attachments` tool (moved verbatim from the former
/// `mcp.rs` monolith dispatcher).
#[allow(unused_variables)]
pub(crate) fn tool_search_attachments(
    engine: &CampaignEngine,
    name: &str,
    args: &Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    {
        let allow_secrets = allow_gm_secrets(args);
        if let Some(id) = opt_str(args, "attachment_id") {
            let att = engine.get_attachment(&id)?;
            if !allow_secrets && att.visibility.eq_ignore_ascii_case("gm_secret") {
                bail!(
                    "Attachment '{id}' is GM-secret. Pass perspective='gm' or \
                         include_gm_secrets=true to inspect it."
                );
            }
            return Ok(serde_json::to_value(att)?);
        }
        let filter: AttachmentSearchFilter = serde_json::from_value(args.clone())?;
        let atts = engine.search_attachments_by(&filter)?;
        let atts = if allow_secrets {
            atts
        } else {
            atts.into_iter()
                .filter(|a| !a.visibility.eq_ignore_ascii_case("gm_secret"))
                .collect()
        };
        Ok(json!({ "count": atts.len(), "attachments": atts }))
    }
}

/// Handler for the `create_reference_doc` tool (moved verbatim from the former
/// `mcp.rs` monolith dispatcher).
#[allow(unused_variables)]
pub(crate) fn tool_create_reference_doc(
    engine: &CampaignEngine,
    name: &str,
    args: &Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    {
        let title = req_str(args, "title")?;
        let content = req_str(args, "content")?;
        let append = args
            .get("append")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let (att, abs_path, ev) = engine.create_reference_doc(
            opt_str(args, "id"),
            title,
            opt_str(args, "filename"),
            content,
            append,
            opt_str(args, "category"),
            opt_str(args, "summary").unwrap_or_default(),
            opt_str(args, "extracted_notes").unwrap_or_default(),
            opt_str(args, "visibility"),
            opt_str_vec(args, "keywords"),
            opt_str_vec(args, "tags"),
            opt_str_vec(args, "related_ids"),
            opt_str(args, "notes").unwrap_or_default(),
        )?;
        Ok(json!({
            "event_seq": ev.seq,
            "id": att.id,
            "reference_id": format!("attachment:{}", att.id),
            "mcp_uri": format!("chronicle://attachments/{}", att.id),
            "relative_path": att.relative_path,
            "absolute_path": abs_path.display().to_string(),
            "attachment": att
        }))
    }
}

/// Handler for the `upsert_item` tool (moved verbatim from the former
/// `mcp.rs` monolith dispatcher).
#[allow(unused_variables)]
pub(crate) fn tool_upsert_item(
    engine: &CampaignEngine,
    name: &str,
    args: &Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    {
        let notes = opt_str(args, "notes").unwrap_or_default();
        let mut garment_measurements = std::collections::BTreeMap::new();
        if let Some(obj) = args.get("garment_measurements").and_then(|v| v.as_object()) {
            for (k, v) in obj {
                let nk = crate::autonomy::normalize_measurement_key(k);
                let vs = v
                    .as_str()
                    .map(|s| s.trim().to_string())
                    .unwrap_or_else(|| v.to_string());
                if !nk.is_empty() && !vs.is_empty() {
                    garment_measurements.insert(nk, vs);
                }
            }
        }
        let item = CatalogItem {
            id: opt_str(args, "id").unwrap_or_default(),
            name: req_str(args, "name")?,
            item_type: opt_str(args, "item_type").unwrap_or_else(|| "gear".to_string()),
            rarity_or_tier: opt_str(args, "rarity_or_tier").unwrap_or_default(),
            slot: opt_str(args, "slot"),
            quantity: args.get("quantity").and_then(|v| v.as_i64()).unwrap_or(1),
            equipped: args
                .get("equipped")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
            condition_or_durability: opt_str(args, "condition_or_durability")
                .unwrap_or_else(|| "Intact".to_string()),
            origin_and_maker: opt_str(args, "origin_and_maker").unwrap_or_default(),
            previous_owners: opt_str_vec(args, "previous_owners"),
            current_holder_id: opt_str(args, "current_holder_id"),
            significance: opt_str(args, "significance").unwrap_or_default(),
            properties_and_effects: opt_str(args, "properties_and_effects").unwrap_or_default(),
            description: opt_str(args, "description").unwrap_or_default(),
            linked_text_id: opt_str(args, "linked_text_id"),
            gm_notes: opt_str(args, "gm_notes").unwrap_or_default(),
            keywords: opt_str_vec(args, "keywords"),
            tags: opt_str_vec(args, "tags"),
            related_ids: opt_str_vec(args, "related_ids"),
            garment_measurements,
            garment_cut: opt_str(args, "garment_cut").unwrap_or_default(),
            garment_taper: opt_str(args, "garment_taper").unwrap_or_default(),
            created_at_world_time: String::new(),
            updated_at_world_time: String::new(),
        };
        let weight_kg = args.get("weight_kg").and_then(|v| v.as_f64());
        let base_value = args
            .get("base_value")
            .or_else(|| args.get("unit_value"))
            .and_then(|v| v.as_i64());
        let currency = opt_str(args, "currency");
        let volume_liters = args.get("volume_liters").and_then(|v| v.as_f64());
        let (saved, ev) = engine.upsert_catalog_item(item, &notes)?;
        let mut cascades = Vec::new();
        if let Some(c) = engine.sync_item_economics_fields(
            &saved.name,
            weight_kg,
            base_value,
            currency.as_deref(),
            volume_liters,
        ) {
            cascades.push(c);
        }
        let mut out = json!({
            "event_seq": ev.seq,
            "doc_path": engine.docs_dir().join("items").join(format!("{}.md", saved.id)).display().to_string(),
            "item": saved
        });
        if !cascades.is_empty() {
            out["_cascades"] = json!(cascades);
        }
        Ok(out)
    }
}

/// Handler for the `get_item` tool (moved verbatim from the former
/// `mcp.rs` monolith dispatcher).
#[allow(unused_variables)]
pub(crate) fn tool_get_item(
    engine: &CampaignEngine,
    name: &str,
    args: &Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    {
        let id = req_str(args, "item_id")?;
        let allow_secrets = allow_gm_secrets(args);
        let event_limit = args
            .get("event_log_limit")
            .and_then(|v| v.as_u64())
            .map(|n| n as usize)
            .unwrap_or(10);
        let mut item = engine.get_catalog_item(&id)?;
        if !allow_secrets {
            item.gm_notes.clear();
        }
        let mut histories = engine.db().list_histories_for_entity(&item.id)?;
        if !allow_secrets {
            redact_histories_for_player(&mut histories);
        }
        let mut events = if allow_secrets {
            engine.db().list_events_for_entity(&item.id)?
        } else {
            engine
                .db()
                .list_events_for_entity(&item.id)?
                .into_iter()
                .filter(|e| !e.visibility.eq_ignore_ascii_case("gm_secret"))
                .collect()
        };
        let total_event_count = events.len();
        if event_limit > 0 && events.len() > event_limit {
            events = events.split_off(events.len() - event_limit);
        }
        let mut rels = engine.db().list_relations_for_entity(&item.id)?;
        if !allow_secrets {
            redact_relations_for_player(&mut rels);
        }
        Ok(json!({
            "doc_path": engine.docs_dir().join("items").join(format!("{}.md", item.id)).display().to_string(),
            "total_event_count": total_event_count,
            "item": item,
            "histories": histories,
            "relations": rels,
            "event_log": events
        }))
    }
}

/// Handler for the `transfer_catalog_item` tool (moved verbatim from the former
/// `mcp.rs` monolith dispatcher).
#[allow(unused_variables)]
pub(crate) fn tool_transfer_catalog_item(
    engine: &CampaignEngine,
    name: &str,
    args: &Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    {
        let item_id = req_str(args, "item_id")?;
        let to_holder = opt_str(args, "to_holder_id");
        let equipped = args.get("equipped").and_then(|v| v.as_bool());
        let condition = opt_str(args, "condition_or_durability");
        let notes = opt_str(args, "notes").unwrap_or_default();
        let (saved, ev) =
            engine.transfer_catalog_item(&item_id, to_holder, equipped, condition, &notes)?;
        Ok(json!({
            "event_seq": ev.seq,
            "summary": ev.summary,
            "item": saved
        }))
    }
}

/// Handler for the `search_items` tool (moved verbatim from the former
/// `mcp.rs` monolith dispatcher).
#[allow(unused_variables)]
pub(crate) fn tool_search_items(
    engine: &CampaignEngine,
    name: &str,
    args: &Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    {
        let allow_secrets = allow_gm_secrets(args);
        if let Some(id) = opt_str(args, "item_id") {
            let mut item = engine.get_catalog_item(&id)?;
            if !allow_secrets {
                item.gm_notes.clear();
            }
            return Ok(serde_json::to_value(item)?);
        }
        let filter: ItemSearchFilter = serde_json::from_value(args.clone())?;
        let mut items = engine.search_items_by(&filter)?;
        if !allow_secrets {
            for it in items.iter_mut() {
                it.gm_notes.clear();
            }
        }
        let all_items = engine.db().list_catalog_items()?;
        let tag_facets = crate::search::compute_catalog_tag_facets(&all_items);
        Ok(json!({
            "count": items.len(),
            "total_catalog_count": all_items.len(),
            "tag_facets": tag_facets,
            "items": items
        }))
    }
}

/// Handler for the `search_inventory` tool (moved verbatim from the former
/// `mcp.rs` monolith dispatcher).
#[allow(unused_variables)]
pub(crate) fn tool_search_inventory(
    engine: &CampaignEngine,
    name: &str,
    args: &Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    {
        let filter: crate::search::InventorySearchFilter = serde_json::from_value(args.clone())?;
        let res = engine.search_inventory(&filter)?;
        Ok(serde_json::to_value(res)?)
    }
}

/// Handler for the `tag_catalog_item` tool (moved verbatim from the former
/// `mcp.rs` monolith dispatcher).
#[allow(unused_variables)]
pub(crate) fn tool_tag_catalog_item(
    engine: &CampaignEngine,
    name: &str,
    args: &Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    {
        let item_id = req_str(args, "item_id").or_else(|_| req_str(args, "id"))?;
        let add_t = opt_str_vec(args, "add_tags");
        let rem_t = opt_str_vec(args, "remove_tags");
        let rep_t = args
            .get("set_tags")
            .or_else(|| args.get("replace_tags"))
            .or_else(|| {
                if add_t.is_empty() && rem_t.is_empty() {
                    args.get("tags")
                } else {
                    None
                }
            })
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|x| x.as_str().map(|s| s.to_string()))
                    .collect::<Vec<_>>()
            });
        let reason = opt_str(args, "reason")
            .or_else(|| opt_str(args, "notes"))
            .unwrap_or_default();
        let (saved, ev) =
            engine.update_catalog_item_tags(&item_id, add_t, rem_t, rep_t, &reason)?;
        Ok(json!({
            "event_seq": ev.seq,
            "summary": ev.summary,
            "item": saved
        }))
    }
}

/// Handler for the `add_entity_history` tool (moved verbatim from the former
/// `mcp.rs` monolith dispatcher).
#[allow(unused_variables)]
pub(crate) fn tool_add_entity_history(
    engine: &CampaignEngine,
    name: &str,
    args: &Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    {
        let entry = EntityHistoryEntry {
            id: 0,
            entity_id: req_str(args, "entity_id")?,
            entity_kind: opt_str(args, "entity_kind").unwrap_or_else(|| "place".to_string()),
            era_or_date: opt_str(args, "era_or_date").unwrap_or_default(),
            sort_order: args.get("sort_order").and_then(|v| v.as_i64()).unwrap_or(0),
            title: req_str(args, "title")?,
            details: req_str(args, "details")?,
            significance: opt_str(args, "significance").unwrap_or_default(),
            related_ids: opt_str_vec(args, "related_ids"),
            visibility: opt_str(args, "visibility").unwrap_or_else(|| "public".to_string()),
            recorded_at_world_time: String::new(),
        };
        let (saved, ev) = engine.add_entity_history(entry)?;
        Ok(json!({
            "event_seq": ev.seq,
            "summary": ev.summary,
            "history": saved
        }))
    }
}

/// Handler for the `search_histories` tool (moved verbatim from the former
/// `mcp.rs` monolith dispatcher).
#[allow(unused_variables)]
pub(crate) fn tool_search_histories(
    engine: &CampaignEngine,
    name: &str,
    args: &Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    {
        let allow_secrets = allow_gm_secrets(args);
        let filter: HistorySearchFilter = serde_json::from_value(args.clone())?;
        let mut histories = engine.search_histories_by(&filter)?;
        if !allow_secrets {
            redact_histories_for_player(&mut histories);
        }
        Ok(json!({ "count": histories.len(), "histories": histories }))
    }
}

/// Handler for the `get_lore` tool (moved verbatim from the former
/// `mcp.rs` monolith dispatcher).
#[allow(unused_variables)]
pub(crate) fn tool_get_lore(
    engine: &CampaignEngine,
    name: &str,
    args: &Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    {
        let allow_secrets = allow_gm_secrets(args);
        let id = slugify(&req_str(args, "lore_id")?);
        let lore = engine
            .db()
            .get_lore(&id)?
            .ok_or_else(|| anyhow!("Lore entry '{id}' not found"))?;
        if !allow_secrets && lore.visibility.eq_ignore_ascii_case("gm_secret") {
            return Err(anyhow!(
                "Lore entry '{}' is GM-secret and withheld under non-GM perspective.",
                lore.id
            ));
        }
        let mut histories = engine.db().list_histories_for_entity(&lore.id)?;
        let mut rels = engine.db().list_relations_for_entity(&lore.id)?;
        let mut events = engine.db().list_events_for_entity(&lore.id)?;
        if !allow_secrets {
            redact_histories_for_player(&mut histories);
            redact_relations_for_player(&mut rels);
            redact_events_for_player(&mut events);
        }
        let mut out = json!({
            "doc_path": engine
                .docs_dir()
                .join("lore")
                .join(slugify(&lore.category))
                .join(format!("{}.md", lore.id))
                .display()
                .to_string(),
            "lore": lore,
            "histories": histories,
            "relations": rels,
            "event_log": events
        });
        if allow_secrets && lore.visibility.eq_ignore_ascii_case("gm_secret") {
            if let Some(obj) = out.as_object_mut() {
                obj.insert(
                    "_gm_non_disclosure_seal".to_string(),
                    Value::String(GM_NON_DISCLOSURE_SEAL.to_string()),
                );
            }
        }
        Ok(out)
    }
}

/// Handler for the `update_attachment` tool (moved verbatim from the former
/// `mcp.rs` monolith dispatcher).
#[allow(unused_variables)]
pub(crate) fn tool_update_attachment(
    engine: &CampaignEngine,
    name: &str,
    args: &Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    {
        let req: UpdateAttachmentRequest = serde_json::from_value(args.clone())?;
        let (att, ev) = update_attachment_metadata(engine, req)?;
        Ok(json!({
            "event_seq": ev.seq,
            "summary": ev.summary,
            "attachment": att
        }))
    }
}
