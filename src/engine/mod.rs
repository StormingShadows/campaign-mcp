use crate::autonomy::{
    ActorAutonomyBrief, ActorBelief, ActorKnowledgeBrief, AutonomyCommitRequest, AutonomyDossier,
    BondImpression, CharacterJob, CharacterOutfit, CharacterProficiency, CharacterProfileExt,
    CharacterTitle, CharacterTrait, FactionMember, FactionRecord, GridPosition, KnowledgeClaim,
    KnowledgeRecordView, KnowledgeSearchFilter, NpcEngagement, NpcMobilityProfile, NpcTripState,
    PhysicalMarker, RelationshipDimensions, StatTrainingEntry, StructuredGoal, TravelConveyance,
};
use crate::compiler::{compile_all_docs, prune_orphaned_docs, CompileReport};
use crate::context::{assemble_scene_context, SceneContextPacket, SceneContextRequest};
use crate::db::CampaignDb;
use crate::dice::{roll_dice, DiceRollResult};
use crate::mechanics::{
    calculate_skill_xp_gain, collect_hydrated_modifiers_ext, currency_family, evaluate_check,
    evaluate_xp_rank, execute_table_draw, lookup_skill_definition, normalize_random_table,
    resolve_dc, CheckRequest, CheckResolution, ContestParticipantResult, ContestRequest,
    ContestResolution, DrawTableOutcome, DrawTableRequest, EncounterLogEntry, EncounterParticipant,
    EncounterState, EventCausalMeta, HydrationExtras, HydrationOutcome, ModifierSource,
    RandomTable, RulesetProfile, SkillProgressionOutcome, StagedDiscovery, StagedDiscoveryItem,
};
use crate::models::{
    slugify, CampaignMeta, CatalogItem, CharacterBaseline, CharacterPersona, CharacterProjection,
    EntityHistoryEntry, EventPayload, GraphRelation, Item, Landmark, LoreEntry, PlaceBaseline,
    PlaceProjection, ProgressClock, Route, Skill, StatusCondition, StoryAttachment, StoryText,
    Technique, WorldClock, WorldEvent,
};
use crate::projection::{
    load_all_character_projections, load_all_place_projections, load_character_projection,
    load_place_projection,
};
use crate::search::{
    resolve_character_id, resolve_place_id, resolve_social_entity_id, search_all,
    search_attachments_filtered, search_characters, search_events_filtered,
    search_histories_filtered, search_items_filtered, search_lore_filtered, search_places,
    search_relations_filtered, search_texts_filtered, AttachmentSearchFilter,
    CharacterSearchFilter, EventSearchFilter, HistorySearchFilter, ItemSearchFilter,
    LoreSearchFilter, OmniSearchResult, PlaceSearchFilter, RelationSearchFilter, TextSearchFilter,
};
use crate::signals::EngineSignal;
use crate::world_sim::{
    // Vector grid editor
    apply_brush,
    apply_paint_to_cell,
    base_speed_kmh,
    compute_encumbrance,
    compute_shortest_route,
    disc_points,
    effective_travel_speed_kmh,
    evaluate_market_prices,
    floodfill_points,
    format_grid_neighborhood_lines,
    generate_seasonal_weather,
    grid_cell_scale_km,
    line_points,
    poly_fill_points,
    rect_fill_points,
    rect_outline_points,
    reputation_tier_label,
    room_door_positions,
    synthesize_routes_from_places,
    travel_injury_factor,
    CharacterProgressionTrack,
    CraftingProject,
    CrimeRecord,
    DrawOp,
    EncumbranceReport,
    GridMarker,
    InjuryRecord,
    ItemEconomics,
    JurisdictionRecord,
    MapGrid,
    MapGridCell,
    MarketPriceReport,
    PlaceSpatialExt,
    ProgressionLadder,
    ReputationStanding,
    SettlementMarket,
    TileDef,
    TravelPlan,
    TravelRoute,
    GRID_DRAW_MAX_CELLS,
    GRID_DRAW_MAX_OPS,
    GRID_MAX_DIMENSION,
    GRID_RENDER_MAX_RADIUS,
    GRID_SET_CELL_MAX,
};
use anyhow::{anyhow, bail, Context, Result};
use chrono::Utc;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Default)]
pub struct ImportAttachmentRequest {
    pub id: Option<String>,
    pub title: String,
    pub source_path: Option<String>,
    pub text_content: Option<String>,
    pub base64_content: Option<String>,
    pub filename: Option<String>,
    pub category: Option<String>,
    pub mime_type: Option<String>,
    pub summary: String,
    pub extracted_notes: String,
    pub visibility: Option<String>,
    pub keywords: Vec<String>,
    pub tags: Vec<String>,
    pub related_ids: Vec<String>,
    pub notes: String,
}

/// High-level campaign coordinator combining SQLite Event Sourcing,
/// Knowledge Graph, FTS5 Lorebook, Deterministic Dice, and Automatic Markdown Compilation.
pub struct CampaignEngine {
    root_dir: PathBuf,
    db: CampaignDb,
    auto_compile: bool,
    compile_defer_depth: std::cell::Cell<u32>,
    compile_dirty: std::cell::Cell<bool>,
    /// Watermarked all-character projection cache (M5), keyed by the ledger high-water
    /// mark: every event append invalidates it automatically, and non-event table
    /// mutations are covered because every engine mutation also appends an event.
    char_proj_cache:
        std::cell::RefCell<Option<(i64, std::collections::BTreeMap<String, CharacterProjection>)>>,
    /// Watermarked all-place projection cache (M5), same invalidation rules.
    place_proj_cache:
        std::cell::RefCell<Option<(i64, std::collections::BTreeMap<String, PlaceProjection>)>>,
}

pub(crate) mod autonomy_glue;
pub(crate) mod characters;
pub(crate) mod codex;
pub(crate) mod economy;
pub(crate) mod equipment;
pub(crate) mod gridmap;
pub(crate) mod knowledge;
pub(crate) mod misc;
pub(crate) mod places;
pub(crate) mod progression;
pub(crate) mod relations;
pub(crate) mod rules;
pub(crate) mod signals_glue;
pub(crate) mod time;
pub(crate) mod travel;
pub(crate) mod worldsim_glue;

impl CampaignEngine {
    pub fn open(campaign_dir: &Path) -> Result<Self> {
        let db_path = campaign_dir.join("campaign.db");
        let db = CampaignDb::open(&db_path)?;
        Ok(Self {
            root_dir: campaign_dir.to_path_buf(),
            db,
            auto_compile: true,
            compile_defer_depth: std::cell::Cell::new(0),
            compile_dirty: std::cell::Cell::new(false),
            char_proj_cache: std::cell::RefCell::new(None),
            place_proj_cache: std::cell::RefCell::new(None),
        })
    }

    /// Opens a campaign that must already be initialized, failing with a friendly,
    /// actionable error instead of auto-creating an empty database and crashing later
    /// with a cryptic message (L3). Use `open` only for the `init` flow.
    pub fn open_initialized(campaign_dir: &Path) -> Result<Self> {
        let db_path = campaign_dir.join("campaign.db");
        if !db_path.exists() {
            anyhow::bail!(
                "'{}' is not an initialized Chronicle campaign (no campaign.db found).\n  \
                 Create one first with: chronicle init {} --name \"My Campaign\"",
                campaign_dir.display(),
                campaign_dir.display()
            );
        }
        let engine = Self::open(campaign_dir)?;
        if !engine.db().is_initialized()? {
            anyhow::bail!(
                "'{}' contains an empty Chronicle database (schema exists but no campaign data).\n  \
                 Finish initialization with: chronicle init {} --name \"My Campaign\"",
                campaign_dir.display(),
                campaign_dir.display()
            );
        }
        Ok(engine)
    }

    pub fn set_auto_compile(&mut self, enabled: bool) {
        self.auto_compile = enabled;
    }

    pub fn root_dir(&self) -> &Path {
        &self.root_dir
    }

    pub fn docs_dir(&self) -> PathBuf {
        self.root_dir.join("docs")
    }

    pub fn db(&self) -> &CampaignDb {
        &self.db
    }

    pub fn init_campaign(
        &self,
        name: &str,
        description: &str,
        ruleset_notes: &str,
        clock: Option<WorldClock>,
    ) -> Result<CampaignMeta> {
        let meta = CampaignMeta {
            id: slugify(name),
            name: name.to_string(),
            description: description.to_string(),
            ruleset_notes: ruleset_notes.to_string(),
            clock: clock.unwrap_or_default(),
            current_session: 1,
            created_at: Utc::now().to_rfc3339(),
        };
        self.db.init_campaign(&meta)?;
        self.maybe_compile()?;
        Ok(meta)
    }

    pub fn compile_docs(&self) -> Result<CompileReport> {
        compile_all_docs(&self.db, &self.docs_dir())
    }

    pub(crate) fn maybe_compile(&self) -> Result<()> {
        if !self.auto_compile {
            return Ok(());
        }
        if self.compile_defer_depth.get() > 0 {
            self.compile_dirty.set(true);
            return Ok(());
        }
        self.compile_dirty.set(false);
        let _ = self.compile_docs()?;
        Ok(())
    }

    /// Defers Markdown doc compilation until the outermost batch completes, avoiding redundant disk I/O
    /// during multi-step operations (`commit_turn`, `advance_world`, stage rules, and routine ticks).
    pub fn with_deferred_compile<T>(&self, f: impl FnOnce(&Self) -> Result<T>) -> Result<T> {
        let prev = self.compile_defer_depth.get();
        self.compile_defer_depth.set(prev + 1);
        let res = f(self);
        self.compile_defer_depth.set(prev);
        if prev == 0 && self.compile_dirty.get() {
            self.compile_dirty.set(false);
            if self.auto_compile {
                let _ = self.compile_docs()?;
            }
        }
        res
    }

    /// Clears the watermarked read caches. Called after operations that rewrite the
    /// ledger wholesale (rollback, restore) where the high-water mark alone is not a
    /// sufficient cache key.
    pub fn invalidate_read_caches(&self) {
        *self.char_proj_cache.borrow_mut() = None;
        *self.place_proj_cache.borrow_mut() = None;
    }

    pub fn list_characters(&self) -> Result<Vec<CharacterProjection>> {
        let watermark = self.db.max_event_seq()?;
        if let Some((cached_seq, ref map)) = *self.char_proj_cache.borrow() {
            if cached_seq == watermark {
                return Ok(map.values().cloned().collect());
            }
        }
        let map = load_all_character_projections(&self.db, None)?;
        *self.char_proj_cache.borrow_mut() = Some((watermark, map.clone()));
        Ok(map.into_values().collect())
    }

    pub fn list_places(&self) -> Result<Vec<PlaceProjection>> {
        let watermark = self.db.max_event_seq()?;
        if let Some((cached_seq, ref map)) = *self.place_proj_cache.borrow() {
            if cached_seq == watermark {
                return Ok(map.values().cloned().collect());
            }
        }
        let map = load_all_place_projections(&self.db, None)?;
        *self.place_proj_cache.borrow_mut() = Some((watermark, map.clone()));
        Ok(map.into_values().collect())
    }
}

pub(crate) fn default_purposes_for_mode(mode: &str) -> Vec<String> {
    match mode {
        "business_circuit" => vec!["business".into(), "procurement".into(), "networking".into()],
        "networking_envoy" => vec!["networking".into(), "diplomacy".into(), "business".into()],
        "inspector" => vec![
            "inspection".into(),
            "sect_business".into(),
            "networking".into(),
        ],
        "wanderer" => vec![
            "networking".into(),
            "rumor_gathering".into(),
            "business".into(),
        ],
        "local_commuter" => vec!["business".into(), "errands".into()],
        _ => vec!["business".into(), "networking".into()],
    }
}

pub(crate) fn normalize_currency_key(raw: &str) -> String {
    let s: String = raw
        .trim()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = s.trim_matches('_').to_string();
    if trimmed.is_empty() {
        "copper_cash".to_string()
    } else {
        trimmed
    }
}

pub(crate) fn is_carryable_text_medium(medium: &str) -> bool {
    !matches!(
        medium.trim().to_lowercase().as_str(),
        "inscription" | "monument" | "mural" | "carving" | "obelisk"
    )
}

pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

pub(crate) fn guess_mime_from_ext(ext: Option<&str>) -> &'static str {
    match ext.unwrap_or("") {
        "md" | "markdown" => "text/markdown",
        "txt" | "log" => "text/plain",
        "json" => "application/json",
        "yaml" | "yml" => "text/yaml",
        "csv" => "text/csv",
        "html" | "htm" => "text/html",
        "pdf" => "application/pdf",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "svg" => "image/svg+xml",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "ogg" => "audio/ogg",
        "mp4" => "video/mp4",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        _ => "application/octet-stream",
    }
}

pub(crate) fn guess_category_from_mime(mime: &str) -> &'static str {
    if mime.starts_with("image/") {
        "map"
    } else if mime == "application/pdf" {
        "handout"
    } else if mime.starts_with("audio/") {
        "audio"
    } else if mime.starts_with("text/") || mime == "application/json" {
        "world-doc"
    } else {
        "other"
    }
}

/// Zero-dependency RFC 4648 base64 decoder (ignores whitespace & optional data-URI prefix).
pub fn decode_base64(input: &str) -> Result<Vec<u8>> {
    let payload = match input.split_once(";base64,") {
        Some((_, rest)) => rest,
        None => input,
    };
    let clean: Vec<u8> = payload
        .bytes()
        .filter(|b| !b.is_ascii_whitespace())
        .collect();
    if !clean.len().is_multiple_of(4) {
        bail!("Invalid base64 length ({})", clean.len());
    }
    let val = |b: u8| -> Result<u8> {
        match b {
            b'A'..=b'Z' => Ok(b - b'A'),
            b'a'..=b'z' => Ok(b - b'a' + 26),
            b'0'..=b'9' => Ok(b - b'0' + 52),
            b'+' | b'-' => Ok(62),
            b'/' | b'_' => Ok(63),
            _ => bail!("Invalid base64 byte: {}", b as char),
        }
    };
    let mut out = Vec::with_capacity((clean.len() / 4) * 3);
    for chunk in clean.as_chunks::<4>().0 {
        let a = val(chunk[0])?;
        let b = val(chunk[1])?;
        out.push((a << 2) | (b >> 4));
        if chunk[2] != b'=' {
            let c = val(chunk[2])?;
            out.push((b << 4) | (c >> 2));
            if chunk[3] != b'=' {
                let d = val(chunk[3])?;
                out.push((c << 6) | d);
            }
        }
    }
    Ok(out)
}
