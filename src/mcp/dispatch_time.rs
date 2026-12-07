//! Tool handlers moved verbatim from the former `mcp.rs` monolith.
use super::*;

/// Handler for the `advance_time` tool (moved verbatim from the former
/// `mcp.rs` monolith dispatcher).
#[allow(unused_variables)]
pub(crate) fn tool_advance_time(
    engine: &CampaignEngine,
    name: &str,
    args: &Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    {
        let minutes = args
            .get("minutes")
            .and_then(|v| v.as_u64())
            .ok_or_else(|| anyhow!("Missing 'minutes' (u64)"))?;
        // Checked-advance guard: absurd values previously overflowed the world clock
        // (year += on i32) and panicked the engine; 500 years of forward time is the
        // hard ceiling for a single call.
        const MAX_ADVANCE_MINUTES: u64 = 60 * 24 * 366 * 500;
        if minutes > MAX_ADVANCE_MINUTES {
            bail!(
                "advance_time: {minutes} minutes exceeds the maximum of {MAX_ADVANCE_MINUTES} \
                     (~500 years). Advance time in several smaller steps."
            );
        }
        let global_weather = opt_str(args, "global_weather");
        let reason = opt_str(args, "reason");
        let (clock, season_changed, ev) = engine.advance_time(minutes, global_weather, reason)?;
        let signals = engine
            .list_active_signals(Some("gm"), None, &[], true)
            .unwrap_or_default();
        Ok(json!({
            "world_clock": clock,
            "time_of_day": clock.time_of_day(),
            "season_changed": season_changed,
            "event_seq": ev.seq,
            "summary": ev.summary,
            "signals": signals
        }))
    }
}

/// Handler for the `start_new_session` tool (moved verbatim from the former
/// `mcp.rs` monolith dispatcher).
#[allow(unused_variables)]
pub(crate) fn tool_start_new_session(
    engine: &CampaignEngine,
    name: &str,
    args: &Value,
    allow_local_file_import: bool,
) -> Result<Value> {
    {
        let title = req_str(args, "title")?;
        let summary = opt_str(args, "summary").unwrap_or_default();
        let (session_num, ev) = engine.start_new_session(&title, &summary)?;
        Ok(json!({
            "session_number": session_num,
            "event_seq": ev.seq,
            "summary": ev.summary
        }))
    }
}
