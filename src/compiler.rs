use crate::autonomy::FactionRecord;
use crate::db::CampaignDb;
use crate::mechanics::{EncounterState, RandomTable};
use crate::models::{
    slugify, CatalogItem, CharacterProjection, EntityHistoryEntry, EventPayload, GraphRelation,
    LoreEntry, PlaceProjection, ResourcePool, StoryAttachment, StoryText, WorldEvent,
};
use crate::projection::{load_all_character_projections, load_all_place_projections};
use anyhow::{Context, Result};
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct CompileReport {
    pub docs_dir: PathBuf,
    pub character_files: usize,
    pub place_files: usize,
    pub lore_files: usize,
    pub text_files: usize,
    pub item_files: usize,
    pub attachment_files: usize,
    pub total_events: usize,
}

/// Writes `content` to `path` only when it differs from what is already on disk (M6:
/// incremental compilation). Skipping identical writes keeps file mtimes stable for
/// sync tools and avoids redundant disk churn on every mutation.
fn write_if_changed(path: &Path, content: &str) -> std::io::Result<()> {
    if let Ok(existing) = fs::read_to_string(path) {
        if existing == content {
            return Ok(());
        }
    }
    fs::write(path, content)
}

// ============================================================================
// H4: compiled-docs GM screen
//
// `docs/` is treated as a player-shareable tree: GM-only content (gm_secret
// visibility entities, GM-note fields, sealed unread texts, gm_secret histories
// and event summaries) is redacted there and mirrored at full fidelity under
// `docs/gm/` — one directory deeper than its public counterpart. Raw gm_secret
// attachment bytes are stored under `docs/gm/attachments/files/` (see
// `CampaignEngine::attachment_files_dir`).
// ============================================================================

const GM_SEALED_MARKER: &str = "*(GM Secret — contents sealed in the public docs; see `docs/gm/`)*";

fn is_gm_secret(vis: &str) -> bool {
    vis.trim().eq_ignore_ascii_case("gm_secret")
}

fn is_sealed_text(t: &StoryText) -> bool {
    matches!(
        t.read_status.trim().to_ascii_lowercase().as_str(),
        "undiscovered" | "discovered_unread"
    )
}

/// Histories as they may appear in the public docs: gm_secret entries keep their
/// title and marker but lose `details` / `significance`.
fn public_histories(histories: &[EntityHistoryEntry]) -> Vec<EntityHistoryEntry> {
    histories
        .iter()
        .map(|h| {
            let mut x = h.clone();
            if is_gm_secret(&x.visibility) {
                x.details = GM_SEALED_MARKER.to_string();
                x.significance.clear();
            }
            x
        })
        .collect()
}

fn histories_have_gm(histories: &[EntityHistoryEntry]) -> bool {
    histories.iter().any(|h| is_gm_secret(&h.visibility))
}

/// Events as they may appear in the public docs: gm_secret event summaries are sealed.
fn public_events(events: &[WorldEvent]) -> Vec<WorldEvent> {
    events
        .iter()
        .map(|ev| {
            let mut x = ev.clone();
            if is_gm_secret(&x.visibility) {
                x.summary = "[GM Secret]".to_string();
            }
            x
        })
        .collect()
}

fn events_have_gm(events: &[WorldEvent]) -> bool {
    events.iter().any(|ev| is_gm_secret(&ev.visibility))
}

/// Character projection for the public docs: GM baseline notes and gm_secret event
/// summaries are stripped (the avatar/profile is redacted separately via
/// `public_char_profile`).
fn public_char_projection(cp: &CharacterProjection) -> CharacterProjection {
    let mut x = cp.clone();
    x.baseline.notes.clear();
    x.event_log = public_events(&x.event_log);
    x
}

/// Redacted character profile for the public docs: GM-only avatar transformation
/// data and gm_secret titles are removed.
fn public_char_profile(
    profile: Option<&crate::autonomy::CharacterProfileExt>,
    is_pc: bool,
) -> Option<crate::autonomy::CharacterProfileExt> {
    profile.map(|p| {
        let mut x = p.clone();
        apply_public_char_profile(&mut x, is_pc);
        x
    })
}

fn apply_public_char_profile(prof: &mut crate::autonomy::CharacterProfileExt, is_pc: bool) {
    let av = &mut prof.avatar;
    av.transformation_trajectory.clear();
    av.transformation_log.clear();
    prof.titles.retain(|t| !is_gm_secret(&t.visibility));
    if !is_pc {
        prof.structured_goals.clear();
    }
}

fn char_projection_has_gm(
    cp: &CharacterProjection,
    profile: Option<&crate::autonomy::CharacterProfileExt>,
) -> bool {
    let is_pc = cp.baseline.kind.eq_ignore_ascii_case("pc");
    let profile_gm = profile.is_some_and(|p| {
        !p.avatar.transformation_trajectory.is_empty()
            || !p.avatar.transformation_log.is_empty()
            || p.titles.iter().any(|t| is_gm_secret(&t.visibility))
            || (!is_pc && !p.structured_goals.is_empty())
    });
    !cp.baseline.notes.is_empty() || profile_gm || events_have_gm(&cp.event_log)
}

/// Place projection for the public docs: GM baseline notes and gm_secret event
/// summaries are stripped.
fn public_place_projection(pp: &PlaceProjection) -> PlaceProjection {
    let mut x = pp.clone();
    x.baseline.notes.clear();
    x.event_log = public_events(&x.event_log);
    x
}

/// StoryText for the public docs: GM notes stripped; unread (sealed) texts have
/// their content and unlocks hidden until read/deciphered in play.
fn public_text_model(t: &StoryText) -> StoryText {
    let mut x = t.clone();
    x.gm_notes.clear();
    if is_sealed_text(&x) {
        x.content =
            "[Sealed text — read or decipher in play (record_text_reading) to reveal contents]"
                .to_string();
        x.mechanics_or_unlocks.clear();
    }
    x
}

fn text_has_gm(t: &StoryText) -> bool {
    !t.gm_notes.is_empty() || is_sealed_text(t)
}

/// CatalogItem for the public docs: GM notes stripped.
fn public_item_model(it: &CatalogItem) -> CatalogItem {
    let mut x = it.clone();
    x.gm_notes.clear();
    x
}

/// StoryAttachment card for the public docs: the GM's extracted key facts stripped.
fn public_attachment_model(a: &StoryAttachment) -> StoryAttachment {
    let mut x = a.clone();
    x.extracted_notes.clear();
    x
}

/// Stub page written to the public tree for gm_secret-visibility entities.
fn gm_secret_stub_md(register: &str, id: &str, title: &str, gm_rel_path: &str) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "---");
    let _ = writeln!(out, "id: {id}");
    let _ = writeln!(out, "type: {register}");
    let _ = writeln!(out, "visibility: gm_secret");
    let _ = writeln!(out, "---\n");
    let _ = writeln!(out, "# {title}\n");
    let _ = writeln!(
        out,
        "> **GM EYES ONLY** — this {register} is sealed in the compiled public docs. \
         The full page lives in the GM-only tree: `{gm_rel_path}`.\n"
    );
    out
}

/// Banner prepended to every GM mirror page. `depth` is the number of directories
/// the mirror sits below `docs/gm/` (1 for `gm/<reg>/x.md`, 2 for `gm/lore/<cat>/x.md`).
fn gm_banner(depth: usize) -> String {
    let up = "../".repeat(depth);
    format!(
        "> **GM EYES ONLY** — full-fidelity GM mirror (GM notes, secrets, sealed content and \
         hidden titles included). GM index: [gm/INDEX.md]({up}INDEX.md)\n\n"
    )
}

/// Rewrites relative markdown links in a GM mirror page so they resolve into the
/// public docs tree: gm mirrors sit exactly one directory deeper than their public
/// counterparts, so every relative target gains one extra `../`. Absolute, anchor
/// and `files/…` targets (raw attachment bytes living beside the mirror) are kept.
fn retarget_links_for_gm(md: &str) -> String {
    let bytes = md.as_bytes();
    let mut out = String::with_capacity(md.len() + 128);
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b']' && i + 1 < bytes.len() && bytes[i + 1] == b'(' {
            if let Some(close_off) = md[i + 2..].find(')') {
                let start = i + 2;
                let end = start + close_off;
                let target = &md[start..end];
                let keep = target.is_empty()
                    || target.starts_with("http://")
                    || target.starts_with("https://")
                    || target.starts_with("mailto:")
                    || target.starts_with('#')
                    || target.starts_with('/')
                    || target.starts_with("files/");
                out.push_str("](");
                if !keep {
                    out.push_str("../");
                }
                out.push_str(target);
                out.push(')');
                i = end + 1;
                continue;
            }
        }
        let step = match bytes[i] {
            0x00..=0x7F => 1,
            0xC0..=0xDF => 2,
            0xE0..=0xEF => 3,
            _ => 4,
        };
        let end = (i + step).min(bytes.len());
        out.push_str(&md[i..end]);
        i = end;
    }
    out
}

/// One entry of the GM mirror index.
struct GmIndexEntry {
    register: &'static str,
    rel_path: String,
    title: String,
}

fn write_gm_index(docs_dir: &Path, entries: &[GmIndexEntry]) -> Result<()> {
    if entries.is_empty() {
        // Remove a stale GM index when nothing needs mirroring anymore.
        let p = docs_dir.join("gm").join("INDEX.md");
        if p.exists() {
            let _ = fs::remove_file(&p);
        }
        return Ok(());
    }
    let mut by_reg: BTreeMap<&str, Vec<&GmIndexEntry>> = BTreeMap::new();
    for e in entries {
        by_reg.entry(e.register).or_default().push(e);
    }
    let mut out = String::new();
    let _ = writeln!(out, "# GM Mirror Index — GM EYES ONLY\n",);
    let _ = writeln!(
        out,
        "> Full-fidelity pages for every entity whose public page is redacted or sealed. \
         Keep this tree out of anything you share with players. [Public Index](../INDEX.md)\n"
    );
    for (reg, items) in &by_reg {
        let _ = writeln!(out, "## {reg}\n");
        for e in items {
            let _ = writeln!(out, "- [{}]( {} )", e.title, e.rel_path);
        }
        let _ = writeln!(out);
    }
    let gm_dir = docs_dir.join("gm");
    fs::create_dir_all(&gm_dir)?;
    write_if_changed(&gm_dir.join("INDEX.md"), &out)?;
    Ok(())
}

/// Compiles the entire SQLite event-sourced campaign into clean, cross-linked,
/// human- & agent-referencable Markdown documents under `<campaign_dir>/docs/`.
pub fn compile_all_docs(db: &CampaignDb, docs_dir: &Path) -> Result<CompileReport> {
    let chars_dir = docs_dir.join("characters");
    let places_dir = docs_dir.join("places");
    let lore_dir = docs_dir.join("lore");
    let texts_dir = docs_dir.join("texts");
    let items_dir = docs_dir.join("items");
    let attach_dir = docs_dir.join("attachments");

    fs::create_dir_all(&chars_dir)?;
    fs::create_dir_all(&places_dir)?;
    fs::create_dir_all(&lore_dir)?;
    fs::create_dir_all(&texts_dir)?;
    fs::create_dir_all(&items_dir)?;
    fs::create_dir_all(&attach_dir)?;

    let meta = db.get_campaign_meta()?;
    let characters = load_all_character_projections(db, None)?;
    let places = load_all_place_projections(db, None)?;
    let lore_entries = db.list_lore(None)?;
    let story_texts = db.list_texts()?;
    let catalog_items = db.list_catalog_items()?;
    let attachments = db.list_attachments()?;
    let random_tables = db.list_random_tables()?;
    let encounters = db.list_encounters(None)?;
    let factions = db.list_factions()?;
    let markets = db.list_markets()?;
    let all_events = db.list_all_events()?;
    let clocks = db.list_clocks()?;
    let (chain_valid, event_count) = db.verify_event_chain()?;

    // Build lookup maps for clean human-readable cross-linking
    let mut name_map: BTreeMap<String, (String, String)> = BTreeMap::new(); // id -> (name, rel_path_from_docs)
    for (id, cp) in &characters {
        name_map.insert(
            id.clone(),
            (cp.baseline.name.clone(), format!("characters/{id}.md")),
        );
    }
    for (id, pp) in &places {
        name_map.insert(
            id.clone(),
            (pp.baseline.name.clone(), format!("places/{id}.md")),
        );
    }
    for l in &lore_entries {
        let cat_slug = slugify(&l.category);
        name_map.insert(
            l.id.clone(),
            (l.title.clone(), format!("lore/{cat_slug}/{}.md", l.id)),
        );
    }
    for t in &story_texts {
        name_map.insert(
            t.id.clone(),
            (t.title.clone(), format!("texts/{}.md", t.id)),
        );
    }
    for it in &catalog_items {
        // Do not overwrite a StoryText with the same ID if linked
        name_map
            .entry(it.id.clone())
            .or_insert_with(|| (it.name.clone(), format!("items/{}.md", it.id)));
    }
    for a in &attachments {
        name_map.insert(
            a.id.clone(),
            (a.title.clone(), format!("attachments/{}.md", a.id)),
        );
    }
    for f in &factions {
        name_map.insert(
            f.id.clone(),
            (f.name.clone(), format!("factions/{}.md", f.id)),
        );
    }
    let all_personas = db.list_personas(None).unwrap_or_default();
    for p in &all_personas {
        name_map.entry(p.id.clone()).or_insert_with(|| {
            (
                format!("{} [Persona]", p.display_name),
                format!("characters/{}.md", p.owner_character_id),
            )
        });
    }

    // 1. Compile Characters (public tree + GM mirrors for redacted content)
    let mut gm_index: Vec<GmIndexEntry> = Vec::new();
    let gm_chars_dir = docs_dir.join("gm").join("characters");
    for (id, cp) in &characters {
        let mut relations = db.list_relations_for_entity(id)?;
        let char_personas: Vec<crate::models::CharacterPersona> = all_personas
            .iter()
            .filter(|p| p.owner_character_id == *id)
            .cloned()
            .collect();
        for p in &char_personas {
            if let Ok(prels) = db.list_relations_for_entity(&p.id) {
                for r in prels {
                    if !relations.iter().any(|x| {
                        x.source_id == r.source_id
                            && x.relation_type == r.relation_type
                            && x.target_id == r.target_id
                    }) {
                        relations.push(r);
                    }
                }
            }
        }
        let histories = db.list_histories_for_entity(id)?;
        let progressions = db.list_character_progressions(id)?;
        let profile = db.get_character_profile(id)?;
        let pub_proj = public_char_projection(cp);
        let pub_profile = public_char_profile(
            profile.as_ref(),
            cp.baseline.kind.eq_ignore_ascii_case("pc"),
        );
        let pub_personas: Vec<crate::models::CharacterPersona> = char_personas
            .iter()
            .filter(|p| cp.baseline.kind.eq_ignore_ascii_case("pc") || !is_gm_secret(&p.visibility))
            .map(|p| {
                let mut x = p.clone();
                x.gm_notes.clear();
                x
            })
            .collect();
        let md = render_character_markdown_with_personas(
            &pub_proj,
            &relations,
            &public_histories(&histories),
            &progressions,
            pub_profile.as_ref(),
            &pub_personas,
            &name_map,
        );
        let path = chars_dir.join(format!("{id}.md"));
        write_if_changed(&path, &md)
            .with_context(|| format!("Failed writing {}", path.display()))?;
        let has_gm_persona = char_personas
            .iter()
            .any(|p| is_gm_secret(&p.visibility) || !p.gm_notes.is_empty());
        if char_projection_has_gm(cp, profile.as_ref())
            || histories_have_gm(&histories)
            || has_gm_persona
        {
            let full = render_character_markdown_with_personas(
                cp,
                &relations,
                &histories,
                &progressions,
                profile.as_ref(),
                &char_personas,
                &name_map,
            );
            let gm_md = format!("{}{}", gm_banner(1), retarget_links_for_gm(&full));
            fs::create_dir_all(&gm_chars_dir)?;
            let gm_path = gm_chars_dir.join(format!("{id}.md"));
            write_if_changed(&gm_path, &gm_md)
                .with_context(|| format!("Failed writing {}", gm_path.display()))?;
            gm_index.push(GmIndexEntry {
                register: "characters",
                rel_path: format!("gm/characters/{id}.md"),
                title: cp.baseline.name.clone(),
            });
        }
    }

    // 2. Compile Places (including Establishments)
    let gm_places_dir = docs_dir.join("gm").join("places");
    for (id, pp) in &places {
        let relations = db.list_relations_for_entity(id)?;
        let histories = db.list_histories_for_entity(id)?;
        let mut grid_lines = Vec::new();
        if let Ok(anchors) = db.find_map_cells_for_place(id) {
            for ac in anchors {
                if let (Ok(Some(grid)), Ok(all_cells)) =
                    (db.get_map_grid(&ac.grid_id), db.list_map_cells(&ac.grid_id))
                {
                    grid_lines.extend(crate::world_sim::format_grid_neighborhood_lines(
                        &grid, &all_cells, ac.x, ac.y, true,
                    ));
                }
            }
        }
        let pub_proj = public_place_projection(pp);
        let md = render_place_markdown(
            &pub_proj,
            &relations,
            &public_histories(&histories),
            &grid_lines,
            &name_map,
        );
        let path = places_dir.join(format!("{id}.md"));
        write_if_changed(&path, &md)
            .with_context(|| format!("Failed writing {}", path.display()))?;
        if !pp.baseline.notes.is_empty()
            || histories_have_gm(&histories)
            || events_have_gm(&pp.event_log)
        {
            let full = render_place_markdown(pp, &relations, &histories, &grid_lines, &name_map);
            let gm_md = format!("{}{}", gm_banner(1), retarget_links_for_gm(&full));
            fs::create_dir_all(&gm_places_dir)?;
            let gm_path = gm_places_dir.join(format!("{id}.md"));
            write_if_changed(&gm_path, &gm_md)
                .with_context(|| format!("Failed writing {}", gm_path.display()))?;
            gm_index.push(GmIndexEntry {
                register: "places",
                rel_path: format!("gm/places/{id}.md"),
                title: pp.baseline.name.clone(),
            });
        }
    }

    // 3. Compile World-Building & Lore (including Sects, Factions & Establishments)
    let gm_lore_dir = docs_dir.join("gm").join("lore");
    for l in &lore_entries {
        let cat_slug = slugify(&l.category);
        let cat_dir = lore_dir.join(&cat_slug);
        fs::create_dir_all(&cat_dir)?;
        let events = db.list_events_for_entity(&l.id)?;
        let relations = db.list_relations_for_entity(&l.id)?;
        let histories = db.list_histories_for_entity(&l.id)?;
        let path = cat_dir.join(format!("{}.md", l.id));
        let gm_rel = format!("gm/lore/{cat_slug}/{}.md", l.id);
        if is_gm_secret(&l.visibility) {
            // H4: the public tree only carries a sealed stub; the full page is GM-only.
            let md = gm_secret_stub_md("lore", &l.id, &l.title, &gm_rel);
            write_if_changed(&path, &md)
                .with_context(|| format!("Failed writing {}", path.display()))?;
            let full = render_lore_markdown(l, &relations, &histories, &events, &name_map);
            let gm_md = format!("{}{}", gm_banner(2), retarget_links_for_gm(&full));
            let gm_cat_dir = gm_lore_dir.join(&cat_slug);
            fs::create_dir_all(&gm_cat_dir)?;
            let gm_path = gm_cat_dir.join(format!("{}.md", l.id));
            write_if_changed(&gm_path, &gm_md)
                .with_context(|| format!("Failed writing {}", gm_path.display()))?;
            gm_index.push(GmIndexEntry {
                register: "lore",
                rel_path: gm_rel,
                title: l.title.clone(),
            });
        } else {
            let md = render_lore_markdown(
                l,
                &relations,
                &public_histories(&histories),
                &public_events(&events),
                &name_map,
            );
            write_if_changed(&path, &md)
                .with_context(|| format!("Failed writing {}", path.display()))?;
            if histories_have_gm(&histories) || events_have_gm(&events) {
                let full = render_lore_markdown(l, &relations, &histories, &events, &name_map);
                let gm_md = format!("{}{}", gm_banner(2), retarget_links_for_gm(&full));
                let gm_cat_dir = gm_lore_dir.join(&cat_slug);
                fs::create_dir_all(&gm_cat_dir)?;
                let gm_path = gm_cat_dir.join(format!("{}.md", l.id));
                write_if_changed(&gm_path, &gm_md)
                    .with_context(|| format!("Failed writing {}", gm_path.display()))?;
                gm_index.push(GmIndexEntry {
                    register: "lore",
                    rel_path: format!("gm/lore/{cat_slug}/{}.md", l.id),
                    title: l.title.clone(),
                });
            }
        }
    }

    // 4. Compile Books, Scrolls & Story Texts
    let gm_texts_dir = docs_dir.join("gm").join("texts");
    for t in &story_texts {
        let events = db.list_events_for_entity(&t.id)?;
        let relations = db.list_relations_for_entity(&t.id)?;
        let histories = db.list_histories_for_entity(&t.id)?;
        let path = texts_dir.join(format!("{}.md", t.id));
        let gm_rel = format!("gm/texts/{}.md", t.id);
        let pub_t = public_text_model(t);
        let md = render_text_markdown(
            &pub_t,
            &relations,
            &public_histories(&histories),
            &public_events(&events),
            &name_map,
        );
        write_if_changed(&path, &md)
            .with_context(|| format!("Failed writing {}", path.display()))?;
        if text_has_gm(t) || histories_have_gm(&histories) || events_have_gm(&events) {
            let full = render_text_markdown(t, &relations, &histories, &events, &name_map);
            let gm_md = format!("{}{}", gm_banner(1), retarget_links_for_gm(&full));
            fs::create_dir_all(&gm_texts_dir)?;
            let gm_path = gm_texts_dir.join(format!("{}.md", t.id));
            write_if_changed(&gm_path, &gm_md)
                .with_context(|| format!("Failed writing {}", gm_path.display()))?;
            gm_index.push(GmIndexEntry {
                register: "texts",
                rel_path: gm_rel,
                title: t.title.clone(),
            });
        }
    }

    // 5. Compile Carryable Items, Tools, Weapons, Artifacts, Keepsakes & Books/Manuals
    let gm_items_dir = docs_dir.join("gm").join("items");
    for it in &catalog_items {
        let events = db.list_events_for_entity(&it.id)?;
        let relations = db.list_relations_for_entity(&it.id)?;
        let histories = db.list_histories_for_entity(&it.id)?;
        let pub_it = public_item_model(it);
        let md = render_item_markdown(
            &pub_it,
            &relations,
            &public_histories(&histories),
            &public_events(&events),
            &name_map,
        );
        let path = items_dir.join(format!("{}.md", it.id));
        write_if_changed(&path, &md)
            .with_context(|| format!("Failed writing {}", path.display()))?;
        if !it.gm_notes.is_empty() || histories_have_gm(&histories) || events_have_gm(&events) {
            let full = render_item_markdown(it, &relations, &histories, &events, &name_map);
            let gm_md = format!("{}{}", gm_banner(1), retarget_links_for_gm(&full));
            fs::create_dir_all(&gm_items_dir)?;
            let gm_path = gm_items_dir.join(format!("{}.md", it.id));
            write_if_changed(&gm_path, &gm_md)
                .with_context(|| format!("Failed writing {}", gm_path.display()))?;
            gm_index.push(GmIndexEntry {
                register: "items",
                rel_path: format!("gm/items/{}.md", it.id),
                title: it.name.clone(),
            });
        }
    }

    // 6. Compile Attached Reference Docs & Media Companion Cards
    let gm_attach_dir = docs_dir.join("gm").join("attachments");
    for a in &attachments {
        let events = db.list_events_for_entity(&a.id)?;
        let relations = db.list_relations_for_entity(&a.id)?;
        let histories = db.list_histories_for_entity(&a.id)?;
        let path = attach_dir.join(format!("{}.md", a.id));
        let gm_rel = format!("gm/attachments/{}.md", a.id);
        if is_gm_secret(&a.visibility) {
            let md = gm_secret_stub_md("attachment", &a.id, &a.title, &gm_rel);
            write_if_changed(&path, &md)
                .with_context(|| format!("Failed writing {}", path.display()))?;
        } else {
            let pub_a = public_attachment_model(a);
            let md =
                render_attachment_markdown(&pub_a, &relations, &public_events(&events), &name_map);
            write_if_changed(&path, &md)
                .with_context(|| format!("Failed writing {}", path.display()))?;
        }
        if is_gm_secret(&a.visibility)
            || !a.extracted_notes.is_empty()
            || histories_have_gm(&histories)
            || events_have_gm(&events)
        {
            let full = render_attachment_markdown(a, &relations, &events, &name_map);
            let gm_md = format!("{}{}", gm_banner(1), retarget_links_for_gm(&full));
            fs::create_dir_all(&gm_attach_dir)?;
            let gm_path = gm_attach_dir.join(format!("{}.md", a.id));
            write_if_changed(&gm_path, &gm_md)
                .with_context(|| format!("Failed writing {}", gm_path.display()))?;
            gm_index.push(GmIndexEntry {
                register: "attachments",
                rel_path: gm_rel,
                title: a.title.clone(),
            });
        }
    }

    // 6b. Compile Random Tables (`docs/tables/<id>.md`)
    if !random_tables.is_empty() {
        let tables_dir = docs_dir.join("tables");
        fs::create_dir_all(&tables_dir)?;
        for t in &random_tables {
            let md = render_random_table_markdown(t);
            let path = tables_dir.join(format!("{}.md", t.id));
            write_if_changed(&path, &md)
                .with_context(|| format!("Failed writing {}", path.display()))?;
        }
    }

    // 6c. Compile Encounters (`docs/encounters/<id>.md`)
    if !encounters.is_empty() {
        let enc_dir = docs_dir.join("encounters");
        fs::create_dir_all(&enc_dir)?;
        for enc in &encounters {
            let md = render_encounter_markdown(enc, &name_map);
            let path = enc_dir.join(format!("{}.md", enc.id));
            write_if_changed(&path, &md)
                .with_context(|| format!("Failed writing {}", path.display()))?;
        }
    }

    // 6d. Compile Dedicated Factions (`docs/factions/<id>.md`)
    if !factions.is_empty() {
        let fac_dir = docs_dir.join("factions");
        fs::create_dir_all(&fac_dir)?;
        let gm_fac_dir = docs_dir.join("gm").join("factions");
        for f in &factions {
            let rels = db.list_relations_for_entity(&f.id)?;
            let histories = db.list_histories_for_entity(&f.id)?;
            let events = db.list_events_for_entity(&f.id)?;
            let md = render_faction_markdown(
                f,
                &rels,
                &public_histories(&histories),
                &public_events(&events),
                &name_map,
            );
            let path = fac_dir.join(format!("{}.md", f.id));
            write_if_changed(&path, &md)
                .with_context(|| format!("Failed writing {}", path.display()))?;
            if histories_have_gm(&histories) || events_have_gm(&events) {
                let full = render_faction_markdown(f, &rels, &histories, &events, &name_map);
                let gm_md = format!("{}{}", gm_banner(1), retarget_links_for_gm(&full));
                fs::create_dir_all(&gm_fac_dir)?;
                let gm_path = gm_fac_dir.join(format!("{}.md", f.id));
                write_if_changed(&gm_path, &gm_md)
                    .with_context(|| format!("Failed writing {}", gm_path.display()))?;
                gm_index.push(GmIndexEntry {
                    register: "factions",
                    rel_path: format!("gm/factions/{}.md", f.id),
                    title: f.name.clone(),
                });
            }
        }
    }

    // 6e. Compile Settlement Markets (`docs/economy/markets.md`)
    if !markets.is_empty() {
        let econ_dir = docs_dir.join("economy");
        fs::create_dir_all(&econ_dir)?;
        let routes = db.list_travel_routes()?;
        let md = render_markets_markdown(
            &markets,
            &routes,
            &meta.clock.season,
            &meta.clock.global_weather,
        );
        write_if_changed(&econ_dir.join("markets.md"), &md)?;
    }

    // 7. Compile Master INDEX.md
    let index_md = render_index_markdown(
        &meta,
        &characters,
        &places,
        &lore_entries,
        &story_texts,
        &catalog_items,
        &attachments,
        &clocks,
        chain_valid,
        event_count,
        &name_map,
    );
    write_if_changed(&docs_dir.join("INDEX.md"), &index_md)?;

    // 8. Compile Master TIMELINE.md (gm_secret event summaries sealed in the public tree)
    let timeline_md =
        render_timeline_markdown(&meta, &public_events(&all_events), chain_valid, &name_map);
    write_if_changed(&docs_dir.join("TIMELINE.md"), &timeline_md)?;

    // 9. Write the GM mirror index (docs/gm/INDEX.md) covering every mirrored page.
    write_gm_index(docs_dir, &gm_index)?;

    Ok(CompileReport {
        docs_dir: docs_dir.to_path_buf(),
        character_files: characters.len(),
        place_files: places.len(),
        lore_files: lore_entries.len(),
        text_files: story_texts.len(),
        item_files: catalog_items.len(),
        attachment_files: attachments.len(),
        total_events: all_events.len(),
    })
}

pub fn render_character_markdown(
    proj: &CharacterProjection,
    relations: &[GraphRelation],
    histories: &[EntityHistoryEntry],
    progressions: &[crate::world_sim::CharacterProgressionTrack],
    profile: Option<&crate::autonomy::CharacterProfileExt>,
    name_map: &BTreeMap<String, (String, String)>,
) -> String {
    render_character_markdown_with_personas(
        proj,
        relations,
        histories,
        progressions,
        profile,
        &[],
        name_map,
    )
}

pub fn render_character_markdown_with_personas(
    proj: &CharacterProjection,
    relations: &[GraphRelation],
    histories: &[EntityHistoryEntry],
    progressions: &[crate::world_sim::CharacterProgressionTrack],
    profile: Option<&crate::autonomy::CharacterProfileExt>,
    personas: &[crate::models::CharacterPersona],
    name_map: &BTreeMap<String, (String, String)>,
) -> String {
    let b = &proj.baseline;
    let c = &proj.current;
    let mut out = String::new();

    // YAML Frontmatter for easy reference & Obsidian/tool indexing
    let _ = writeln!(out, "---");
    let _ = writeln!(out, "id: {}", b.id);
    let _ = writeln!(out, "type: character");
    let _ = writeln!(out, "kind: {}", b.kind);
    let _ = writeln!(out, "status: {}", c.alive_status);
    if let Some(ref loc) = c.current_location {
        let _ = writeln!(out, "location: {loc}");
    }
    if !b.tags.is_empty() {
        let _ = writeln!(out, "tags: [{}]", b.tags.join(", "));
    }
    let _ = writeln!(out, "last_event_seq: {}", c.last_event_seq);
    let _ = writeln!(out, "---\n");

    let title_suffix = if b.title.is_empty() {
        String::new()
    } else {
        format!(" — *{}*", b.title)
    };
    let _ = writeln!(out, "# {}{}\n", b.name, title_suffix);
    let _ = writeln!(
        out,
        "> **Document ID:** `{}` | **Kind:** `{}` | [Campaign Index](../INDEX.md) | [Master Timeline](../TIMELINE.md)\n",
        b.id, b.kind
    );

    // =========================================================================
    // SECTION 1: INITIAL / BASELINE PROFILE
    // =========================================================================
    let _ = writeln!(out, "## 1. Initial / Baseline Profile\n");
    let _ = writeln!(out, "| Field | Value |");
    let _ = writeln!(out, "| :--- | :--- |");
    let _ = writeln!(out, "| **Name** | {} |", b.name);
    if !b.title.is_empty() {
        let _ = writeln!(out, "| **Title** | {} |", b.title);
    }
    if !b.origin.is_empty() {
        let _ = writeln!(out, "| **Origin / Species** | {} |", b.origin);
    }
    if !b.archetype.is_empty() {
        let _ = writeln!(out, "| **Archetype / Role** | {} |", b.archetype);
    }
    if !b.faction.is_empty() {
        let _ = writeln!(out, "| **Starting Faction** | {} |", b.faction);
    }
    if let Some(ref loc) = b.initial_location {
        let _ = writeln!(
            out,
            "| **Starting Location** | {} |",
            link_from_subdir(loc, "..", name_map)
        );
    }
    let _ = writeln!(
        out,
        "| **Created At (In-World)** | {} |\n",
        b.created_at_world_time
    );

    if !b.appearance.is_empty() {
        let _ = writeln!(out, "**Appearance:** {}\n", b.appearance);
    }
    if !b.personality.is_empty() {
        let _ = writeln!(out, "**Personality:** {}\n", b.personality);
    }
    if !b.backstory.is_empty() {
        let _ = writeln!(out, "**Backstory:** {}\n", b.backstory);
    }
    if !b.notes.is_empty() {
        let _ = writeln!(out, "**GM Notes:** {}\n", b.notes);
    }

    if !b.initial_stats.is_empty() {
        let _ = writeln!(out, "### Initial Attributes / Stats\n");
        let _ = writeln!(out, "| Attribute | Base Value |");
        let _ = writeln!(out, "| :--- | ---: |");
        for (k, v) in &b.initial_stats {
            let _ = writeln!(out, "| {k} | {v} |");
        }
        let _ = writeln!(out);
    }

    if !b.initial_resources.is_empty() {
        let _ = writeln!(out, "### Initial Resources\n");
        let _ = writeln!(out, "| Resource | Starting | Max |");
        let _ = writeln!(out, "| :--- | ---: | ---: |");
        for (k, r) in &b.initial_resources {
            let u = if r.unit.is_empty() {
                String::new()
            } else {
                format!(" {}", r.unit)
            };
            let _ = writeln!(out, "| {k} | {}{} | {}{} |", r.current, u, r.max, u);
        }
        let _ = writeln!(out);
    }

    if !b.initial_equipment.is_empty() {
        let _ = writeln!(out, "### Initial Equipment & Gear\n");
        let _ = writeln!(out, "| Item | Qty | Slot | Equipped | Details |");
        let _ = writeln!(out, "| :--- | ---: | :--- | :---: | :--- |");
        for item in &b.initial_equipment {
            let slot = item.slot.as_deref().unwrap_or("—");
            let eq = if item.equipped { "Yes" } else { "No" };
            let _ = writeln!(
                out,
                "| **{}** | {} | {} | {} | {} |",
                item.name,
                item.quantity,
                slot,
                eq,
                escape_pipe(&item.description)
            );
        }
        let _ = writeln!(out);
    }

    if !b.initial_skills.is_empty() {
        let _ = writeln!(out, "### Initial Skills\n");
        let _ = writeln!(out, "| Skill | Rank | Category | Modifier | Description |");
        let _ = writeln!(out, "| :--- | :--- | :--- | :--- | :--- |");
        for s in &b.initial_skills {
            let _ = writeln!(
                out,
                "| **{}** | {} | {} | {} | {} |",
                s.name,
                s.rank,
                if s.category.is_empty() {
                    "—"
                } else {
                    &s.category
                },
                s.modifier.as_deref().unwrap_or("—"),
                escape_pipe(&s.description)
            );
        }
        let _ = writeln!(out);
    }

    if !b.initial_techniques.is_empty() {
        let _ = writeln!(out, "### Initial Techniques & Abilities\n");
        let _ = writeln!(out, "| Technique | Tier | Cost | Mastery | Effect |");
        let _ = writeln!(out, "| :--- | :--- | :--- | :--- | :--- |");
        for t in &b.initial_techniques {
            let eff = if !t.effect.is_empty() {
                &t.effect
            } else {
                &t.description
            };
            let _ = writeln!(
                out,
                "| **{}** | {} | {} | {} | {} |",
                t.name,
                non_empty(&t.tier),
                non_empty(&t.cost),
                non_empty(&t.mastery),
                escape_pipe(eff)
            );
        }
        let _ = writeln!(out);
    }

    // =========================================================================
    // SECTION 2: CURRENT STATUS (DETERMINISTICALLY PROJECTED)
    // =========================================================================
    let _ = writeln!(out, "---\n");
    let _ = writeln!(out, "## 2. Current Status\n");
    let _ = writeln!(
        out,
        "> **State:** `{}` | **Current Location:** {} | **Last Updated:** {} (Event `#{}`)\n",
        c.alive_status,
        c.current_location
            .as_deref()
            .map(|l| link_from_subdir(l, "..", name_map))
            .unwrap_or_else(|| "*Unknown*".to_string()),
        c.last_world_time,
        c.last_event_seq
    );

    if !c.resources.is_empty() {
        let _ = writeln!(out, "### Vitals & Resources\n");
        let _ = writeln!(out, "| Resource | Current / Max | Recharge | Bar |");
        let _ = writeln!(out, "| :--- | :--- | :--- | :--- |");
        for (k, r) in &c.resources {
            let bar = render_bar(r);
            let u = if r.unit.is_empty() {
                String::new()
            } else {
                format!(" {}", r.unit)
            };
            let rc = r.recharge.as_deref().unwrap_or("—");
            let _ = writeln!(
                out,
                "| **{k}** | `{}/{}`{} | `{rc}` | `{bar}` |",
                r.current, r.max, u
            );
        }
        let _ = writeln!(out);
    }

    if !c.stats.is_empty() {
        let _ = writeln!(out, "### Current Attributes / Stats\n");
        let _ = writeln!(out, "| Attribute | Current | Change vs Initial |");
        let _ = writeln!(out, "| :--- | ---: | ---: |");
        for (k, v) in &c.stats {
            let base = b.initial_stats.get(k).copied().unwrap_or(0);
            let diff = v - base;
            let delta_str = if diff > 0 {
                format!("+{diff}")
            } else if diff < 0 {
                format!("{diff}")
            } else {
                "—".to_string()
            };
            let _ = writeln!(out, "| {k} | **{v}** | {delta_str} |");
        }
        let _ = writeln!(out);
    }

    if let Some(prof) = profile {
        if !prof.avatar.is_empty() {
            let av = &prof.avatar;
            let _ = writeln!(out, "### Avatar, Body, Proportions & Wardrobe\n");
            if !av.appearance_stage.is_empty() {
                let _ = writeln!(out, "> **Appearance Stage:** {}\n", av.appearance_stage);
            }
            if !av.avatar_summary.is_empty() {
                let _ = writeln!(out, "{}\n", av.avatar_summary);
            }
            let mut body_rows: Vec<(&str, String)> = Vec::new();
            if !av.height.is_empty() || !av.baseline_height.is_empty() {
                let h_str = if !av.baseline_height.is_empty() && !av.height.is_empty() {
                    match crate::autonomy::compute_measurement_delta(
                        &av.baseline_height,
                        &av.height,
                    ) {
                        Some(ref d) if d != "—" => {
                            format!("{} *(baseline: {}, Δ {d})*", av.height, av.baseline_height)
                        }
                        _ => av.height.clone(),
                    }
                } else if !av.height.is_empty() {
                    av.height.clone()
                } else {
                    format!("{} *(baseline)*", av.baseline_height)
                };
                body_rows.push(("Height", h_str));
            }
            if !av.weight.is_empty() || !av.baseline_weight.is_empty() {
                let w_str = if !av.baseline_weight.is_empty() && !av.weight.is_empty() {
                    match crate::autonomy::compute_measurement_delta(
                        &av.baseline_weight,
                        &av.weight,
                    ) {
                        Some(ref d) if d != "—" => {
                            format!("{} *(baseline: {}, Δ {d})*", av.weight, av.baseline_weight)
                        }
                        _ => av.weight.clone(),
                    }
                } else if !av.weight.is_empty() {
                    av.weight.clone()
                } else {
                    format!("{} *(baseline)*", av.baseline_weight)
                };
                body_rows.push(("Weight", w_str));
            }
            if !av.chronological_age.is_empty()
                || !av.apparent_age.is_empty()
                || av.lifespan_years.is_some()
            {
                let age_str = format!(
                    "Chronological: {} | Apparent: {}{}",
                    non_empty(&av.chronological_age),
                    non_empty(&av.apparent_age),
                    av.lifespan_years
                        .map(|y| format!(" | Lifespan: ~{y} yrs"))
                        .unwrap_or_default()
                );
                body_rows.push(("Age & Lifespan", age_str));
            }
            if !av.body_type_or_build.is_empty() {
                body_rows.push(("Build", av.body_type_or_build.clone()));
            }
            if !av.silhouette.is_empty() {
                body_rows.push(("Silhouette", av.silhouette.clone()));
            }
            if !av.posture_and_gait.is_empty() {
                body_rows.push(("Posture & Gait", av.posture_and_gait.clone()));
            }
            if !av.proportions_summary.is_empty() {
                body_rows.push(("Proportions", av.proportions_summary.clone()));
            }
            if !av.clothing_fit.is_empty() {
                body_rows.push(("Clothing Fit", av.clothing_fit.clone()));
            }
            if !av.perceived_change_note.is_empty() {
                body_rows.push(("Self-Perceived Change", av.perceived_change_note.clone()));
            }
            if !av.transformation_trajectory.is_empty() {
                body_rows.push((
                    "Active Trajectory *(GM Only)*",
                    av.transformation_trajectory.clone(),
                ));
            }
            if !av.face_shape_and_features.is_empty() {
                body_rows.push(("Face", av.face_shape_and_features.clone()));
            }
            if !av.eyes.is_empty() {
                body_rows.push(("Eyes", av.eyes.clone()));
            }
            if !av.skin_tone_and_texture.is_empty() {
                body_rows.push(("Skin", av.skin_tone_and_texture.clone()));
            }
            if !av.hair.is_empty() {
                body_rows.push(("Hair", av.hair.clone()));
            }
            if !av.facial_hair.is_empty() {
                body_rows.push(("Facial Hair", av.facial_hair.clone()));
            }
            if !av.voice_and_speech.is_empty() {
                body_rows.push(("Voice & Speech", av.voice_and_speech.clone()));
            }
            if !av.scent_or_aura.is_empty() {
                body_rows.push(("Scent / Aura", av.scent_or_aura.clone()));
            }
            if !body_rows.is_empty() {
                let _ = writeln!(out, "| Aspect | Current Observable Details |");
                let _ = writeln!(out, "| :--- | :--- |");
                for (k, v) in body_rows {
                    let _ = writeln!(out, "| **{k}** | {} |", escape_pipe(&v));
                }
                let _ = writeln!(out);
            }
            let m_rows = av.measurement_rows();
            if !m_rows.is_empty() {
                if !av.baseline_measurements.is_empty() {
                    let _ = writeln!(out, "**Measurements (Baseline vs. Current):**");
                    let _ = writeln!(out, "| Measurement | Baseline | Current | Change (Δ) |");
                    let _ = writeln!(out, "| :--- | :--- | :--- | :--- |");
                    for (mk, mb, mc, md) in &m_rows {
                        let _ = writeln!(
                            out,
                            "| **{mk}** | {} | {} | {} |",
                            escape_pipe(non_empty(mb)),
                            escape_pipe(non_empty(mc)),
                            escape_pipe(md)
                        );
                    }
                } else {
                    let _ = writeln!(out, "**Measurements:**");
                    let _ = writeln!(out, "| Measurement | Current |");
                    let _ = writeln!(out, "| :--- | :--- |");
                    for (mk, _, mc, _) in &m_rows {
                        let _ = writeln!(out, "| **{mk}** | {} |", escape_pipe(non_empty(mc)));
                    }
                }
                let _ = writeln!(out);
            }
            if !av.transformation_log.is_empty() {
                let _ = writeln!(out, "**Transformation Checkpoints:**");
                let _ = writeln!(
                    out,
                    "| Stage | World Time | Height / Weight | Key Metrics | Summary |"
                );
                let _ = writeln!(out, "| :--- | :--- | :--- | :--- | :--- |");
                for cp in &av.transformation_log {
                    let hw = [cp.height.as_str(), cp.weight.as_str()]
                        .into_iter()
                        .filter(|s| !s.trim().is_empty())
                        .collect::<Vec<_>>()
                        .join(" / ");
                    let km = ["Shoulders", "Chest", "Waist", "Hips"]
                        .into_iter()
                        .filter_map(|k| cp.measurements.get(k).map(|v| format!("{k} {v}")))
                        .collect::<Vec<_>>()
                        .join(", ");
                    let _ = writeln!(
                        out,
                        "| **{}** | {} | {} | {} | {} |",
                        escape_pipe(non_empty(&cp.stage)),
                        escape_pipe(non_empty(&cp.world_time)),
                        escape_pipe(non_empty(&hw)),
                        escape_pipe(non_empty(&km)),
                        escape_pipe(non_empty(&cp.summary))
                    );
                }
                let _ = writeln!(out);
            }
            if !av.permanent_markers.is_empty() {
                let _ = writeln!(out, "**Permanent Markers (Scars, Tattoos, Marks):**");
                for m in &av.permanent_markers {
                    let _ = writeln!(
                        out,
                        "- **{}** ({}): {}{}",
                        m.kind,
                        m.location,
                        m.description,
                        if m.origin_or_story.is_empty() {
                            String::new()
                        } else {
                            format!(" — *{}*", m.origin_or_story)
                        }
                    );
                }
                let _ = writeln!(out);
            }
            if let Some(o) = av.active_outfit_ref() {
                let _ = writeln!(
                    out,
                    "**Active Outfit:** {} ({}) — {}\n",
                    o.name,
                    non_empty(&o.occasion),
                    if !o.description.is_empty() {
                        &o.description
                    } else {
                        &o.notes
                    }
                );
            }
        }

        let has_psych = !prof.temperament.trim().is_empty()
            || !prof.quirks.is_empty()
            || !prof.habits.is_empty()
            || !prof.likes.is_empty()
            || !prof.dislikes.is_empty()
            || !prof.values_and_principles.is_empty()
            || !prof.fears.is_empty()
            || !prof.emotional_state.is_default();
        if has_psych {
            let _ = writeln!(out, "### Temperament, Quirks & Personal Tastes\n");
            if !prof.temperament.trim().is_empty() {
                let _ = writeln!(out, "- **Temperament:** {}", prof.temperament.trim());
            }
            if !prof.emotional_state.is_default() {
                let _ = writeln!(
                    out,
                    "- **Live Mood:** {}",
                    prof.emotional_state.format_compact()
                );
            }
            if !prof.quirks.is_empty() {
                let _ = writeln!(out, "- **Quirks & Tells:** {}", prof.quirks.join(" · "));
            }
            if !prof.habits.is_empty() {
                let _ = writeln!(out, "- **Habits:** {}", prof.habits.join(" · "));
            }
            if !prof.likes.is_empty() {
                let _ = writeln!(out, "- **Likes:** {}", prof.likes.join(" · "));
            }
            if !prof.dislikes.is_empty() {
                let _ = writeln!(out, "- **Dislikes:** {}", prof.dislikes.join(" · "));
            }
            if !prof.values_and_principles.is_empty() {
                let _ = writeln!(
                    out,
                    "- **Values & Principles:** {}",
                    prof.values_and_principles.join(" · ")
                );
            }
            if !prof.fears.is_empty() {
                let _ = writeln!(out, "- **Fears:** {}", prof.fears.join(" · "));
            }
            let _ = writeln!(out);
        }

        if !prof.titles.is_empty() {
            let _ = writeln!(out, "### Titles & Epithets\n");
            let _ = writeln!(
                out,
                "| Title | Kind | Active | Source | Mechanical Effect |"
            );
            let _ = writeln!(out, "| :--- | :--- | :---: | :--- | :--- |");
            for t in &prof.titles {
                let _ = writeln!(
                    out,
                    "| **{}** | `{}` | {} | {} | {} |",
                    escape_pipe(&t.name),
                    t.kind,
                    if t.equipped { "Equipped" } else { "Stored" },
                    escape_pipe(non_empty(&t.source)),
                    escape_pipe(non_empty(&t.mechanical_effect))
                );
            }
            let _ = writeln!(out);
        }

        if !prof.traits_and_perks.is_empty() {
            let _ = writeln!(out, "### Innate Traits, Physique & Perks\n");
            let _ = writeln!(out, "| Trait | Category | Grade | Effect |");
            let _ = writeln!(out, "| :--- | :--- | :--- | :--- |");
            for tr in &prof.traits_and_perks {
                let _ = writeln!(
                    out,
                    "| **{}** | `{}` | {} | {} |",
                    escape_pipe(&tr.name),
                    tr.category,
                    non_empty(&tr.rank_or_grade),
                    escape_pipe(if !tr.effect.is_empty() {
                        &tr.effect
                    } else {
                        &tr.notes
                    })
                );
            }
            let _ = writeln!(out);
        }

        if !prof.stat_training.is_empty() || prof.unspent_stat_points > 0 {
            let _ = writeln!(
                out,
                "### Stat Training XP (Segregated Attribute Conditioning)\n"
            );
            if prof.unspent_stat_points > 0 {
                let _ = writeln!(
                    out,
                    "> **Unspent Stat Points:** `{}`\n",
                    prof.unspent_stat_points
                );
            }
            if !prof.stat_training.is_empty() {
                let _ = writeln!(
                    out,
                    "| Stat | Training XP | Total XP | Points Gained | Notes |"
                );
                let _ = writeln!(out, "| :--- | ---: | ---: | ---: | :--- |");
                for (st, e) in &prof.stat_training {
                    let _ = writeln!(
                        out,
                        "| **{st}** | `{}/{}` | `{}` | `+{}` | {} |",
                        e.current_xp,
                        e.xp_to_next,
                        e.cumulative_xp,
                        e.points_gained_from_training,
                        escape_pipe(&e.training_notes)
                    );
                }
                let _ = writeln!(out);
            }
        }

        if !prof.jobs.is_empty() {
            let _ = writeln!(out, "### Jobs, Classes & Occupations (Segregated Job XP)\n");
            let _ = writeln!(
                out,
                "| Job / Class | Role | Level & Rank | Job XP (Stage / Total) | Perks & Notes |"
            );
            let _ = writeln!(out, "| :--- | :--- | :--- | ---: | :--- |");
            for j in &prof.jobs {
                let rank_lbl = if j.tier_or_rank.is_empty() {
                    format!("Lv {}", j.level)
                } else {
                    format!("Lv {} ({})", j.level, j.tier_or_rank)
                };
                let mut pn = Vec::new();
                if !j.perks_and_features.is_empty() {
                    pn.push(j.perks_and_features.join("; "));
                }
                if !j.notes.is_empty() {
                    pn.push(j.notes.clone());
                }
                let _ = writeln!(
                    out,
                    "| **{}**{} | `{}` | {} | `{}/{}` (total `{}`) | {} |",
                    escape_pipe(&j.name),
                    if j.active { "" } else { " *(Inactive)*" },
                    j.role,
                    rank_lbl,
                    j.current_xp,
                    j.xp_to_next,
                    j.cumulative_xp,
                    escape_pipe(&pn.join(" | "))
                );
            }
            let _ = writeln!(out);
        }

        if !prof.proficiencies.is_empty() {
            let _ = writeln!(out, "### Formal Proficiencies\n");
            let _ = writeln!(
                out,
                "| Proficiency | Category | Rank | XP | Bonus | Notes |"
            );
            let _ = writeln!(out, "| :--- | :--- | :--- | ---: | :--- | :--- |");
            for p in &prof.proficiencies {
                let _ = writeln!(
                    out,
                    "| **{}** | `{}` | {} | `{}/{}` | {} | {} |",
                    escape_pipe(&p.name),
                    p.category,
                    p.rank,
                    p.xp,
                    p.xp_to_next,
                    non_empty(&p.bonus),
                    escape_pipe(&p.notes)
                );
            }
            let _ = writeln!(out);
        }

        if prof.mobility.is_configured() {
            let m = &prof.mobility;
            let _ = writeln!(out, "### Mobility, Business Travel & Networking\n");
            let _ = writeln!(
                out,
                "- **Prominent:** `{}` | **Mode:** `{}` | **Status:** `{}` | **Home Base:** {} | **Cadence:** every {}d (stay {}d, `{}`)",
                m.prominent,
                m.mobility_mode,
                m.current_status,
                m.home_place_id
                    .as_deref()
                    .map(|h| link_from_subdir(h, "..", name_map))
                    .unwrap_or_else(|| "*Unset*".to_string()),
                m.trip_cadence_days,
                m.stay_duration_days,
                m.travel_speed_mode
            );
            if !m.preferred_destinations.is_empty() {
                let stops: Vec<String> = m
                    .preferred_destinations
                    .iter()
                    .map(|d| link_from_subdir(d, "..", name_map))
                    .collect();
                let _ = writeln!(
                    out,
                    "- **Business / Networking Circuit:** {}",
                    stops.join(" -> ")
                );
            }
            if let Some(ref tr) = m.active_trip {
                let _ = writeln!(
                    out,
                    "- **Active Trip:** {} -> {} (`{}`) | Departed: {} | ETA: {} | Return After: {}{}",
                    link_from_subdir(&tr.origin_place_id, "..", name_map),
                    link_from_subdir(&tr.destination_place_id, "..", name_map),
                    tr.purpose,
                    tr.departed_at_world_time,
                    tr.eta_world_time,
                    tr.return_after_world_time,
                    if tr.detour_note.is_empty() {
                        String::new()
                    } else {
                        format!(" | *{}*", tr.detour_note)
                    }
                );
            }
            if !m.recent_engagements.is_empty() {
                let _ = writeln!(out, "\n**Recent Business & Networking Engagements:**");
                for eng in m.recent_engagements.iter().rev().take(5) {
                    let _ = writeln!(
                        out,
                        "- [{}] ({}) {}",
                        eng.world_time, eng.purpose, eng.summary
                    );
                }
            }
            let _ = writeln!(out);
        }
    }

    if !progressions.is_empty() {
        let _ = writeln!(out, "### Progression, Realms & Parallel Tracks\n");
        let _ = writeln!(
            out,
            "| Track | Kind | Current Stage | XP (Stage / Total) | Mod | Status | Properties & Halt Conditions |"
        );
        let _ = writeln!(out, "| :--- | :--- | :--- | ---: | ---: | :--- | :--- |");
        for tr in progressions {
            let status_txt = if tr.at_bottleneck {
                format!("**BOTTLENECK** ({})", tr.status)
            } else {
                tr.status.clone()
            };
            let mut details = Vec::new();
            if !tr.active_properties.is_empty() {
                details.push(format!("Props: {}", tr.active_properties.join("; ")));
            }
            if !tr.halt_conditions.is_empty() {
                details.push(format!("Halts: {}", tr.halt_conditions.join("; ")));
            }
            if let Some(ref src) = tr.source_text_id {
                let link = link_from_subdir(src, "..", name_map);
                if !tr.manual_title.is_empty() && !link.contains(&tr.manual_title) {
                    details.push(format!("Manual: {} ({})", tr.manual_title, link));
                } else {
                    details.push(format!("Manual: {link}"));
                }
            } else if let Some(ref src_it) = tr.source_item_id {
                details.push(format!(
                    "Manual Item: {}",
                    link_from_subdir(src_it, "..", name_map)
                ));
            } else if !tr.manual_title.is_empty() {
                details.push(format!("Manual: {}", tr.manual_title));
            }
            if !tr.manual_notes.is_empty() {
                details.push(format!("Manual Notes: {}", tr.manual_notes));
            }
            let _ = writeln!(
                out,
                "| **{}** (`{}`) | `{}` | {} | `{}/{}` (total `{}`) | `{:+}` | {} | {} |",
                tr.name,
                tr.track_id,
                tr.track_kind,
                tr.format_stage(),
                tr.current_xp,
                tr.xp_to_next,
                tr.cumulative_xp,
                tr.check_modifier,
                status_txt,
                escape_pipe(&details.join(" | "))
            );
        }
        let _ = writeln!(out);
    }

    let _ = writeln!(out, "### Active Status Effects & Conditions\n");
    if c.conditions.is_empty() {
        let _ = writeln!(out, "*None active.*\n");
    } else {
        let _ = writeln!(
            out,
            "| Condition | Kind | Severity | Duration | Source | Notes |"
        );
        let _ = writeln!(out, "| :--- | :--- | :--- | :--- | :--- | :--- |");
        for cond in &c.conditions {
            let _ = writeln!(
                out,
                "| **{}** | `{}` | {} | {} | {} | {} |",
                cond.name,
                cond.kind,
                non_empty(&cond.severity),
                non_empty(&cond.duration),
                non_empty(&cond.source),
                escape_pipe(&cond.notes)
            );
        }
        let _ = writeln!(out);
    }

    // Split Equipment into Equipped Gear & Carried Inventory
    let equipped: Vec<_> = c.equipment.iter().filter(|i| i.equipped).collect();
    let carried: Vec<_> = c.equipment.iter().filter(|i| !i.equipped).collect();

    let format_item_notes_with_fit = |item: &crate::models::Item| -> String {
        let mut parts = Vec::new();
        if !item.description.trim().is_empty() {
            parts.push(item.description.trim().to_string());
        }
        if !item.garment_measurements.is_empty() {
            let mut mkeys: Vec<&String> = item.garment_measurements.keys().collect();
            mkeys.sort_by(|a, b| {
                crate::autonomy::measurement_sort_rank(a)
                    .cmp(&crate::autonomy::measurement_sort_rank(b))
                    .then_with(|| a.to_lowercase().cmp(&b.to_lowercase()))
            });
            let dim_str: Vec<String> = mkeys
                .into_iter()
                .map(|k| format!("{k}: {}", item.garment_measurements[k]))
                .collect();
            let cut_taper: Vec<&str> = [item.garment_cut.as_str(), item.garment_taper.as_str()]
                .into_iter()
                .filter(|s| !s.trim().is_empty())
                .collect();
            let cut_lbl = if cut_taper.is_empty() {
                String::new()
            } else {
                format!(" ({})", cut_taper.join(" / "))
            };
            parts.push(format!("Size{cut_lbl}: {}", dim_str.join(", ")));
            if let Some(prof) = profile {
                if let Some(rep) = crate::autonomy::evaluate_garment_fit(item, &prof.avatar) {
                    parts.push(format!("Live Fit: **{}**", rep.summary));
                }
            }
        }
        parts.join(" | ")
    };

    let _ = writeln!(out, "### Current Equipment & Inventory\n");
    if !c.equipment.is_empty() {
        let mut tag_counts: BTreeMap<String, usize> = BTreeMap::new();
        for item in &c.equipment {
            for t in crate::models::normalize_item_tags(&item.tags) {
                *tag_counts.entry(t).or_insert(0) += 1;
            }
        }
        if !tag_counts.is_empty() {
            let mut pairs: Vec<(String, usize)> = tag_counts.into_iter().collect();
            pairs.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
            let summary_line: Vec<String> = pairs
                .into_iter()
                .map(|(t, n)| format!("`{t}` ({n})"))
                .collect();
            let _ = writeln!(out, "> **Inventory Tags:** {}\n", summary_line.join(" · "));
        }
    }
    if !equipped.is_empty() {
        let _ = writeln!(out, "**Equipped Gear:**\n");
        let _ = writeln!(
            out,
            "| Slot | Item | Qty | Tags | Durability | Notes & Live Fit |"
        );
        let _ = writeln!(out, "| :--- | :--- | ---: | :--- | :--- | :--- |");
        for item in &equipped {
            let tags = if item.tags.is_empty() {
                "—".to_string()
            } else {
                item.tags.join(", ")
            };
            let notes_txt = format_item_notes_with_fit(item);
            let _ = writeln!(
                out,
                "| {} | **{}** | {} | {} | {} | {} |",
                item.slot.as_deref().unwrap_or("Equipped"),
                item.name,
                item.quantity,
                escape_pipe(&tags),
                item.durability.as_deref().unwrap_or("—"),
                escape_pipe(&notes_txt)
            );
        }
        let _ = writeln!(out);
    }
    if !carried.is_empty() {
        let _ = writeln!(out, "**Carried Inventory:**\n");
        if carried.len() > 6 {
            let mut grouped: BTreeMap<String, Vec<&crate::models::Item>> = BTreeMap::new();
            for item in &carried {
                let grp =
                    crate::models::primary_item_group(&item.tags, item.slot.as_deref(), &item.name);
                grouped.entry(grp).or_default().push(item);
            }
            for (grp, list) in grouped {
                let _ = writeln!(out, "#### {grp} ({})\n", list.len());
                let _ = writeln!(out, "| Item | Qty | Tags | Notes & Sizing |");
                let _ = writeln!(out, "| :--- | ---: | :--- | :--- |");
                for item in list {
                    let tags = if item.tags.is_empty() {
                        "—".to_string()
                    } else {
                        item.tags.join(", ")
                    };
                    let notes_txt = format_item_notes_with_fit(item);
                    let _ = writeln!(
                        out,
                        "| **{}** | {} | {} | {} |",
                        item.name,
                        item.quantity,
                        escape_pipe(&tags),
                        escape_pipe(&notes_txt)
                    );
                }
                let _ = writeln!(out);
            }
        } else {
            let _ = writeln!(out, "| Item | Qty | Tags | Notes & Sizing |");
            let _ = writeln!(out, "| :--- | ---: | :--- | :--- |");
            for item in &carried {
                let tags = if item.tags.is_empty() {
                    "—".to_string()
                } else {
                    item.tags.join(", ")
                };
                let notes_txt = format_item_notes_with_fit(item);
                let _ = writeln!(
                    out,
                    "| **{}** | {} | {} | {} |",
                    item.name,
                    item.quantity,
                    escape_pipe(&tags),
                    escape_pipe(&notes_txt)
                );
            }
            let _ = writeln!(out);
        }
    }
    if equipped.is_empty() && carried.is_empty() {
        let _ = writeln!(out, "*No equipment or carried items.*\n");
    }

    if !c.skills.is_empty() {
        let _ = writeln!(out, "### Current Skills\n");
        let _ = writeln!(out, "| Skill | Stat | Rank | XP | Modifier | Description |");
        let _ = writeln!(out, "| :--- | :--- | :--- | ---: | :--- | :--- |");
        for s in &c.skills {
            let _ = writeln!(
                out,
                "| **{}** | {} | {} | {} | {} | {} |",
                s.name,
                s.governing_stat.as_deref().unwrap_or("—"),
                s.rank,
                s.xp,
                s.modifier.as_deref().unwrap_or("—"),
                escape_pipe(&s.description)
            );
        }
        let _ = writeln!(out);
    }

    if !c.techniques.is_empty() {
        let _ = writeln!(out, "### Current Techniques & Abilities\n");
        let _ = writeln!(out, "| Technique | Tier | Cost | Cooldown | Mastery | Effect | Manual & Cultivation Notes |");
        let _ = writeln!(out, "| :--- | :--- | :--- | :--- | :--- | :--- | :--- |");
        for t in &c.techniques {
            let eff = if !t.effect.is_empty() {
                &t.effect
            } else {
                &t.description
            };
            let mut mparts = Vec::new();
            if let Some(ref src) = t.source_text_id {
                mparts.push(format!("Manual: {}", link_from_subdir(src, "..", name_map)));
            } else if let Some(ref src_it) = t.source_item_id {
                mparts.push(format!(
                    "Manual: {}",
                    link_from_subdir(src_it, "..", name_map)
                ));
            } else if !t.manual_title.is_empty() {
                mparts.push(format!("Manual: {}", t.manual_title));
            }
            if let Some(ref pt) = t.progression_track_id {
                mparts.push(format!("Track: `{pt}`"));
            }
            if !t.manual_notes.is_empty() {
                mparts.push(format!("Notes: {}", t.manual_notes));
            }
            let manual_col = if mparts.is_empty() {
                "—".to_string()
            } else {
                escape_pipe(&mparts.join(" | "))
            };
            let _ = writeln!(
                out,
                "| **{}** | {} | {} | {} | {} | {} | {} |",
                t.name,
                non_empty(&t.tier),
                non_empty(&t.cost),
                non_empty(&t.cooldown),
                non_empty(&t.mastery),
                escape_pipe(eff),
                manual_col
            );
        }
        let _ = writeln!(out);
    }

    let structured_goals: &[crate::autonomy::StructuredGoal] = profile
        .map(|p| p.structured_goals.as_slice())
        .unwrap_or(&[]);
    if !structured_goals.is_empty() || !c.active_goals.is_empty() || !c.completed_goals.is_empty() {
        let _ = writeln!(out, "### Goals & Objectives\n");
        let mut seen_goal_texts: std::collections::HashSet<String> =
            std::collections::HashSet::new();
        if !structured_goals.is_empty() {
            let mut active_sg: Vec<&crate::autonomy::StructuredGoal> = structured_goals
                .iter()
                .filter(|g| {
                    !matches!(
                        g.status.to_ascii_lowercase().as_str(),
                        "completed" | "abandoned"
                    )
                })
                .collect();
            active_sg.sort_by(|a, b| b.priority.cmp(&a.priority).then(a.goal_id.cmp(&b.goal_id)));
            for g in &active_sg {
                seen_goal_texts.insert(g.description.trim().to_ascii_lowercase());
                let dl = g
                    .deadline
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .map(|d| format!(" *(deadline: {d})*"))
                    .unwrap_or_default();
                let st_tag = if g.status.eq_ignore_ascii_case("blocked") {
                    " **[BLOCKED]**"
                } else {
                    ""
                };
                let _ = writeln!(
                    out,
                    "- [ ] {} *(P{} · `{}/{}`)*{}{}",
                    g.description, g.priority, g.progress, g.target, st_tag, dl
                );
            }
            for g in structured_goals.iter().filter(|g| {
                matches!(
                    g.status.to_ascii_lowercase().as_str(),
                    "completed" | "abandoned"
                )
            }) {
                seen_goal_texts.insert(g.description.trim().to_ascii_lowercase());
                let tag = if g.status.eq_ignore_ascii_case("abandoned") {
                    " *(abandoned)*"
                } else {
                    ""
                };
                let _ = writeln!(out, "- [x] {}{}", g.description, tag);
            }
        }
        for g in &c.active_goals {
            if seen_goal_texts.insert(g.trim().to_ascii_lowercase()) {
                let _ = writeln!(out, "- [ ] {g}");
            }
        }
        for g in &c.completed_goals {
            if seen_goal_texts.insert(g.trim().to_ascii_lowercase()) {
                let _ = writeln!(out, "- [x] {g}");
            }
        }
        let _ = writeln!(out);
    }

    if !personas.is_empty() {
        let _ = writeln!(out, "### Personas & Cover Identities\n");
        let _ = writeln!(
            out,
            "| Persona ID | Display Name | Role / Cover | Active | Status | Known Linked By |"
        );
        let _ = writeln!(out, "| :--- | :--- | :--- | :---: | :--- | :--- |");
        for p in personas {
            let known = if p.known_linked_by.is_empty() {
                "—".to_string()
            } else {
                p.known_linked_by
                    .iter()
                    .map(|k| link_from_subdir(k, "..", name_map))
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            let _ = writeln!(
                out,
                "| `{}` | **{}** | {} | {} | `{}` | {} |",
                p.id,
                escape_pipe(&p.display_name),
                escape_pipe(non_empty(&p.cover_role)),
                if p.active { "**YES**" } else { "no" },
                p.status,
                known
            );
            if !p.public_summary.is_empty() {
                let _ = writeln!(
                    out,
                    "\n> **{} (`{}`):** {}",
                    p.display_name, p.id, p.public_summary
                );
            }
            if !p.gm_notes.is_empty() {
                let _ = writeln!(out, "> **GM Cover Notes (`{}`):** {}", p.id, p.gm_notes);
            }
        }
        let _ = writeln!(out);
    }

    if !relations.is_empty() {
        let persona_id_set: std::collections::BTreeSet<&str> =
            personas.iter().map(|p| p.id.as_str()).collect();
        let _ = writeln!(out, "### Relationships & Knowledge Graph Links\n");
        let _ = writeln!(
            out,
            "| Relation | Target | Persona Scope | Strength | Notes |"
        );
        let _ = writeln!(out, "| :--- | :--- | :--- | ---: | :--- |");
        for r in relations {
            let (dir, other_id, scope) = if r.source_id == b.id {
                (
                    r.relation_type.clone(),
                    r.target_id.clone(),
                    "true_identity".to_string(),
                )
            } else if persona_id_set.contains(r.source_id.as_str()) {
                (
                    r.relation_type.clone(),
                    r.target_id.clone(),
                    format!("persona:`{}`", r.source_id),
                )
            } else if persona_id_set.contains(r.target_id.as_str()) {
                (
                    format!("← {}", r.relation_type),
                    r.source_id.clone(),
                    format!("persona:`{}`", r.target_id),
                )
            } else {
                (
                    format!("← {}", r.relation_type),
                    r.source_id.clone(),
                    "true_identity".to_string(),
                )
            };
            let strength = r
                .strength
                .map(|s| format!("{s:+}"))
                .unwrap_or_else(|| "—".to_string());
            let _ = writeln!(
                out,
                "| `{}` | {} | {} | {} | {} |",
                dir,
                link_from_subdir(&other_id, "..", name_map),
                scope,
                strength,
                escape_pipe(&r.notes)
            );
        }
        let _ = writeln!(out);
    }

    append_history_section(&mut out, histories, "..", name_map);

    // =========================================================================
    // SECTION 3: CHRONOLOGICAL EVENT & IMPACT LOG (AT THE END)
    // =========================================================================
    let _ = writeln!(out, "---\n");
    let _ = writeln!(out, "## 3. Event & Impact Log\n");
    if proj.event_log.is_empty() {
        let _ = writeln!(out, "*No recorded events yet.*\n");
    } else {
        let _ = writeln!(
            out,
            "| Seq | Session | In-World Time | Location | Event | Details |"
        );
        let _ = writeln!(out, "| ---: | ---: | :--- | :--- | :--- | :--- |");
        for ev in &proj.event_log {
            let loc = ev
                .location_id
                .as_deref()
                .map(|l| link_from_subdir(l, "..", name_map))
                .unwrap_or_else(|| "—".to_string());
            let _ = writeln!(
                out,
                "| `#{}` | S{} | {} | {} | **{}** | {} |",
                ev.seq,
                ev.session_number,
                ev.world_time,
                loc,
                event_kind_label(&ev.payload),
                escape_pipe(&ev.summary)
            );
        }
        let _ = writeln!(out);
    }

    out
}

pub fn render_place_markdown(
    proj: &PlaceProjection,
    relations: &[GraphRelation],
    histories: &[EntityHistoryEntry],
    grid_lines: &[String],
    name_map: &BTreeMap<String, (String, String)>,
) -> String {
    let b = &proj.baseline;
    let c = &proj.current;
    let mut out = String::new();

    let _ = writeln!(out, "---");
    let _ = writeln!(out, "id: {}", b.id);
    let _ = writeln!(out, "type: place");
    let _ = writeln!(out, "place_type: {}", b.place_type);
    if let Some(ref parent) = b.parent_place {
        let _ = writeln!(out, "parent_place: {parent}");
    }
    let _ = writeln!(out, "season: {}", c.current_season);
    if !b.tags.is_empty() {
        let _ = writeln!(out, "tags: [{}]", b.tags.join(", "));
    }
    let _ = writeln!(out, "last_event_seq: {}", c.last_event_seq);
    let _ = writeln!(out, "---\n");

    let _ = writeln!(out, "# {}\n", b.name);
    let _ = writeln!(
        out,
        "> **Place ID:** `{}` | **Type:** `{}` | [Campaign Index](../INDEX.md) | [Master Timeline](../TIMELINE.md)\n",
        b.id, b.place_type
    );

    // =========================================================================
    // SECTION 1: BASELINE GEOGRAPHY & SIGNIFICANCE
    // =========================================================================
    let _ = writeln!(out, "## 1. Baseline Geography & Significance\n");
    let _ = writeln!(out, "| Attribute | Baseline Detail |");
    let _ = writeln!(out, "| :--- | :--- |");
    if let Some(ref parent) = b.parent_place {
        let _ = writeln!(
            out,
            "| **Parent Region** | {} |",
            link_from_subdir(parent, "..", name_map)
        );
    }
    let _ = writeln!(out, "| **Terrain** | {} |", non_empty(&b.terrain));
    let _ = writeln!(out, "| **Climate** | {} |", non_empty(&b.climate));
    if let Some(ref f) = b.initial_faction {
        let _ = writeln!(out, "| **Initial Faction / Authority** | {f} |");
    }
    if !b.initial_danger_level.is_empty() {
        let _ = writeln!(
            out,
            "| **Baseline Danger Level** | {} |",
            b.initial_danger_level
        );
    }
    let _ = writeln!(out);

    if !b.description.is_empty() {
        let _ = writeln!(out, "{}\n", b.description);
    }
    if !b.notes.is_empty() {
        let _ = writeln!(out, "**GM Notes:** {}\n", b.notes);
    }

    if !b.seasonal_profiles.is_empty() {
        let _ = writeln!(out, "### Seasonal Profiles\n");
        let _ = writeln!(out, "| Season | Terrain & Environmental Effects |");
        let _ = writeln!(out, "| :--- | :--- |");
        for (season, desc) in &b.seasonal_profiles {
            let active_mark = if season.eq_ignore_ascii_case(&c.current_season) {
                " *(Current)*"
            } else {
                ""
            };
            let _ = writeln!(
                out,
                "| **{}**{} | {} |",
                season,
                active_mark,
                escape_pipe(desc)
            );
        }
        let _ = writeln!(out);
    }

    if !b.places_of_significance.is_empty() {
        let _ = writeln!(out, "### Baseline Places of Significance (Landmarks)\n");
        let _ = writeln!(out, "| Landmark | Kind | Initial Status | Description |");
        let _ = writeln!(out, "| :--- | :--- | :--- | :--- |");
        for l in &b.places_of_significance {
            let _ = writeln!(
                out,
                "| **{}** | {} | {} | {} |",
                l.name,
                non_empty(&l.kind),
                l.status,
                escape_pipe(&l.description)
            );
        }
        let _ = writeln!(out);
    }

    // =========================================================================
    // SECTION 2: CURRENT STATUS
    // =========================================================================
    let _ = writeln!(out, "---\n");
    let _ = writeln!(out, "## 2. Current Status\n");
    let _ = writeln!(
        out,
        "> **Season:** `{}` | **Weather:** {} | **Danger:** {} | **Controlling Faction:** {} | **Last Updated:** {} (Event `#{}`)\n",
        c.current_season,
        non_empty(&c.current_weather),
        non_empty(&c.danger_level),
        c.controlling_faction.as_deref().unwrap_or("Unclaimed"),
        c.last_world_time,
        c.last_event_seq
    );

    // Highlight current seasonal terrain note if defined
    if let Some((_, seasonal_note)) = b
        .seasonal_profiles
        .iter()
        .find(|(s, _)| s.eq_ignore_ascii_case(&c.current_season))
    {
        let _ = writeln!(
            out,
            "**Active Seasonal Condition ({}):** {}\n",
            c.current_season, seasonal_note
        );
    }

    let _ = writeln!(out, "### Active Local Conditions & Modifiers\n");
    if c.active_conditions.is_empty() {
        let _ = writeln!(out, "*No special active conditions.*\n");
    } else {
        for cond in &c.active_conditions {
            let _ = writeln!(out, "- {cond}");
        }
        let _ = writeln!(out);
    }

    let _ = writeln!(out, "### Characters Currently Present\n");
    if c.present_characters.is_empty() {
        let _ = writeln!(out, "*No tracked characters currently here.*\n");
    } else {
        for cid in &c.present_characters {
            let _ = writeln!(out, "- {}", link_from_subdir(cid, "..", name_map));
        }
        let _ = writeln!(out);
    }

    if !c.landmarks.is_empty() {
        let _ = writeln!(out, "### Current Status of Places of Significance\n");
        let _ = writeln!(out, "| Landmark | Kind | Current Status | Notes |");
        let _ = writeln!(out, "| :--- | :--- | :--- | :--- |");
        for l in &c.landmarks {
            let _ = writeln!(
                out,
                "| **{}** | {} | `{}` | {} |",
                l.name,
                non_empty(&l.kind),
                l.status,
                escape_pipe(&l.description)
            );
        }
        let _ = writeln!(out);
    }

    if !c.routes.is_empty() {
        let _ = writeln!(out, "### Connected Routes & Exits\n");
        let _ = writeln!(
            out,
            "| Destination | Travel Time | Difficulty | Status | Notes |"
        );
        let _ = writeln!(out, "| :--- | :--- | :--- | :--- | :--- |");
        for r in &c.routes {
            let _ = writeln!(
                out,
                "| {} | {} | {} | `{}` | {} |",
                link_from_subdir(&r.destination_id, "..", name_map),
                non_empty(&r.travel_time),
                non_empty(&r.terrain_difficulty),
                r.status,
                escape_pipe(&r.notes)
            );
        }
        let _ = writeln!(out);
    }

    if !grid_lines.is_empty() {
        let _ = writeln!(out, "### Map Grid Position & Neighbors\n");
        for line in grid_lines {
            let _ = writeln!(out, "{line}");
        }
        let _ = writeln!(out);
    }

    if !relations.is_empty() {
        let _ = writeln!(out, "### Knowledge Graph Links\n");
        let _ = writeln!(out, "| Relation | Entity | Notes |");
        let _ = writeln!(out, "| :--- | :--- | :--- |");
        for r in relations {
            let (dir, other_id) = if r.source_id == b.id {
                (r.relation_type.clone(), r.target_id.clone())
            } else {
                (format!("← {}", r.relation_type), r.source_id.clone())
            };
            let _ = writeln!(
                out,
                "| `{}` | {} | {} |",
                dir,
                link_from_subdir(&other_id, "..", name_map),
                escape_pipe(&r.notes)
            );
        }
        let _ = writeln!(out);
    }

    append_history_section(&mut out, histories, "..", name_map);

    // =========================================================================
    // SECTION 3: PLACE EVENT & HISTORY LOG (AT THE END)
    // =========================================================================
    let _ = writeln!(out, "---\n");
    let _ = writeln!(out, "## 3. Place Event & History Log\n");
    if proj.event_log.is_empty() {
        let _ = writeln!(out, "*No recorded events at this place yet.*\n");
    } else {
        let _ = writeln!(out, "| Seq | Session | In-World Time | Event | Summary |");
        let _ = writeln!(out, "| ---: | ---: | :--- | :--- | :--- |");
        for ev in &proj.event_log {
            let _ = writeln!(
                out,
                "| `#{}` | S{} | {} | **{}** | {} |",
                ev.seq,
                ev.session_number,
                ev.world_time,
                event_kind_label(&ev.payload),
                escape_pipe(&ev.summary)
            );
        }
        let _ = writeln!(out);
    }

    out
}

pub fn render_lore_markdown(
    lore: &LoreEntry,
    relations: &[GraphRelation],
    histories: &[EntityHistoryEntry],
    events: &[WorldEvent],
    name_map: &BTreeMap<String, (String, String)>,
) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "---");
    let _ = writeln!(out, "id: {}", lore.id);
    let _ = writeln!(out, "type: lore");
    let _ = writeln!(out, "category: {}", lore.category);
    let _ = writeln!(out, "visibility: {}", lore.visibility);
    let _ = writeln!(out, "always_include: {}", lore.always_include);
    if !lore.keywords.is_empty() {
        let _ = writeln!(out, "keywords: [{}]", lore.keywords.join(", "));
    }
    if !lore.tags.is_empty() {
        let _ = writeln!(out, "tags: [{}]", lore.tags.join(", "));
    }
    let _ = writeln!(out, "---\n");

    let _ = writeln!(out, "# {}\n", lore.title);
    let _ = writeln!(
        out,
        "> **Lore ID:** `{}` | **Category:** `{}` | **Visibility:** `{}` | [Campaign Index](../../INDEX.md) | [Master Timeline](../../TIMELINE.md)\n",
        lore.id, lore.category, lore.visibility
    );

    if !lore.summary.is_empty() {
        let _ = writeln!(out, "## Summary\n\n{}\n", lore.summary);
    }

    let _ = writeln!(out, "## World-Building & Reference\n\n{}\n", lore.body);

    if !lore.keywords.is_empty() {
        let _ = writeln!(
            out,
            "**Auto-Trigger Keywords:** {}\n",
            lore.keywords
                .iter()
                .map(|k| format!("`{k}`"))
                .collect::<Vec<_>>()
                .join(", ")
        );
    }

    if !lore.related_ids.is_empty() || !relations.is_empty() {
        let _ = writeln!(out, "## Cross-References\n");
        for rid in &lore.related_ids {
            let _ = writeln!(out, "- {}", link_from_subdir(rid, "../..", name_map));
        }
        for r in relations {
            let (dir, other_id) = if r.source_id == lore.id {
                (r.relation_type.clone(), r.target_id.clone())
            } else {
                (format!("← {}", r.relation_type), r.source_id.clone())
            };
            let _ = writeln!(
                out,
                "- `{}` {} — {}",
                dir,
                link_from_subdir(&other_id, "../..", name_map),
                r.notes
            );
        }
        let _ = writeln!(out);
    }

    append_history_section(&mut out, histories, "../..", name_map);

    let _ = writeln!(out, "---\n");
    let _ = writeln!(out, "## Chronicle & Discovery Log\n");
    if events.is_empty() {
        let _ = writeln!(
            out,
            "*Recorded at {} (no subsequent campaign events referencing this lore yet).*\n",
            lore.created_at_world_time
        );
    } else {
        for ev in events {
            let _ = writeln!(
                out,
                "- `[#{}]` **{}** — {}",
                ev.seq, ev.world_time, ev.summary
            );
        }
        let _ = writeln!(out);
    }

    out
}

pub fn render_text_markdown(
    t: &StoryText,
    relations: &[GraphRelation],
    histories: &[EntityHistoryEntry],
    events: &[WorldEvent],
    name_map: &BTreeMap<String, (String, String)>,
) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "---");
    let _ = writeln!(out, "id: {}", t.id);
    let _ = writeln!(out, "type: text");
    let _ = writeln!(out, "medium: {}", t.medium);
    let _ = writeln!(out, "subject: {}", t.subject);
    let _ = writeln!(out, "language: {}", t.language);
    let _ = writeln!(out, "condition: {}", t.condition);
    let _ = writeln!(out, "read_status: {}", t.read_status);
    if let Some(ref loc) = t.holder_or_location_id {
        let _ = writeln!(out, "holder_or_location: {loc}");
    }
    if !t.read_by.is_empty() {
        let _ = writeln!(out, "read_by: [{}]", t.read_by.join(", "));
    }
    if !t.keywords.is_empty() {
        let _ = writeln!(out, "keywords: [{}]", t.keywords.join(", "));
    }
    if !t.tags.is_empty() {
        let _ = writeln!(out, "tags: [{}]", t.tags.join(", "));
    }
    let _ = writeln!(out, "---\n");

    let _ = writeln!(out, "# {}\n", t.title);
    let _ = writeln!(
        out,
        "> **Text ID:** `{}` | **Medium:** `{}` | **Subject:** `{}` | **Status:** `{}` | [Campaign Index](../INDEX.md) | [Master Timeline](../TIMELINE.md)\n",
        t.id, t.medium, t.subject, t.read_status
    );

    let _ = writeln!(out, "## 1. Artifact & Bibliographic Profile\n");
    let _ = writeln!(out, "| Field | Value |");
    let _ = writeln!(out, "| :--- | :--- |");
    let _ = writeln!(out, "| **Medium** | {} |", t.medium);
    let _ = writeln!(out, "| **Subject** | {} |", t.subject);
    let _ = writeln!(out, "| **Author** | {} |", non_empty(&t.author));
    let _ = writeln!(out, "| **Language / Script** | {} |", t.language);
    let _ = writeln!(out, "| **Physical Condition** | {} |", t.condition);
    let _ = writeln!(out, "| **Read Status** | `{}` |", t.read_status);
    let holder = t
        .holder_or_location_id
        .as_deref()
        .map(|h| link_from_subdir(h, "..", name_map))
        .unwrap_or_else(|| "*Unknown*".to_string());
    let _ = writeln!(out, "| **Current Holder / Location** | {holder} |");
    let readers = if t.read_by.is_empty() {
        "*Not yet read by any tracked character*".to_string()
    } else {
        t.read_by
            .iter()
            .map(|r| link_from_subdir(r, "..", name_map))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let _ = writeln!(out, "| **Read / Studied By** | {readers} |\n");

    if !t.summary.is_empty() {
        let _ = writeln!(out, "**Outward Appearance / Overview:** {}\n", t.summary);
    }

    let _ = writeln!(out, "---\n");
    let _ = writeln!(out, "## 2. Readable In-World Text & Passages\n");
    let _ = writeln!(out, "{}\n", t.content);

    if !t.mechanics_or_unlocks.is_empty() {
        let _ = writeln!(out, "## 3. Story Revelations, Rituals & Unlocks\n");
        for u in &t.mechanics_or_unlocks {
            let _ = writeln!(out, "- {u}");
        }
        let _ = writeln!(out);
    }

    if !t.gm_notes.is_empty() {
        let _ = writeln!(out, "> **GM Notes (Hidden Context):** {}\n", t.gm_notes);
    }

    if !t.keywords.is_empty() {
        let _ = writeln!(
            out,
            "**Auto-Trigger Keywords:** {}\n",
            t.keywords
                .iter()
                .map(|k| format!("`{k}`"))
                .collect::<Vec<_>>()
                .join(", ")
        );
    }

    if !t.related_ids.is_empty() || !relations.is_empty() {
        let _ = writeln!(out, "### Cross-References\n");
        for rid in &t.related_ids {
            let _ = writeln!(out, "- {}", link_from_subdir(rid, "..", name_map));
        }
        for r in relations {
            let (dir, other_id) = if r.source_id == t.id {
                (r.relation_type.clone(), r.target_id.clone())
            } else {
                (format!("← {}", r.relation_type), r.source_id.clone())
            };
            let _ = writeln!(
                out,
                "- `{}` {} — {}",
                dir,
                link_from_subdir(&other_id, "..", name_map),
                r.notes
            );
        }
        let _ = writeln!(out);
    }

    append_history_section(&mut out, histories, "..", name_map);

    let _ = writeln!(out, "---\n");
    let _ = writeln!(out, "## 4. Provenance & Reading Log\n");
    if events.is_empty() {
        let _ = writeln!(
            out,
            "*Cataloged at {} (no discovery or reading events logged yet).*\n",
            t.created_at_world_time
        );
    } else {
        for ev in events {
            let _ = writeln!(
                out,
                "- `[#{}]` **{}** — {}",
                ev.seq, ev.world_time, ev.summary
            );
        }
        let _ = writeln!(out);
    }

    out
}

pub fn render_item_markdown(
    it: &CatalogItem,
    relations: &[GraphRelation],
    histories: &[EntityHistoryEntry],
    events: &[WorldEvent],
    name_map: &BTreeMap<String, (String, String)>,
) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "---");
    let _ = writeln!(out, "id: {}", it.id);
    let _ = writeln!(out, "type: item");
    let _ = writeln!(out, "item_type: {}", it.item_type);
    if !it.rarity_or_tier.is_empty() {
        let _ = writeln!(out, "rarity: {}", it.rarity_or_tier);
    }
    if let Some(ref h) = it.current_holder_id {
        let _ = writeln!(out, "current_holder: {h}");
    }
    if let Some(ref tid) = it.linked_text_id {
        let _ = writeln!(out, "linked_text: {tid}");
    }
    if !it.tags.is_empty() {
        let _ = writeln!(out, "tags: [{}]", it.tags.join(", "));
    }
    let _ = writeln!(out, "---\n");

    let _ = writeln!(out, "# {}\n", it.name);
    let _ = writeln!(
        out,
        "> **Item ID:** `{}` | **Type:** `{}` | **Condition:** `{}` | [Campaign Index](../INDEX.md) | [Master Timeline](../TIMELINE.md)\n",
        it.id, it.item_type, it.condition_or_durability
    );

    let _ = writeln!(out, "## 1. Artifact, Ownership & Significance\n");
    let _ = writeln!(out, "| Field | Value |");
    let _ = writeln!(out, "| :--- | :--- |");
    let _ = writeln!(out, "| **Item Type** | `{}` |", it.item_type);
    if !it.rarity_or_tier.is_empty() {
        let _ = writeln!(out, "| **Rarity / Tier** | {} |", it.rarity_or_tier);
    }
    if let Some(ref slot) = it.slot {
        let _ = writeln!(out, "| **Equip Slot** | {slot} |");
    }
    let _ = writeln!(out, "| **Quantity** | {} |", it.quantity);
    let _ = writeln!(
        out,
        "| **Condition / Durability** | {} |",
        it.condition_or_durability
    );
    let _ = writeln!(
        out,
        "| **Origin & Maker** | {} |",
        non_empty(&it.origin_and_maker)
    );
    let holder = it
        .current_holder_id
        .as_deref()
        .map(|h| link_from_subdir(h, "..", name_map))
        .unwrap_or_else(|| "*Unknown / Unclaimed*".to_string());
    let _ = writeln!(
        out,
        "| **Current Holder / Location** | {}{} |",
        holder,
        if it.equipped { " *(Equipped)*" } else { "" }
    );
    let prev = if it.previous_owners.is_empty() {
        "*None recorded*".to_string()
    } else {
        it.previous_owners
            .iter()
            .map(|o| {
                let slug = slugify(o);
                if name_map.contains_key(&slug) {
                    link_from_subdir(&slug, "..", name_map)
                } else {
                    o.clone()
                }
            })
            .collect::<Vec<_>>()
            .join(" → ")
    };
    let _ = writeln!(out, "| **Previous Owners** | {prev} |");
    if let Some(ref tid) = it.linked_text_id {
        let _ = writeln!(
            out,
            "| **Readable Text / Contents** | {} |",
            link_from_subdir(tid, "..", name_map)
        );
    }
    if !it.garment_cut.is_empty() || !it.garment_taper.is_empty() {
        let _ = writeln!(
            out,
            "| **Garment Cut / Taper** | {} / {} |",
            non_empty(&it.garment_cut),
            non_empty(&it.garment_taper)
        );
    }
    if !it.garment_measurements.is_empty() {
        let mut mkeys: Vec<&String> = it.garment_measurements.keys().collect();
        mkeys.sort_by(|a, b| {
            crate::autonomy::measurement_sort_rank(a)
                .cmp(&crate::autonomy::measurement_sort_rank(b))
                .then_with(|| a.to_lowercase().cmp(&b.to_lowercase()))
        });
        let m_str: Vec<String> = mkeys
            .into_iter()
            .map(|k| format!("{k}: {}", it.garment_measurements[k]))
            .collect();
        let _ = writeln!(
            out,
            "| **Garment Dimensions** | {} |",
            escape_pipe(&m_str.join(", "))
        );
    }
    let _ = writeln!(out);

    if !it.description.is_empty() {
        let _ = writeln!(out, "**Appearance & Description:** {}\n", it.description);
    }
    if !it.significance.is_empty() {
        let _ = writeln!(out, "**Story Significance:** {}\n", it.significance);
    }
    if !it.properties_and_effects.is_empty() {
        let _ = writeln!(
            out,
            "**Properties, Mechanics & Uses:** {}\n",
            it.properties_and_effects
        );
    }
    if !it.gm_notes.is_empty() {
        let _ = writeln!(out, "> **GM Notes (Hidden):** {}\n", it.gm_notes);
    }

    append_history_section(&mut out, histories, "..", name_map);

    if !it.related_ids.is_empty() || !relations.is_empty() {
        let _ = writeln!(out, "## Cross-References\n");
        for rid in &it.related_ids {
            let _ = writeln!(out, "- {}", link_from_subdir(rid, "..", name_map));
        }
        for r in relations {
            let (dir, other_id) = if r.source_id == it.id {
                (r.relation_type.clone(), r.target_id.clone())
            } else {
                (format!("← {}", r.relation_type), r.source_id.clone())
            };
            let _ = writeln!(
                out,
                "- `{}` {} — {}",
                dir,
                link_from_subdir(&other_id, "..", name_map),
                r.notes
            );
        }
        let _ = writeln!(out);
    }

    let _ = writeln!(out, "---\n");
    let _ = writeln!(out, "## Live Provenance & Event Log\n");
    if events.is_empty() {
        let _ = writeln!(out, "*Cataloged at {}.*\n", it.created_at_world_time);
    } else {
        for ev in events {
            let _ = writeln!(
                out,
                "- `[#{}]` **{}** — {}",
                ev.seq, ev.world_time, ev.summary
            );
        }
        let _ = writeln!(out);
    }
    out
}

fn append_history_section(
    out: &mut String,
    histories: &[EntityHistoryEntry],
    prefix: &str,
    name_map: &BTreeMap<String, (String, String)>,
) {
    if histories.is_empty() {
        return;
    }
    let _ = writeln!(out, "---\n");
    let _ = writeln!(out, "## Historical Chronicle\n");
    for h in histories {
        let vis = if h.visibility == "gm_secret" {
            " *(GM Secret)*"
        } else if h.visibility == "rumor" {
            " *(Rumor)*"
        } else {
            ""
        };
        let era = if h.era_or_date.is_empty() {
            "Undated".to_string()
        } else {
            h.era_or_date.clone()
        };
        let _ = writeln!(out, "### {} — {}{}\n", era, h.title, vis);
        let _ = writeln!(out, "{}\n", h.details);
        if !h.significance.is_empty() {
            let _ = writeln!(out, "**Significance:** {}\n", h.significance);
        }
        if !h.related_ids.is_empty() {
            let links = h
                .related_ids
                .iter()
                .map(|r| link_from_subdir(r, prefix, name_map))
                .collect::<Vec<_>>()
                .join(", ");
            let _ = writeln!(out, "**Related:** {links}\n");
        }
    }
}

pub fn render_attachment_markdown(
    a: &StoryAttachment,
    relations: &[GraphRelation],
    events: &[WorldEvent],
    name_map: &BTreeMap<String, (String, String)>,
) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "---");
    let _ = writeln!(out, "id: {}", a.id);
    let _ = writeln!(out, "type: attachment");
    let _ = writeln!(out, "category: {}", a.category);
    let _ = writeln!(out, "visibility: {}", a.visibility);
    let _ = writeln!(out, "mime_type: {}", a.mime_type);
    let _ = writeln!(out, "file: {}", a.stored_filename);
    let _ = writeln!(out, "relative_path: {}", a.relative_path);
    let _ = writeln!(out, "sha256: {}", a.sha256);
    if !a.keywords.is_empty() {
        let _ = writeln!(out, "keywords: [{}]", a.keywords.join(", "));
    }
    if !a.tags.is_empty() {
        let _ = writeln!(out, "tags: [{}]", a.tags.join(", "));
    }
    let _ = writeln!(out, "---\n");

    let _ = writeln!(out, "# {}\n", a.title);
    let _ = writeln!(
        out,
        "> **Attachment ID:** `{}` | **Category:** `{}` | **MCP URI:** `chronicle://attachments/{}` | [Open File](files/{}) | [Campaign Index](../INDEX.md)\n",
        a.id, a.category, a.id, a.stored_filename
    );

    let _ = writeln!(out, "## 1. Addressable File Reference\n");
    let _ = writeln!(out, "| Field | Value |");
    let _ = writeln!(out, "| :--- | :--- |");
    let _ = writeln!(
        out,
        "| **Copied File** | [{}](files/{}) |",
        a.stored_filename, a.stored_filename
    );
    let _ = writeln!(out, "| **Relative Path** | `{}` |", a.relative_path);
    let _ = writeln!(out, "| **Original Filename** | `{}` |", a.original_filename);
    let _ = writeln!(out, "| **MIME Type** | `{}` |", a.mime_type);
    let _ = writeln!(out, "| **Size** | {} bytes |", a.size_bytes);
    let _ = writeln!(out, "| **SHA-256** | `{}` |", a.sha256);
    let _ = writeln!(out, "| **Visibility** | `{}` |", a.visibility);
    if !a.source_origin.is_empty() {
        let _ = writeln!(out, "| **Origin** | {} |", escape_pipe(&a.source_origin));
    }
    let _ = writeln!(out);

    if a.mime_type.starts_with("image/") {
        let _ = writeln!(out, "![{}](files/{})\n", a.title, a.stored_filename);
    }

    if !a.summary.is_empty() {
        let _ = writeln!(out, "## 2. Summary & Story Relevance\n\n{}\n", a.summary);
    }

    if !a.extracted_notes.is_empty() {
        let _ = writeln!(
            out,
            "## 3. Extracted Notes & Searchable Key Facts\n\n{}\n",
            a.extracted_notes
        );
    }

    if !a.related_ids.is_empty() || !relations.is_empty() {
        let _ = writeln!(out, "## Cross-References\n");
        for rid in &a.related_ids {
            let _ = writeln!(out, "- {}", link_from_subdir(rid, "..", name_map));
        }
        for r in relations {
            let (dir, other_id) = if r.source_id == a.id {
                (r.relation_type.clone(), r.target_id.clone())
            } else {
                (format!("← {}", r.relation_type), r.source_id.clone())
            };
            let _ = writeln!(
                out,
                "- `{}` {} — {}",
                dir,
                link_from_subdir(&other_id, "..", name_map),
                r.notes
            );
        }
        let _ = writeln!(out);
    }

    let _ = writeln!(out, "---\n");
    let _ = writeln!(out, "## Provenance Log\n");
    if events.is_empty() {
        let _ = writeln!(out, "*Attached at {}.*\n", a.created_at_world_time);
    } else {
        for ev in events {
            let _ = writeln!(
                out,
                "- `[#{}]` **{}** — {}",
                ev.seq, ev.world_time, ev.summary
            );
        }
        let _ = writeln!(out);
    }

    out
}

#[allow(clippy::too_many_arguments)]
fn render_index_markdown(
    meta: &crate::models::CampaignMeta,
    characters: &BTreeMap<String, CharacterProjection>,
    places: &BTreeMap<String, PlaceProjection>,
    lore: &[LoreEntry],
    texts: &[StoryText],
    items: &[CatalogItem],
    attachments: &[StoryAttachment],
    clocks: &[crate::models::ProgressClock],
    chain_valid: bool,
    event_count: usize,
    name_map: &BTreeMap<String, (String, String)>,
) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "# Campaign Codex: {}\n", meta.name);
    if !meta.description.is_empty() {
        let _ = writeln!(out, "{}\n", meta.description);
    }

    let chain_badge = if chain_valid {
        format!("Verified ({event_count} events)")
    } else {
        format!("INTEGRITY WARNING ({event_count} events)")
    };

    let _ = writeln!(out, "## World State Snapshot\n");
    let _ = writeln!(out, "| Field | Current Value |");
    let _ = writeln!(out, "| :--- | :--- |");
    let _ = writeln!(
        out,
        "| **In-World Time** | {} ({}) |",
        meta.clock.format_short(),
        meta.clock.time_of_day()
    );
    let _ = writeln!(out, "| **Season** | {} |", meta.clock.season);
    let _ = writeln!(
        out,
        "| **Global Weather** | {} |",
        non_empty(&meta.clock.global_weather)
    );
    let _ = writeln!(
        out,
        "| **Current Session** | Session {} |",
        meta.current_session
    );
    let _ = writeln!(
        out,
        "| **Event Ledger** | [TIMELINE.md](TIMELINE.md) — {chain_badge} |\n"
    );

    if !meta.ruleset_notes.is_empty() {
        let _ = writeln!(out, "**Ruleset / System Notes:** {}\n", meta.ruleset_notes);
    }

    // Active Progress Clocks / Quests
    let _ = writeln!(out, "## Active Clocks, Quests & Threats\n");
    if clocks.is_empty() {
        let _ = writeln!(out, "*No progress clocks tracked yet.*\n");
    } else {
        let _ = writeln!(out, "| Clock | Kind | Progress | Status | Description |");
        let _ = writeln!(out, "| :--- | :--- | :--- | :--- | :--- |");
        for cl in clocks {
            let bar = render_clock_bar(cl.filled, cl.segments);
            let _ = writeln!(
                out,
                "| **{}** (`{}`) | {} | `{}/{}` `{}` | `{}` | {} |",
                cl.name,
                cl.id,
                cl.kind,
                cl.filled,
                cl.segments,
                bar,
                cl.status,
                escape_pipe(&cl.description)
            );
        }
        let _ = writeln!(out);
    }

    // Characters Directory
    let _ = writeln!(out, "## Characters\n");
    if characters.is_empty() {
        let _ = writeln!(out, "*No characters created yet.*\n");
    } else {
        let _ = writeln!(
            out,
            "| Character | Kind | Status | Current Location | Active Conditions |"
        );
        let _ = writeln!(out, "| :--- | :--- | :--- | :--- | :--- |");
        for (id, cp) in characters {
            let loc = cp
                .current
                .current_location
                .as_deref()
                .map(|l| link_from_root(l, name_map))
                .unwrap_or_else(|| "—".to_string());
            let conds = if cp.current.conditions.is_empty() {
                "—".to_string()
            } else {
                cp.current
                    .conditions
                    .iter()
                    .map(|c| c.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            let _ = writeln!(
                out,
                "| [{}](characters/{}.md) | `{}` | `{}` | {} | {} |",
                cp.baseline.name, id, cp.baseline.kind, cp.current.alive_status, loc, conds
            );
        }
        let _ = writeln!(out);
    }

    // Places Directory
    let _ = writeln!(out, "## Places & Geography\n");
    if places.is_empty() {
        let _ = writeln!(out, "*No places created yet.*\n");
    } else {
        let _ = writeln!(
            out,
            "| Place | Type | Terrain | Weather | Present Characters |"
        );
        let _ = writeln!(out, "| :--- | :--- | :--- | :--- | :--- |");
        for (id, pp) in places {
            let present = if pp.current.present_characters.is_empty() {
                "—".to_string()
            } else {
                pp.current
                    .present_characters
                    .iter()
                    .map(|cid| link_from_root(cid, name_map))
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            let _ = writeln!(
                out,
                "| [{}](places/{}.md) | `{}` | {} | {} | {} |",
                pp.baseline.name,
                id,
                pp.baseline.place_type,
                escape_pipe(non_empty(&pp.baseline.terrain)),
                escape_pipe(non_empty(&pp.current.current_weather)),
                present
            );
        }
        let _ = writeln!(out);
    }

    // World-Building & Lore Directory (grouped by category)
    let _ = writeln!(out, "## World-Building & Lore\n");
    if lore.is_empty() {
        let _ = writeln!(out, "*No world-building lore entries yet.*\n");
    } else {
        let mut by_cat: BTreeMap<String, Vec<&LoreEntry>> = BTreeMap::new();
        for l in lore {
            by_cat.entry(l.category.clone()).or_default().push(l);
        }
        for (cat, items) in by_cat {
            let _ = writeln!(out, "### {cat}\n");
            for l in items {
                let cat_slug = slugify(&l.category);
                let vis = if l.visibility == "gm_secret" {
                    " *(GM Secret)*"
                } else if l.visibility == "rumor" {
                    " *(Rumor)*"
                } else {
                    ""
                };
                let summary = if l.summary.is_empty() {
                    String::new()
                } else {
                    format!(" — {}", l.summary)
                };
                let _ = writeln!(
                    out,
                    "- [{}](lore/{}/{}.md){}{}",
                    l.title, cat_slug, l.id, vis, summary
                );
            }
            let _ = writeln!(out);
        }
    }

    // Books, Scrolls & Story Texts Directory
    let _ = writeln!(out, "## Books, Scrolls & Story Texts\n");
    if texts.is_empty() {
        let _ = writeln!(
            out,
            "*No books, scrolls, or in-world texts cataloged yet.*\n"
        );
    } else {
        let _ = writeln!(
            out,
            "| Title | Medium | Subject | Language | Status | Holder / Location |"
        );
        let _ = writeln!(out, "| :--- | :--- | :--- | :--- | :--- | :--- |");
        for t in texts {
            let holder = t
                .holder_or_location_id
                .as_deref()
                .map(|h| link_from_root(h, name_map))
                .unwrap_or_else(|| "—".to_string());
            let _ = writeln!(
                out,
                "| [{}](texts/{}.md) | `{}` | {} | {} | `{}` | {} |",
                t.title, t.id, t.medium, t.subject, t.language, t.read_status, holder
            );
        }
        let _ = writeln!(out);
    }

    // Carryable Items, Tools, Artifacts, Keepsakes & Books/Manuals
    let _ = writeln!(out, "## Carryable Items, Artifacts, Tools & Keepsakes\n");
    if items.is_empty() {
        let _ = writeln!(out, "*No cataloged carryable items yet.*\n");
    } else {
        let _ = writeln!(
            out,
            "| Item | Type | Condition | Current Holder | Previous Owners | Significance |"
        );
        let _ = writeln!(out, "| :--- | :--- | :--- | :--- | :--- | :--- |");
        for it in items {
            let holder = it
                .current_holder_id
                .as_deref()
                .map(|h| link_from_root(h, name_map))
                .unwrap_or_else(|| "—".to_string());
            let prev = if it.previous_owners.is_empty() {
                "—".to_string()
            } else {
                it.previous_owners.join(" → ")
            };
            let _ = writeln!(
                out,
                "| [{}](items/{}.md) | `{}` | {} | {} | {} | {} |",
                it.name,
                it.id,
                it.item_type,
                it.condition_or_durability,
                holder,
                escape_pipe(&prev),
                escape_pipe(&it.significance)
            );
        }
        let _ = writeln!(out);
    }

    // Attached Reference Docs & Media Directory
    let _ = writeln!(out, "## Attached Reference Docs & Media\n");
    if attachments.is_empty() {
        let _ = writeln!(
            out,
            "*No attached reference documents or media files copied yet.*\n"
        );
    } else {
        let _ = writeln!(
            out,
            "| Title | Category | File | Type | Visibility | Summary |"
        );
        let _ = writeln!(out, "| :--- | :--- | :--- | :--- | :--- | :--- |");
        for a in attachments {
            let _ = writeln!(
                out,
                "| [{}](attachments/{}.md) | `{}` | [{}](attachments/files/{}) | `{}` | `{}` | {} |",
                a.title,
                a.id,
                a.category,
                a.stored_filename,
                a.stored_filename,
                a.mime_type,
                a.visibility,
                escape_pipe(&a.summary)
            );
        }
        let _ = writeln!(out);
    }

    out
}

fn render_timeline_markdown(
    meta: &crate::models::CampaignMeta,
    events: &[WorldEvent],
    chain_valid: bool,
    name_map: &BTreeMap<String, (String, String)>,
) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "# Master Campaign Timeline: {}\n", meta.name);
    let _ = writeln!(
        out,
        "> [Campaign Index](INDEX.md) | **Total Events:** {} | **Ledger Hash Chain:** {}\n",
        events.len(),
        if chain_valid { "VERIFIED" } else { "FAILED" }
    );

    let mut current_session = 0u32;
    for ev in events {
        if ev.session_number != current_session {
            current_session = ev.session_number;
            let _ = writeln!(out, "\n## Session {current_session}\n");
            let _ = writeln!(
                out,
                "| Seq | In-World Time | Location | Type | Summary | Affected |"
            );
            let _ = writeln!(out, "| ---: | :--- | :--- | :--- | :--- | :--- |");
        }
        let loc = ev
            .location_id
            .as_deref()
            .map(|l| link_from_root(l, name_map))
            .unwrap_or_else(|| "—".to_string());
        let affected = if ev.affected_entities.is_empty() {
            "—".to_string()
        } else {
            ev.affected_entities
                .iter()
                .map(|id| link_from_root(id, name_map))
                .collect::<Vec<_>>()
                .join(", ")
        };
        let _ = writeln!(
            out,
            "| `#{}` | {} | {} | `{}` | {} | {} |",
            ev.seq,
            ev.world_time,
            loc,
            event_kind_label(&ev.payload),
            escape_pipe(&ev.summary),
            affected
        );
    }
    let _ = writeln!(out);
    out
}

fn link_from_root(id: &str, name_map: &BTreeMap<String, (String, String)>) -> String {
    if let Some((name, path)) = name_map.get(id) {
        format!("[{name}]({path})")
    } else {
        format!("`{id}`")
    }
}

fn link_from_subdir(
    id: &str,
    prefix: &str,
    name_map: &BTreeMap<String, (String, String)>,
) -> String {
    if let Some((name, path)) = name_map.get(id) {
        format!("[{name}]({prefix}/{path})")
    } else {
        format!("`{id}`")
    }
}

fn render_bar(r: &ResourcePool) -> String {
    let width = 10usize;
    if r.max <= 0 {
        return "──────────".to_string();
    }
    let ratio = (r.current as f64 / r.max as f64).clamp(0.0, 1.0);
    let filled = (ratio * width as f64).round() as usize;
    format!("{}{}", "█".repeat(filled), "░".repeat(width - filled))
}

fn render_clock_bar(filled: i64, segments: i64) -> String {
    let segs = segments.clamp(1, 20) as usize;
    let f = filled.clamp(0, segs as i64) as usize;
    format!("{}{}", "●".repeat(f), "○".repeat(segs - f))
}

fn non_empty(s: &str) -> &str {
    if s.trim().is_empty() {
        "—"
    } else {
        s
    }
}

fn escape_pipe(s: &str) -> String {
    s.replace('|', "\\|").replace('\n', " ")
}

pub fn event_kind_label(p: &EventPayload) -> &'static str {
    match p {
        EventPayload::CampaignStarted { .. } => "Campaign Started",
        EventPayload::SessionMarker { .. } => "Session Marker",
        EventPayload::TimeAdvanced { .. } => "Time Advanced",
        EventPayload::CharacterCreated { .. } => "Character Created",
        EventPayload::CharacterMoved { .. } => "Movement",
        EventPayload::ResourceChanged { .. } => "Resource",
        EventPayload::StatChanged { .. } => "Attribute",
        EventPayload::CharacterStatusChanged { .. } => "Status",
        EventPayload::ConditionAdded { .. } => "+Condition",
        EventPayload::ConditionRemoved { .. } => "-Condition",
        EventPayload::ItemAcquired { .. } => "+Item",
        EventPayload::ItemRemoved { .. } => "-Item",
        EventPayload::ItemEquipped { .. } => "Equipment",
        EventPayload::ItemTagsUpdated { .. } => "Item Tags",
        EventPayload::SkillUpdated { .. } => "Skill",
        EventPayload::SkillRemoved { .. } => "-Skill",
        EventPayload::TechniqueUpdated { .. } => "Technique",
        EventPayload::TechniqueRemoved { .. } => "-Technique",
        EventPayload::TechniqueUsed { .. } => "Technique",
        EventPayload::GoalUpdated { .. } => "Goal",
        EventPayload::PlaceCreated { .. } => "Place Created",
        EventPayload::PlaceWeatherChanged { .. } => "Weather",
        EventPayload::PlaceConditionChanged { .. } => "Place Condition",
        EventPayload::PlaceControlChanged { .. } => "Territory",
        EventPayload::LandmarkUpdated { .. } => "Landmark",
        EventPayload::RouteUpdated { .. } => "Route",
        EventPayload::RelationUpserted { .. } => "Relation",
        EventPayload::RelationRemoved { .. } => "Relation Ended",
        EventPayload::ClockCreated { .. } => "Clock Created",
        EventPayload::ClockTicked { .. } => "Clock Ticked",
        EventPayload::LoreRecorded { .. } => "Lore",
        EventPayload::TextRecorded { .. } => "Text Cataloged",
        EventPayload::TextStudied { .. } => "Text Studied",
        EventPayload::AttachmentRecorded { .. } => "Doc Attached",
        EventPayload::ItemCataloged { .. } => "Item Cataloged",
        EventPayload::CatalogItemTransferred { .. } => "Item Transferred",
        EventPayload::EntityHistoryAdded { .. } => "History Recorded",
        EventPayload::EntityEdited { .. } => "Edited",
        EventPayload::EntityReclassified { .. } => "Reclassified",
        EventPayload::EntityRenamedOrMerged { .. } => "Renamed/Merged",
        EventPayload::EntityDeleted { .. } => "Deleted",
        EventPayload::DiceRolled { .. } => "Dice Roll",
        EventPayload::RulesetProfileUpserted { .. } => "Ruleset Profile",
        EventPayload::CheckResolved { .. } => "Action Check",
        EventPayload::ContestResolved { .. } => "Contested Check",
        EventPayload::RandomTableUpserted { .. } => "Random Table",
        EventPayload::RandomTableDrawn { .. } => "Table Draw",
        EventPayload::DiscoveryClaimed { .. } => "Loot Claimed",
        EventPayload::EncounterStarted { .. } => "Encounter Started",
        EventPayload::EncounterActionResolved { .. } => "Encounter Action",
        EventPayload::EncounterEnded { .. } => "Encounter Ended",
        EventPayload::CharacterProfileUpdated { .. } => "Character Profile",
        EventPayload::KnowledgeRecorded { .. } => "Knowledge Recorded",
        EventPayload::KnowledgePropagated { .. } => "Knowledge Spread",
        EventPayload::FactionRecorded { .. } => "Faction Updated",
        EventPayload::AutonomySimulated { .. } => "Autonomy Turn",
        EventPayload::TravelResolved { .. } => "Travel",
        EventPayload::AreaExplored { .. } => "Exploration",
        EventPayload::TransactionExecuted { .. } => "Transaction",
        EventPayload::MarketUpdated { .. } => "Market",
        EventPayload::LawOrReputationUpdated { .. } => "Law / Reputation",
        EventPayload::InjuryUpdated { .. } => "Injury / Recovery",
        EventPayload::DowntimeOrCraftingResolved { .. } => "Downtime / Crafting",
        EventPayload::ProgressionResolved { .. } => "Progression",
        EventPayload::WorldAdvanced { .. } => "World Tick",
        EventPayload::MapGridUpserted { .. } => "Map Grid",
        EventPayload::MapGridDeleted { .. } => "Map Grid Deleted",
        EventPayload::MapGridCellsUpserted { .. } => "Map Draw",
        EventPayload::MapGridCellsErased { .. } => "Map Erase",
        EventPayload::GridMarkerUpserted { .. } => "Map Marker",
        EventPayload::GridMarkerRemoved { .. } => "-Map Marker",
        EventPayload::TileDefUpserted { .. } => "Tile",
        EventPayload::TileDefRemoved { .. } => "-Tile",
        EventPayload::NarrativeEvent { .. } => "Event",
    }
}

pub fn render_random_table_markdown(table: &RandomTable) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "---");
    let _ = writeln!(out, "id: {}", table.id);
    let _ = writeln!(out, "type: random_table");
    let _ = writeln!(out, "category: {}", table.category);
    let _ = writeln!(out, "version: {}", table.version);
    let _ = writeln!(out, "is_loot_table: {}", table.is_loot_table);
    let _ = writeln!(out, "---\n");
    let _ = writeln!(out, "# {} (v{})\n", table.name, table.version);
    let _ = writeln!(
        out,
        "> **Table ID:** `{}` | **Category:** `{}` | **Dice:** `{}` | **Loot Staging:** `{}` | [Campaign Index](../INDEX.md)\n",
        table.id,
        table.category,
        table.dice.as_deref().unwrap_or("weighted"),
        table.is_loot_table
    );
    if !table.description.is_empty() {
        let _ = writeln!(out, "{}\n", table.description);
    }
    if !table.context.is_empty() {
        let _ = writeln!(out, "**Contexts:** {}\n", table.context.join(", "));
    }
    let _ = writeln!(
        out,
        "| Entry ID | Range | Weight | Rarity | Result | Subtable |"
    );
    let _ = writeln!(out, "| :--- | :--- | ---: | :--- | :--- | :--- |");
    for e in &table.entries {
        let rng = e
            .range
            .map(|[a, b]| format!("{a}-{b}"))
            .unwrap_or_else(|| "—".to_string());
        let _ = writeln!(
            out,
            "| `{}` | {} | {} | `{}` | {} | {} |",
            e.id,
            rng,
            e.weight,
            e.rarity,
            escape_pipe(&e.result),
            e.subtable_id.as_deref().unwrap_or("—")
        );
    }
    let _ = writeln!(out);
    out
}

pub fn render_encounter_markdown(
    enc: &EncounterState,
    name_map: &BTreeMap<String, (String, String)>,
) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "---");
    let _ = writeln!(out, "id: {}", enc.id);
    let _ = writeln!(out, "type: encounter");
    let _ = writeln!(out, "encounter_type: {}", enc.encounter_type);
    let _ = writeln!(out, "status: {}", enc.status);
    let _ = writeln!(out, "round: {}", enc.round);
    let _ = writeln!(out, "---\n");
    let _ = writeln!(out, "# {} [{}]\n", enc.title, enc.encounter_type);
    let loc_str = enc
        .location_id
        .as_deref()
        .map(|l| link_from_subdir(l, "..", name_map))
        .unwrap_or_else(|| "Unspecified".to_string());
    let _ = writeln!(
        out,
        "> **Encounter ID:** `{}` | **Status:** `{}` | **Round:** `{}` | **Location:** {} | [Campaign Index](../INDEX.md)\n",
        enc.id, enc.status, enc.round, loc_str
    );
    if !enc.environmental_notes.is_empty() {
        let _ = writeln!(out, "**Environment:** {}\n", enc.environmental_notes);
    }
    if !enc.zones.is_empty() {
        let _ = writeln!(out, "**Zones:** {}\n", enc.zones.join(" • "));
    }
    let _ = writeln!(out, "## Turn Order & Participants\n");
    let _ = writeln!(
        out,
        "| # | Participant | Side | Init | Position | Range | Reaction | Status |"
    );
    let _ = writeln!(
        out,
        "| ---: | :--- | :--- | ---: | :--- | :--- | :--- | :--- |"
    );
    for (idx, p) in enc.participants.iter().enumerate() {
        let active_mark = if enc.status == "active" && idx == enc.active_turn_index {
            "▶ "
        } else {
            ""
        };
        let _ = writeln!(
            out,
            "| {} | {}{} | `{}` | {} | {} | {} | {} | `{}` |",
            idx + 1,
            active_mark,
            link_from_subdir(&p.entity_id, "..", name_map),
            p.side,
            p.initiative,
            non_empty(&p.position),
            non_empty(&p.range_band),
            if p.reaction_available {
                "Ready"
            } else {
                "Spent"
            },
            p.status
        );
    }
    let _ = writeln!(out);
    if !enc.action_log.is_empty() {
        let _ = writeln!(out, "## Encounter Action Log\n");
        for entry in &enc.action_log {
            let _ = writeln!(
                out,
                "- **R{}** `{}` ({}): {}{}",
                entry.round,
                entry.actor_id,
                entry.action_type,
                entry.description,
                entry
                    .event_id
                    .map(|id| format!(" *(event `#{id}`)*"))
                    .unwrap_or_default()
            );
        }
        let _ = writeln!(out);
    }
    if !enc.outcome.is_empty() || !enc.aftermath.is_empty() {
        let _ = writeln!(out, "## Outcome & Aftermath\n");
        if !enc.outcome.is_empty() {
            let _ = writeln!(out, "**Outcome:** {}\n", enc.outcome);
        }
        if !enc.aftermath.is_empty() {
            let _ = writeln!(out, "{}\n", enc.aftermath);
        }
    }
    out
}

pub fn render_faction_markdown(
    f: &FactionRecord,
    relations: &[GraphRelation],
    histories: &[EntityHistoryEntry],
    events: &[WorldEvent],
    name_map: &BTreeMap<String, (String, String)>,
) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "---");
    let _ = writeln!(out, "id: {}", f.id);
    let _ = writeln!(out, "type: faction");
    let _ = writeln!(out, "faction_type: {}", f.faction_type);
    let _ = writeln!(out, "capacity_tier: {}", f.capacity_tier);
    let _ = writeln!(out, "morale: {}", f.morale);
    let _ = writeln!(out, "---\n");
    let _ = writeln!(out, "# {}\n", f.name);
    let leader_str = f
        .leader_id
        .as_deref()
        .map(|l| link_from_subdir(l, "..", name_map))
        .unwrap_or_else(|| "Unassigned".to_string());
    let _ = writeln!(
        out,
        "> **Faction ID:** `{}` | **Type:** `{}` | **Tier:** `{}` | **Leader:** {} | **Morale:** `{}/100` | [Campaign Index](../INDEX.md)\n",
        f.id, f.faction_type, f.capacity_tier, leader_str, f.morale
    );
    if !f.origins.is_empty() || !f.ideology.is_empty() || !f.leadership_model.is_empty() {
        let _ = writeln!(out, "## 1. Institutional Identity\n");
        if !f.origins.is_empty() {
            let _ = writeln!(out, "- **Origins:** {}", f.origins);
        }
        if !f.leadership_model.is_empty() {
            let _ = writeln!(out, "- **Leadership Model:** {}", f.leadership_model);
        }
        if !f.ideology.is_empty() {
            let _ = writeln!(out, "- **Ideology:** {}", f.ideology);
        }
        if !f.institutional_structure.is_empty() {
            let _ = writeln!(out, "- **Structure:** {}", f.institutional_structure);
        }
        let _ = writeln!(out);
    }

    let _ = writeln!(out, "## 2. Current State, Roster & Resources\n");
    if !f.territory.is_empty() {
        let terr: Vec<String> = f
            .territory
            .iter()
            .map(|t| link_from_subdir(t, "..", name_map))
            .collect();
        let _ = writeln!(out, "**Territory:** {}\n", terr.join(", "));
    }
    if !f.members.is_empty() {
        let _ = writeln!(out, "### Roster ({} members)\n", f.members.len());
        let _ = writeln!(out, "| Member | Rank | Role | Loyalty |");
        let _ = writeln!(out, "| :--- | :--- | :--- | :--- |");
        for m in &f.members {
            let _ = writeln!(
                out,
                "| {} | {} | {} | {} |",
                link_from_subdir(&m.character_id, "..", name_map),
                escape_pipe(&m.rank),
                non_empty(&m.role),
                non_empty(&m.loyalty_note)
            );
        }
        let _ = writeln!(out);
    }
    if !f.resources.is_empty() {
        let _ = writeln!(out, "### Resources & Treasury\n");
        for (k, v) in &f.resources {
            let _ = writeln!(out, "- **{k}:** {v}");
        }
        let _ = writeln!(out);
    }
    if !f.objectives.is_empty() {
        let _ = writeln!(out, "### Objectives\n");
        for o in &f.objectives {
            let _ = writeln!(
                out,
                "- `{}` [P{} | {} | {}/{}]: {}",
                o.goal_id, o.priority, o.status, o.progress, o.target, o.description
            );
        }
        let _ = writeln!(out);
    }
    if !f.internal_conflicts.is_empty() {
        let _ = writeln!(out, "### Internal Conflicts\n");
        for c in &f.internal_conflicts {
            let _ = writeln!(out, "- {c}");
        }
        let _ = writeln!(out);
    }
    if !relations.is_empty() {
        let _ = writeln!(out, "### Institutional & Personal Relations\n");
        for r in relations {
            let other = if r.source_id == f.id {
                &r.target_id
            } else {
                &r.source_id
            };
            let _ = writeln!(
                out,
                "- `{}` {} — {}",
                r.relation_type,
                link_from_subdir(other, "..", name_map),
                r.notes
            );
        }
        let _ = writeln!(out);
    }

    append_history_section(&mut out, histories, "..", name_map);

    if !events.is_empty() {
        let _ = writeln!(out, "---\n\n## 3. Faction Event Log\n");
        for ev in events {
            let _ = writeln!(
                out,
                "- `#{}` [{}] **{}**: {}",
                ev.seq,
                ev.world_time,
                event_kind_label(&ev.payload),
                ev.summary
            );
        }
        let _ = writeln!(out);
    }
    out
}

pub fn render_markets_markdown(
    markets: &[crate::world_sim::SettlementMarket],
    routes: &[crate::world_sim::TravelRoute],
    season: &str,
    weather: &str,
) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "# Regional Markets & Commodity Prices\n");
    let _ = writeln!(
        out,
        "> **Season:** `{season}` | **Global Weather:** `{weather}` | [Campaign Index](../INDEX.md)\n"
    );
    for m in markets {
        let rep = crate::world_sim::evaluate_market_prices(m, routes, season, weather);
        let _ = writeln!(out, "## {} (`{}`)\n", m.name, m.place_id);
        if !rep.disrupted_supply_lines.is_empty() {
            let _ = writeln!(
                out,
                "> **Supply Disruptions:** {}\n",
                rep.disrupted_supply_lines.join(" • ")
            );
        }
        let _ = writeln!(out, "| Commodity | Category | Base | Live Price | Currency | Supply | Demand | Route Mult |");
        let _ = writeln!(
            out,
            "| :--- | :--- | ---: | ---: | :--- | ---: | ---: | ---: |"
        );
        for c in &rep.commodities {
            let _ = writeln!(
                out,
                "| {} | {} | {} | **{}** | `{}` | {} | {} | x{:.2} |",
                escape_pipe(&c.name),
                non_empty(&c.category),
                c.base_price,
                c.live_price,
                c.currency,
                c.supply,
                c.demand,
                c.route_disruption_multiplier
            );
        }
        let _ = writeln!(out);
    }
    out
}

/// Lists relative paths (under `docs/`) of compiled Markdown files that no longer
/// correspond to any active entity in SQLite (ignores raw files under `docs/attachments/files/`).
pub fn list_orphaned_docs(db: &CampaignDb, docs_dir: &Path) -> Result<Vec<String>> {
    use std::collections::BTreeSet;
    let mut expected: BTreeSet<String> = BTreeSet::new();
    expected.insert("INDEX.md".to_string());
    expected.insert("TIMELINE.md".to_string());

    for c in db.list_character_baselines()? {
        expected.insert(format!("characters/{}.md", c.id));
    }
    for p in db.list_place_baselines()? {
        expected.insert(format!("places/{}.md", p.id));
    }
    for l in db.list_lore(None)? {
        expected.insert(format!("lore/{}/{}.md", slugify(&l.category), l.id));
    }
    for t in db.list_texts()? {
        expected.insert(format!("texts/{}.md", t.id));
    }
    for it in db.list_catalog_items()? {
        expected.insert(format!("items/{}.md", it.id));
    }
    for a in db.list_attachments()? {
        expected.insert(format!("attachments/{}.md", a.id));
    }
    for t in db.list_random_tables()? {
        expected.insert(format!("tables/{}.md", t.id));
    }
    for enc in db.list_encounters(None)? {
        expected.insert(format!("encounters/{}.md", enc.id));
    }
    for f in db.list_factions()? {
        expected.insert(format!("factions/{}.md", f.id));
    }
    if !db.list_markets()?.is_empty() {
        expected.insert("economy/markets.md".to_string());
    }

    let mut orphans = Vec::new();
    if !docs_dir.exists() {
        return Ok(orphans);
    }

    fn walk_md(
        root: &Path,
        dir: &Path,
        expected: &BTreeSet<String>,
        out: &mut Vec<String>,
    ) -> Result<()> {
        if !dir.exists() {
            return Ok(());
        }
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let path = entry.path();
            if path.is_dir() {
                // Never touch raw copied/created user attachment files under
                // docs/attachments/files/ or docs/gm/attachments/files/
                if path.file_name().and_then(|s| s.to_str()) == Some("files")
                    && path
                        .parent()
                        .and_then(|p| p.file_name())
                        .and_then(|s| s.to_str())
                        == Some("attachments")
                {
                    continue;
                }
                walk_md(root, &path, expected, out)?;
            } else if path.extension().and_then(|e| e.to_str()) == Some("md") {
                if let Ok(rel) = path.strip_prefix(root) {
                    let rel_str = rel.to_string_lossy().replace('\\', "/");
                    if let Some(public_twin) = rel_str.strip_prefix("gm/") {
                        // GM mirror pages (docs/gm/**) are managed by compile_all_docs:
                        // a mirror is expected while its public twin page still exists
                        // (or, for gm/INDEX.md, while any other mirror exists).
                        let twin_ok = if public_twin == "INDEX.md" {
                            gm_tree_has_pages(&root.join("gm"))
                        } else {
                            root.join(public_twin).is_file()
                        };
                        if !twin_ok {
                            out.push(rel_str);
                        }
                    } else if !expected.contains(&rel_str) {
                        out.push(rel_str);
                    }
                }
            }
        }
        Ok(())
    }

    fn gm_tree_has_pages(gm_dir: &Path) -> bool {
        // True when the GM tree holds at least one mirror page besides its INDEX.md.
        fn any_md(dir: &Path, gm_root: &Path, seen: &mut bool) {
            if *seen {
                return;
            }
            if let Ok(rd) = fs::read_dir(dir) {
                for entry in rd.flatten() {
                    let p = entry.path();
                    if p.is_dir() {
                        any_md(&p, gm_root, seen);
                    } else if p.extension().and_then(|e| e.to_str()) == Some("md") {
                        let is_gm_index = p.file_name().and_then(|s| s.to_str())
                            == Some("INDEX.md")
                            && p.parent().map(|d| d == gm_root).unwrap_or(false);
                        if !is_gm_index {
                            *seen = true;
                            return;
                        }
                    }
                }
            }
        }
        let mut seen = false;
        if gm_dir.is_dir() {
            any_md(gm_dir, gm_dir, &mut seen);
        }
        seen
    }

    walk_md(docs_dir, docs_dir, &expected, &mut orphans)?;
    orphans.sort();
    Ok(orphans)
}

/// Removes orphaned compiled Markdown files (and empty lore category subfolders) under `docs/`.
pub fn prune_orphaned_docs(db: &CampaignDb, docs_dir: &Path) -> Result<Vec<String>> {
    let orphans = list_orphaned_docs(db, docs_dir)?;
    let mut removed = Vec::new();
    for rel in orphans {
        let target = docs_dir.join(&rel);
        if target.exists() && fs::remove_file(&target).is_ok() {
            removed.push(rel);
        }
    }
    // Remove empty lore category directories if any became empty after reclassification/deletion
    let lore_dir = docs_dir.join("lore");
    if lore_dir.exists() {
        if let Ok(rd) = fs::read_dir(&lore_dir) {
            for entry in rd.flatten() {
                let p = entry.path();
                if p.is_dir() {
                    if let Ok(mut inner) = fs::read_dir(&p) {
                        if inner.next().is_none() {
                            let _ = fs::remove_dir(&p);
                        }
                    }
                }
            }
        }
    }
    Ok(removed)
}
