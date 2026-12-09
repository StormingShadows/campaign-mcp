//! `engine::codex` — moved verbatim from the former `engine.rs` monolith.
use super::*;

impl CampaignEngine {
    /// Reads any campaign attachment, story text, lore entry, or compiled doc verbatim in exact
    /// UTF-8 character chunks (zero compression, zero summarization, strictly confined inside `<campaign>/`).
    pub fn read_campaign_file_chunk(
        &self,
        target: &str,
        offset_chars: usize,
        chunk_chars: usize,
        gm_override: bool,
    ) -> Result<serde_json::Value> {
        let t = target.trim();
        let docs_root = self.docs_dir();

        if t.is_empty() || t.eq_ignore_ascii_case("list") {
            let atts: Vec<serde_json::Value> = self
                .db
                .list_attachments()?
                .into_iter()
                .filter(|a| gm_override || !a.visibility.eq_ignore_ascii_case("gm_secret"))
                .map(|a| {
                    serde_json::json!({
                        "target": format!("attachment:{}", a.id),
                        "title": a.title,
                        "mime_type": a.mime_type,
                        "relative_path": a.relative_path,
                        "size_bytes": a.size_bytes
                    })
                })
                .collect();
            let texts: Vec<serde_json::Value> = self
                .db
                .list_texts()?
                .into_iter()
                .map(|tx| {
                    let unread = matches!(
                        tx.read_status.trim().to_ascii_lowercase().as_str(),
                        "undiscovered" | "discovered_unread"
                    );
                    serde_json::json!({
                        "target": format!("text:{}", tx.id),
                        "title": tx.title,
                        "read_status": tx.read_status,
                        "chars": if !gm_override && unread { 0 } else { tx.content.chars().count() }
                    })
                })
                .collect();
            let mut doc_files = Vec::new();
            fn collect_docs(base: &Path, dir: &Path, include_gm: bool, out: &mut Vec<String>) {
                if let Ok(rd) = std::fs::read_dir(dir) {
                    for entry in rd.flatten() {
                        let p = entry.path();
                        if !include_gm {
                            if let Ok(rel) = p.strip_prefix(base) {
                                let rel_s = rel.to_string_lossy().replace('\\', "/");
                                if rel_s == "gm" || rel_s.starts_with("gm/") {
                                    continue;
                                }
                            }
                        }
                        if p.is_dir() {
                            collect_docs(base, &p, include_gm, out);
                        } else if let Ok(rel) = p.strip_prefix(base) {
                            out.push(format!("doc:{}", rel.to_string_lossy().replace('\\', "/")));
                        }
                    }
                }
            }
            collect_docs(&docs_root, &docs_root, gm_override, &mut doc_files);
            doc_files.sort();
            return Ok(serde_json::json!({
                "mode": "list",
                "attachments": atts,
                "texts": texts,
                "docs": doc_files
            }));
        }

        let effective_chunk = chunk_chars.clamp(500, 16000);
        let (resolved_target, title, mime_type, full_text) = if let Some(att_id) = t
            .strip_prefix("attachment:")
            .or_else(|| t.strip_prefix("chronicle://attachments/"))
        {
            let att = self.get_attachment(att_id)?;
            if !gm_override && att.visibility.eq_ignore_ascii_case("gm_secret") {
                bail!(
                    "Attachment '{}' is GM-secret. Pass `gm_override: true` for GM-only inspection.",
                    att.id
                );
            }
            let abs_path = self.attachment_file_path(&att);
            let raw = std::fs::read(&abs_path)
                .with_context(|| format!("Attachment file missing: {}", abs_path.display()))?;
            let text = String::from_utf8(raw).map_err(|_| {
                anyhow!(
                    "Attachment '{}' ({}) is binary and not UTF-8 text; inspect metadata via get_attachment.",
                    att.id,
                    att.mime_type
                )
            })?;
            (
                format!("attachment:{}", att.id),
                att.title,
                att.mime_type,
                text,
            )
        } else if let Some(text_id) = t
            .strip_prefix("text:")
            .or_else(|| t.strip_prefix("chronicle://texts/"))
        {
            let tx = self.get_text(text_id)?;
            if !gm_override
                && matches!(
                    tx.read_status.as_str(),
                    "undiscovered" | "discovered_unread"
                )
            {
                bail!(
                    "Text '{}' has read_status '{}'. Record reading via `record_text_reading` first (or pass `gm_override: true` for GM-only inspection).",
                    tx.id,
                    tx.read_status
                );
            }
            (
                format!("text:{}", tx.id),
                tx.title,
                "text/markdown".to_string(),
                tx.content,
            )
        } else if let Some(lore_id) = t
            .strip_prefix("lore:")
            .or_else(|| t.strip_prefix("chronicle://lore/"))
        {
            let l = self.get_lore(lore_id)?;
            if !gm_override && l.visibility.eq_ignore_ascii_case("gm_secret") {
                bail!(
                    "Lore '{}' is GM-secret. Pass `gm_override: true` for GM-only inspection.",
                    l.id
                );
            }
            (
                format!("lore:{}", l.id),
                l.title,
                "text/markdown".to_string(),
                l.body,
            )
        } else {
            // Campaign-relative docs path (`doc:...` or `docs/...` or bare relative path under docs/)
            let rel_raw = t
                .strip_prefix("doc:")
                .or_else(|| t.strip_prefix("docs/"))
                .or_else(|| t.strip_prefix("docs\\"))
                .unwrap_or(t)
                .replace('\\', "/");
            if rel_raw.contains("..") || rel_raw.starts_with('/') || rel_raw.contains(':') {
                bail!(
                    "Invalid doc path '{t}': path traversal or absolute paths are not permitted."
                );
            }
            // Block the private `docs/gm/` mirror completely unless `gm_override` is enabled.
            if !gm_override && (rel_raw == "gm" || rel_raw.starts_with("gm/")) {
                bail!(
                    "Access denied: GM mirror 'docs/{rel_raw}' is GM-only. Pass `gm_override: true` for GM-only inspection."
                );
            }
            // Compiled lore docs embed the full (possibly GM-secret) body: enforce the
            // same GM-only wall as the `lore:` target for `doc:lore/<cat>/<id>.md` paths.
            if !gm_override {
                if let Some(rest) = rel_raw.strip_prefix("lore/") {
                    if let Some(stem) = rest.strip_suffix(".md") {
                        let lore_id = stem.rsplit('/').next().unwrap_or(stem);
                        if let Ok(Some(l)) = self.db.get_lore(lore_id) {
                            if l.visibility.eq_ignore_ascii_case("gm_secret") {
                                bail!(
                                    "Lore '{}' is GM-secret. Pass `gm_override: true` for GM-only inspection.",
                                    l.id
                                );
                            }
                        }
                    }
                }
                if let Some(rest) = rel_raw.strip_prefix("attachments/") {
                    let stem = rest
                        .strip_prefix("files/")
                        .unwrap_or(rest)
                        .split('.')
                        .next()
                        .unwrap_or(rest);
                    if let Ok(Some(att)) = self.db.get_attachment(stem) {
                        if att.visibility.eq_ignore_ascii_case("gm_secret") {
                            bail!(
                                "Attachment '{}' is GM-secret. Pass `gm_override: true` for GM-only inspection.",
                                att.id
                            );
                        }
                    }
                }
            }
            let cand = docs_root.join(&rel_raw);
            let canon_root = std::fs::canonicalize(&docs_root).with_context(|| {
                format!("Campaign docs directory missing: {}", docs_root.display())
            })?;
            let canon_file = std::fs::canonicalize(&cand)
                .with_context(|| format!("Campaign doc not found: docs/{rel_raw}"))?;
            if !canon_file.starts_with(&canon_root) {
                bail!("Access denied: '{t}' resolves outside campaign docs directory.");
            }
            let raw = std::fs::read(&canon_file)?;
            let text = String::from_utf8(raw).map_err(|_| {
                anyhow!("File 'docs/{rel_raw}' is binary and cannot be read as UTF-8 text.")
            })?;
            (
                format!("doc:{rel_raw}"),
                rel_raw,
                "text/markdown".to_string(),
                text,
            )
        };

        let total_chars = full_text.chars().count();
        let total_chunks = if total_chars == 0 {
            1
        } else {
            total_chars.div_ceil(effective_chunk)
        };
        let safe_offset = offset_chars.min(total_chars);
        let content: String = full_text
            .chars()
            .skip(safe_offset)
            .take(effective_chunk)
            .collect();
        let returned_chars = content.chars().count();
        let next_offset = safe_offset + returned_chars;
        let has_more = next_offset < total_chars;
        let chunk_index = (safe_offset / effective_chunk) + 1;

        let mut out = serde_json::json!({
            "verbatim": true,
            "target": resolved_target,
            "title": title,
            "mime_type": mime_type,
            "offset_chars": safe_offset,
            "returned_chars": returned_chars,
            "total_chars": total_chars,
            "chunk_index": chunk_index,
            "total_chunks": total_chunks,
            "has_more": has_more,
            "next_offset_chars": if has_more { serde_json::json!(next_offset) } else { serde_json::Value::Null },
            "content": content
        });
        if has_more {
            out["next_call"] = serde_json::json!({
                "target": resolved_target,
                "offset_chars": next_offset,
                "chunk_chars": effective_chunk
            });
        }
        Ok(out)
    }

    pub fn upsert_lore(
        &self,
        mut entry: LoreEntry,
        notes: &str,
    ) -> Result<(LoreEntry, WorldEvent)> {
        if entry.id.trim().is_empty() {
            entry.id = slugify(&entry.title);
        } else {
            entry.id = slugify(&entry.id);
        }
        if entry.category.trim().is_empty() {
            entry.category = "world".to_string();
        }
        entry.related_ids = entry.related_ids.into_iter().map(|s| slugify(&s)).collect();

        let meta = self.db.get_campaign_meta()?;
        let now_world = meta.clock.format_short();
        let existing = self.db.get_lore(&entry.id)?;
        // M2: before-image for rollback restore (updates only; creations are
        // already unwound by the event deletion pass).
        let old_snapshot = existing.as_ref().map(serde_json::to_string).transpose()?;
        let action = if let Some(ex) = existing {
            entry.created_at_world_time = ex.created_at_world_time;
            entry.updated_at_world_time = now_world;
            "updated"
        } else {
            entry.created_at_world_time = now_world.clone();
            entry.updated_at_world_time = now_world;
            "created"
        };

        self.db.upsert_lore(&entry)?;
        let mut affected = vec![entry.id.clone()];
        affected.extend(entry.related_ids.clone());

        let summary = format!(
            "Lore '{}' [{}] {}{}",
            entry.title,
            entry.category,
            action,
            if notes.is_empty() {
                String::new()
            } else {
                format!(" — {notes}")
            }
        );
        let ev = self.db.append_event_causal(
            None,
            affected,
            summary,
            EventPayload::LoreRecorded {
                lore_id: entry.id.clone(),
                action: action.to_string(),
                notes: notes.to_string(),
            },
            EventCausalMeta {
                actor_id: None,
                causal_event_ids: vec![],
                visibility: entry.visibility.clone(),
            },
        )?;
        if let Some(json) = old_snapshot {
            self.db
                .save_entity_snapshot(ev.seq, "lore", &entry.id, &json)?;
        }
        self.maybe_compile()?;
        Ok((entry, ev))
    }

    pub fn get_lore(&self, id: &str) -> Result<LoreEntry> {
        let slug = slugify(id);
        self.db
            .get_lore(&slug)?
            .ok_or_else(|| anyhow!("Lore entry '{slug}' not found"))
    }

    pub fn search_lore(&self, query: &str, limit: usize) -> Result<Vec<LoreEntry>> {
        self.db.search_lore_fts(query, limit)
    }

    pub fn upsert_text(&self, mut text: StoryText, notes: &str) -> Result<(StoryText, WorldEvent)> {
        if text.id.trim().is_empty() {
            text.id = slugify(&text.title);
        } else {
            text.id = slugify(&text.id);
        }
        if text.medium.trim().is_empty() {
            text.medium = "book".to_string();
        }
        if text.subject.trim().is_empty() {
            text.subject = "history".to_string();
        }
        if text.language.trim().is_empty() {
            text.language = "Common".to_string();
        }
        if text.condition.trim().is_empty() {
            text.condition = "Intact".to_string();
        }
        if text.read_status.trim().is_empty() {
            text.read_status = "undiscovered".to_string();
        }
        text.read_by = text
            .read_by
            .into_iter()
            .map(|r| resolve_character_id(&self.db, &r).unwrap_or_else(|_| slugify(&r)))
            .collect();
        if let Some(ref loc) = text.holder_or_location_id {
            if !loc.trim().is_empty() {
                let resolved = resolve_character_id(&self.db, loc)
                    .or_else(|_| resolve_place_id(&self.db, loc))
                    .unwrap_or_else(|_| slugify(loc));
                text.holder_or_location_id = Some(resolved);
            } else {
                text.holder_or_location_id = None;
            }
        }
        text.related_ids = text.related_ids.into_iter().map(|s| slugify(&s)).collect();

        let meta = self.db.get_campaign_meta()?;
        let now_world = meta.clock.format_short();
        let existing = self.db.get_text(&text.id)?;
        // M2: before-image for rollback restore (updates only; creations are
        // already unwound by the event deletion pass).
        let old_snapshot = existing.as_ref().map(serde_json::to_string).transpose()?;
        let action = if let Some(ex) = existing {
            text.created_at_world_time = ex.created_at_world_time;
            text.updated_at_world_time = now_world;
            "updated"
        } else {
            text.created_at_world_time = now_world.clone();
            text.updated_at_world_time = now_world;
            "cataloged"
        };

        self.db.upsert_text(&text)?;
        let mut affected = vec![text.id.clone()];
        if let Some(ref h) = text.holder_or_location_id {
            affected.push(h.clone());
        }
        affected.extend(text.related_ids.clone());

        let summary = format!(
            "Text '{}' ({}, {}) {}{}",
            text.title,
            text.medium,
            text.subject,
            action,
            if notes.is_empty() {
                String::new()
            } else {
                format!(" — {notes}")
            }
        );
        let ev = self.db.append_event(
            text.holder_or_location_id.clone(),
            affected,
            summary,
            EventPayload::TextRecorded {
                text_id: text.id.clone(),
                action: action.to_string(),
                notes: notes.to_string(),
            },
        )?;
        if let Some(json) = old_snapshot {
            self.db
                .save_entity_snapshot(ev.seq, "text", &text.id, &json)?;
        }

        // Automatically keep physical books, manuals, scrolls, records, etc. synced as carryable CatalogItems!
        if is_carryable_text_medium(&text.medium) {
            self.sync_text_as_carryable_item(&text)?;
        }

        self.maybe_compile()?;
        Ok((text, ev))
    }

    pub fn get_text(&self, id: &str) -> Result<StoryText> {
        let slug = slugify(id);
        self.db
            .get_text(&slug)?
            .ok_or_else(|| anyhow!("Book/Scroll text '{slug}' not found"))
    }

    #[allow(clippy::too_many_arguments)]
    pub fn record_text_reading(
        &self,
        text_id: &str,
        reader_id: Option<String>,
        new_read_status: Option<String>,
        new_holder_or_location_id: Option<String>,
        new_condition: Option<String>,
        notes: &str,
    ) -> Result<(StoryText, WorldEvent)> {
        let mut text = self.get_text(text_id)?;
        let meta = self.db.get_campaign_meta()?;
        text.updated_at_world_time = meta.clock.format_short();

        let resolved_reader = match reader_id {
            Some(r) if !r.trim().is_empty() => {
                let cid = resolve_character_id(&self.db, &r).unwrap_or_else(|_| slugify(&r));
                if !text.read_by.contains(&cid) {
                    text.read_by.push(cid.clone());
                }
                Some(cid)
            }
            _ => None,
        };

        if let Some(ref st) = new_read_status {
            if !st.trim().is_empty() {
                text.read_status = st.clone();
            }
        } else if resolved_reader.is_some()
            && (text.read_status == "undiscovered" || text.read_status == "discovered_unread")
        {
            text.read_status = "read".to_string();
        }

        let prev_holder = text.holder_or_location_id.clone();
        let resolved_holder = match new_holder_or_location_id {
            Some(h) if !h.trim().is_empty() => {
                let hid = resolve_character_id(&self.db, &h)
                    .or_else(|_| resolve_place_id(&self.db, &h))
                    .unwrap_or_else(|_| slugify(&h));
                text.holder_or_location_id = Some(hid.clone());
                Some(hid)
            }
            _ => None,
        };

        if let Some(ref cond) = new_condition {
            if !cond.trim().is_empty() {
                text.condition = cond.clone();
            }
        }

        self.db.upsert_text(&text)?;

        let mut affected = vec![text.id.clone()];
        if let Some(ref r) = resolved_reader {
            affected.push(r.clone());
        }
        if let Some(ref h) = resolved_holder {
            affected.push(h.clone());
        }

        let mut parts = Vec::new();
        if let Some(ref r) = resolved_reader {
            parts.push(format!("studied by {r}"));
        }
        parts.push(format!("status: {}", text.read_status));
        if let Some(ref h) = resolved_holder {
            parts.push(format!("now at/held by {h}"));
        }
        if let Some(ref c) = new_condition {
            parts.push(format!("condition: {c}"));
        }

        let summary = format!(
            "Text '{}' ({}){}",
            text.title,
            parts.join(", "),
            if notes.is_empty() {
                String::new()
            } else {
                format!(" — {notes}")
            }
        );

        let ev = self.db.append_event(
            text.holder_or_location_id.clone(),
            affected,
            summary,
            EventPayload::TextStudied {
                text_id: text.id.clone(),
                reader_id: resolved_reader,
                read_status: Some(text.read_status.clone()),
                holder_or_location_id: resolved_holder.clone(),
                condition: new_condition,
                notes: notes.to_string(),
            },
        )?;

        // If the physical book/scroll/manual moved to a new holder, sync its carryable CatalogItem & character inventory!
        if is_carryable_text_medium(&text.medium) {
            if let Some(ref new_h) = resolved_holder {
                if prev_holder.as_deref() != Some(new_h.as_str()) {
                    let _ = self.sync_text_holder_transfer(&text, prev_holder.as_deref(), new_h);
                }
            } else {
                let _ = self.sync_text_as_carryable_item(&text);
            }
        }

        self.maybe_compile()?;
        Ok((text, ev))
    }

    pub fn search_texts_by(&self, filter: &TextSearchFilter) -> Result<Vec<StoryText>> {
        search_texts_filtered(&self.db, filter)
    }

    /// Copies a local file (via `source_path`) OR writes inline `text_content` / `base64_content`
    /// into `<campaign>/docs/attachments/files/`, indexes metadata + extracted notes in SQLite/FTS5,
    /// logs an event, compiles `docs/attachments/<id>.md`, and returns the addressable record.
    pub fn import_attachment(
        &self,
        req: ImportAttachmentRequest,
    ) -> Result<(StoryAttachment, PathBuf, WorldEvent)> {
        if req.title.trim().is_empty() {
            bail!("Attachment title cannot be empty");
        }

        let (bytes, inferred_filename, source_origin) = if let Some(ref src) = req.source_path {
            let src_path = Path::new(src);
            if !src_path.exists() {
                bail!("Source file not found: {}", src_path.display());
            }
            let data = std::fs::read(src_path)
                .with_context(|| format!("Failed to read source file {}", src_path.display()))?;
            let fname = req.filename.clone().unwrap_or_else(|| {
                src_path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("attachment.bin")
                    .to_string()
            });
            (data, fname, format!("copied from {}", src_path.display()))
        } else if let Some(ref b64) = req.base64_content {
            let data = decode_base64(b64)?;
            let fname = req
                .filename
                .clone()
                .unwrap_or_else(|| format!("{}.bin", slugify(&req.title)));
            (data, fname, "uploaded via base64".to_string())
        } else if let Some(ref txt) = req.text_content {
            let fname = req
                .filename
                .clone()
                .unwrap_or_else(|| format!("{}.md", slugify(&req.title)));
            (
                txt.as_bytes().to_vec(),
                fname,
                "saved inline text".to_string(),
            )
        } else {
            bail!("Must provide one of 'source_path', 'text_content', or 'base64_content'");
        };

        let id = match req.id {
            Some(ref raw) if !raw.trim().is_empty() => slugify(raw),
            _ => slugify(&req.title),
        };

        let ext = Path::new(&inferred_filename)
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| {
                e.chars()
                    .filter(|c| c.is_ascii_alphanumeric())
                    .map(|c| c.to_ascii_lowercase())
                    .collect::<String>()
            })
            .filter(|e| !e.is_empty());

        let stored_filename = match &ext {
            Some(e) => format!("{id}.{e}"),
            None => id.clone(),
        };

        // Visibility must be resolved before the storage dir: gm_secret attachments
        // are written to the GM-only tree (H4).
        let visibility = req
            .visibility
            .filter(|v| !v.trim().is_empty())
            .unwrap_or_else(|| "public".to_string());

        let files_dir = self.attachment_files_dir(&visibility);
        std::fs::create_dir_all(&files_dir)?;
        let dest_abs = files_dir.join(&stored_filename);
        std::fs::write(&dest_abs, &bytes)
            .with_context(|| format!("Failed writing attachment to {}", dest_abs.display()))?;

        let relative_path = dest_abs
            .strip_prefix(self.root_dir())
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .unwrap_or_else(|_| format!("docs/attachments/files/{stored_filename}"));
        let sha256 = sha256_hex(&bytes);
        let mime_type = req
            .mime_type
            .filter(|m| !m.trim().is_empty())
            .unwrap_or_else(|| guess_mime_from_ext(ext.as_deref()).to_string());
        // C4 defense at the source: MIME values are echoed into HTTP response headers,
        // so reject anything that is not a plain `type/subtype` token (no CRLF, spaces,
        // or control bytes that could split headers).
        {
            let ok = !mime_type.is_empty()
                && mime_type.len() <= 255
                && mime_type.contains('/')
                && !mime_type.starts_with('/')
                && !mime_type.ends_with('/')
                && mime_type.chars().all(|c| {
                    c.is_ascii_alphanumeric()
                        || c == '/'
                        || c == '.'
                        || c == '+'
                        || c == '-'
                        || c == '_'
                });
            if !ok {
                bail!(
                    "Invalid mime_type '{mime_type}': must be a plain 'type/subtype' token \
                     without whitespace or control characters"
                );
            }
        }
        let category = req
            .category
            .filter(|c| !c.trim().is_empty())
            .unwrap_or_else(|| guess_category_from_mime(&mime_type).to_string());

        let related_ids: Vec<String> = req.related_ids.into_iter().map(|s| slugify(&s)).collect();

        let meta = self.db.get_campaign_meta()?;
        let now_world = meta.clock.format_short();
        let existing = self.db.get_attachment(&id)?;
        // M2: before-image for rollback restore (updates only).
        let old_snapshot = existing.as_ref().map(serde_json::to_string).transpose()?;
        let (created_at, action) = if let Some(ex) = existing {
            (ex.created_at_world_time, "updated")
        } else {
            (now_world.clone(), "attached")
        };

        let att = StoryAttachment {
            id: id.clone(),
            title: req.title.clone(),
            original_filename: inferred_filename,
            stored_filename,
            relative_path: relative_path.clone(),
            category,
            mime_type,
            size_bytes: bytes.len() as u64,
            sha256,
            summary: req.summary,
            extracted_notes: req.extracted_notes,
            visibility,
            keywords: req.keywords,
            tags: req.tags,
            related_ids: related_ids.clone(),
            source_origin,
            created_at_world_time: created_at,
            updated_at_world_time: now_world,
        };

        self.db.upsert_attachment(&att)?;

        let mut affected = vec![att.id.clone()];
        affected.extend(related_ids);
        let summary = format!(
            "Attached doc '{}' [{}] -> {}{}",
            att.title,
            att.category,
            att.relative_path,
            if req.notes.is_empty() {
                String::new()
            } else {
                format!(" — {}", req.notes)
            }
        );

        let ev = self.db.append_event(
            None,
            affected,
            summary,
            EventPayload::AttachmentRecorded {
                attachment_id: att.id.clone(),
                relative_path,
                action: action.to_string(),
                notes: req.notes,
            },
        )?;
        if let Some(json) = old_snapshot {
            self.db
                .save_entity_snapshot(ev.seq, "attachment", &att.id, &json)?;
        }
        self.maybe_compile()?;
        Ok((att, dest_abs, ev))
    }

    pub fn get_attachment(&self, id: &str) -> Result<StoryAttachment> {
        let slug = slugify(id);
        self.db
            .get_attachment(&slug)?
            .ok_or_else(|| anyhow!("Attached doc '{slug}' not found"))
    }

    /// Directory an attachment's bytes live in, keyed by visibility (H4): `gm_secret`
    /// files are stored under `docs/gm/attachments/files/` so the shareable `docs/`
    /// tree never contains GM-only media; everything else stays public.
    pub fn attachment_files_dir(&self, visibility: &str) -> PathBuf {
        if visibility.trim().eq_ignore_ascii_case("gm_secret") {
            self.docs_dir().join("gm").join("attachments").join("files")
        } else {
            self.docs_dir().join("attachments").join("files")
        }
    }

    pub fn attachment_file_path(&self, att: &StoryAttachment) -> PathBuf {
        // gm_secret attachments live in the GM tree, with a fallback to the legacy
        // public location for files stored before the split (existing campaigns).
        if att.visibility.trim().eq_ignore_ascii_case("gm_secret") {
            let gm = self
                .attachment_files_dir("gm_secret")
                .join(&att.stored_filename);
            if gm.exists() {
                return gm;
            }
        }
        self.attachment_files_dir("public")
            .join(&att.stored_filename)
    }

    /// Directory where backing files of deleted/merged attachments are parked so a
    /// rollback can restore them (M2). Lives at the campaign ROOT — never inside
    /// `docs/` — because `/api/docs/` serves the whole docs tree and trashed
    /// gm_secret bytes must stay unreachable from the shareable docs.
    pub fn attachment_trash_dir(&self, visibility: &str) -> PathBuf {
        let bucket = if visibility.trim().eq_ignore_ascii_case("gm_secret") {
            "gm_secret"
        } else {
            "public"
        };
        self.root_dir.join(".attachment-trash").join(bucket)
    }

    /// Moves an attachment's backing file into the timestamped trash area instead of
    /// deleting it outright, keeping merges/deletes recoverable across `rollback_to_seq`.
    /// Returns the trash path, or None when no backing file existed.
    pub fn trash_attachment_file(&self, att: &StoryAttachment) -> Result<Option<PathBuf>> {
        let src = self.attachment_file_path(att);
        if !src.exists() {
            return Ok(None);
        }
        let trash_dir = self.attachment_trash_dir(&att.visibility);
        std::fs::create_dir_all(&trash_dir).with_context(|| {
            format!("Cannot create attachment trash dir {}", trash_dir.display())
        })?;
        let stamp = chrono::Utc::now().format("%Y%m%dT%H%M%S%3f");
        let dest = trash_dir.join(format!("{stamp}-{}", att.stored_filename));
        std::fs::rename(&src, &dest).with_context(|| {
            format!(
                "Failed moving {} to attachment trash {}",
                src.display(),
                dest.display()
            )
        })?;
        Ok(Some(dest))
    }

    /// Restores the newest trashed copy of `att`'s backing file when the expected file
    /// is missing (rollback across a merge/delete). Returns true when bytes were restored.
    pub fn restore_attachment_file_from_trash(&self, att: &StoryAttachment) -> Result<bool> {
        if self.attachment_file_path(att).exists() {
            return Ok(false);
        }
        let suffix = format!("-{}", att.stored_filename);
        let mut best: Option<(String, PathBuf)> = None;
        for bucket in ["public", "gm_secret"] {
            let dir = self.attachment_trash_dir(bucket);
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().to_string();
                let Some(stamp) = name.strip_suffix(&suffix) else {
                    continue;
                };
                if stamp.is_empty() || !stamp.chars().all(|c| c.is_ascii_alphanumeric()) {
                    continue;
                }
                if best
                    .as_ref()
                    .map(|(s, _)| stamp > s.as_str())
                    .unwrap_or(true)
                {
                    best = Some((stamp.to_string(), entry.path()));
                }
            }
        }
        let Some((_, src)) = best else {
            return Ok(false);
        };
        // Restore into the visibility-appropriate files dir (canonical location).
        let dest = self
            .attachment_files_dir(&att.visibility)
            .join(&att.stored_filename);
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent)?;
        }
        if dest.exists() {
            return Ok(false);
        }
        std::fs::rename(&src, &dest).with_context(|| {
            format!(
                "Failed restoring attachment file {} -> {}",
                src.display(),
                dest.display()
            )
        })?;
        Ok(true)
    }

    /// Reconciles every attachment row with the filesystem: rows whose backing file is
    /// missing get the newest trashed copy restored (M2 rollback across merge/delete).
    /// Returns the number of restored files.
    pub fn restore_missing_attachment_files_from_trash(&self) -> Result<usize> {
        let mut restored = 0usize;
        for att in self.db.list_attachments()? {
            if !self.attachment_file_path(&att).exists()
                && self.restore_attachment_file_from_trash(&att)?
            {
                restored += 1;
            }
        }
        Ok(restored)
    }

    pub fn search_attachments_by(
        &self,
        filter: &AttachmentSearchFilter,
    ) -> Result<Vec<StoryAttachment>> {
        search_attachments_filtered(&self.db, filter)
    }

    /// Creates a new reference file (or updates/appends to an existing one) in
    /// `<campaign>/docs/attachments/files/` to store pasted-in references, lore dumps, or rules.
    #[allow(clippy::too_many_arguments)]
    pub fn create_reference_doc(
        &self,
        id: Option<String>,
        title: String,
        filename: Option<String>,
        content: String,
        append: bool,
        category: Option<String>,
        summary: String,
        extracted_notes: String,
        visibility: Option<String>,
        keywords: Vec<String>,
        tags: Vec<String>,
        related_ids: Vec<String>,
        notes: String,
    ) -> Result<(StoryAttachment, PathBuf, WorldEvent)> {
        let slug = match id {
            Some(ref r) if !r.trim().is_empty() => slugify(r),
            _ => slugify(&title),
        };
        let final_text = if append {
            if let Some(existing) = self.db.get_attachment(&slug)? {
                let path = self.attachment_file_path(&existing);
                let prev = std::fs::read_to_string(&path).unwrap_or_default();
                if prev.is_empty() {
                    content
                } else {
                    format!("{prev}\n\n{content}")
                }
            } else {
                content
            }
        } else {
            content
        };
        let fname = filename
            .filter(|f| !f.trim().is_empty())
            .unwrap_or_else(|| format!("{slug}.md"));

        self.import_attachment(ImportAttachmentRequest {
            id: Some(slug),
            title,
            source_path: None,
            text_content: Some(final_text),
            base64_content: None,
            filename: Some(fname),
            category: category.or_else(|| Some("world-doc".to_string())),
            mime_type: None,
            summary,
            extracted_notes,
            visibility,
            keywords,
            tags,
            related_ids,
            notes,
        })
    }

    pub fn add_entity_history(
        &self,
        mut entry: EntityHistoryEntry,
    ) -> Result<(EntityHistoryEntry, WorldEvent)> {
        if entry.entity_id.trim().is_empty() {
            bail!("entity_id cannot be empty");
        }
        if entry.title.trim().is_empty() {
            bail!("History entry title cannot be empty");
        }
        // Resolve fuzzy character/place IDs if matching; otherwise slugify cleanly (e.g. sects/establishments/items/lore)
        entry.entity_id = resolve_character_id(&self.db, &entry.entity_id)
            .or_else(|_| resolve_place_id(&self.db, &entry.entity_id))
            .unwrap_or_else(|_| slugify(&entry.entity_id));
        if entry.entity_kind.trim().is_empty() {
            entry.entity_kind = "place".to_string();
        }
        if entry.visibility.trim().is_empty() {
            entry.visibility = "public".to_string();
        }
        entry.related_ids = entry.related_ids.into_iter().map(|s| slugify(&s)).collect();

        let meta = self.db.get_campaign_meta()?;
        entry.recorded_at_world_time = meta.clock.format_short();

        let hist_id = self.db.insert_entity_history(&entry)?;
        entry.id = hist_id;

        let mut affected = vec![entry.entity_id.clone()];
        affected.extend(entry.related_ids.clone());
        let summary = format!(
            "History recorded for {} [{}] ({}): {}",
            entry.entity_id,
            entry.entity_kind,
            if entry.era_or_date.is_empty() {
                "Undated"
            } else {
                &entry.era_or_date
            },
            entry.title
        );
        let ev = self.db.append_event_causal(
            None,
            affected,
            summary,
            EventPayload::EntityHistoryAdded {
                history_id: hist_id,
                entity_id: entry.entity_id.clone(),
                entity_kind: entry.entity_kind.clone(),
                era_or_date: entry.era_or_date.clone(),
                title: entry.title.clone(),
            },
            EventCausalMeta {
                actor_id: None,
                causal_event_ids: vec![],
                visibility: entry.visibility.clone(),
            },
        )?;
        self.maybe_compile()?;
        Ok((entry, ev))
    }

    pub fn search_histories_by(
        &self,
        filter: &HistorySearchFilter,
    ) -> Result<Vec<EntityHistoryEntry>> {
        search_histories_filtered(&self.db, filter)
    }

    pub(crate) fn sync_text_holder_transfer(
        &self,
        text: &StoryText,
        prev_holder: Option<&str>,
        new_holder: &str,
    ) -> Result<()> {
        if self.db.get_catalog_item(&text.id)?.is_none() {
            self.sync_text_as_carryable_item(text)?;
        }
        if let Some(mut item) = self.db.get_catalog_item(&text.id)? {
            if let Some(old_h) = prev_holder {
                if old_h != new_holder && !item.previous_owners.iter().any(|p| p == old_h) {
                    item.previous_owners.push(old_h.to_string());
                }
            }
            item.current_holder_id = Some(new_holder.to_string());
            item.condition_or_durability = text.condition.clone();
            item.updated_at_world_time = text.updated_at_world_time.clone();
            self.db.upsert_catalog_item(&item)?;
            self.sync_catalog_item_to_character_inventories(&item, prev_holder)?;
        }
        Ok(())
    }

    pub fn log_narrative_event(
        &self,
        title: &str,
        details: &str,
        location_id: Option<String>,
        affected_entities: Vec<String>,
        tags: Vec<String>,
    ) -> Result<WorldEvent> {
        let loc = location_id.map(|s| slugify(&s));
        let affected: Vec<String> = affected_entities.into_iter().map(|s| slugify(&s)).collect();
        let summary = if details.is_empty() {
            title.to_string()
        } else {
            format!("{title}: {details}")
        };
        let ev = self.db.append_event(
            loc,
            affected,
            summary,
            EventPayload::NarrativeEvent {
                title: title.to_string(),
                details: details.to_string(),
                tags,
            },
        )?;
        self.maybe_compile()?;
        Ok(ev)
    }

    pub fn roll_and_optionally_log(
        &self,
        expression: &str,
        actor_id: Option<String>,
        location_id: Option<String>,
        purpose: &str,
        log_to_ledger: bool,
        seed: Option<u64>,
    ) -> Result<(DiceRollResult, Option<WorldEvent>)> {
        let res = roll_dice(expression, seed)?;
        let ev = if log_to_ledger {
            let actor = actor_id.map(|s| slugify(&s));
            let loc = location_id.map(|s| slugify(&s));
            let mut affected = Vec::new();
            if let Some(ref a) = actor {
                affected.push(a.clone());
            }
            let summary = format!(
                "Roll {} = {} (rolls: {:?}, kept: {:?}, mod: {:+}){}",
                res.expression,
                res.total,
                res.rolls,
                res.kept,
                res.modifier,
                if purpose.is_empty() {
                    String::new()
                } else {
                    format!(" — {purpose}")
                }
            );
            let e = self.db.append_event(
                loc,
                affected,
                summary,
                EventPayload::DiceRolled {
                    expression: res.expression.clone(),
                    rolls: res.rolls.clone(),
                    kept: res.kept.clone(),
                    modifier: res.modifier,
                    total: res.total,
                    actor_id: actor,
                    purpose: purpose.to_string(),
                },
            )?;
            self.maybe_compile()?;
            Some(e)
        } else {
            None
        };
        Ok((res, ev))
    }

    pub fn get_scene_context(&self, req: &SceneContextRequest) -> Result<SceneContextPacket> {
        assemble_scene_context(&self.db, req)
    }

    pub fn log_narrative_event_causal(
        &self,
        title: &str,
        details: &str,
        location_id: Option<String>,
        affected_entities: Vec<String>,
        tags: Vec<String>,
        causal: EventCausalMeta,
    ) -> Result<WorldEvent> {
        let loc = match location_id {
            Some(l) if !l.trim().is_empty() => {
                Some(resolve_place_id(&self.db, &l).unwrap_or_else(|_| slugify(&l)))
            }
            _ => None,
        };
        let affected: Vec<String> = affected_entities
            .into_iter()
            .filter(|s| !s.trim().is_empty())
            .map(|s| slugify(&s))
            .collect();
        let summary = if details.is_empty() {
            title.to_string()
        } else {
            format!("{title}: {details}")
        };
        let ev = self.db.append_event_causal(
            loc,
            affected,
            summary,
            EventPayload::NarrativeEvent {
                title: title.to_string(),
                details: details.to_string(),
                tags,
            },
            causal,
        )?;
        self.maybe_compile()?;
        Ok(ev)
    }
}
