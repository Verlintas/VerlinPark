use super::*;

use serde_json::json;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use uuid::Uuid;
use vp_protocol::claim::{
    CLAIM_CONFIDENCE_HIGH, CLAIM_CONFIDENCE_LOW, CLAIM_CONFIDENCE_MEDIUM, CLAIM_MAX_KEY_CHARS,
    CLAIM_MAX_NOTE_CHARS, CLAIM_MAX_QUOTE_CHARS, CLAIM_MAX_STATEMENT_CHARS, CLAIM_MAX_URL_CHARS,
    CLAIM_STATUS_ACTIVE, CLAIM_STATUS_ARCHIVED, CLAIM_STATUS_STALE, CLAIM_STATUS_SUPERSEDED, Claim,
    ClaimArchiveParams, ClaimCheckParams, ClaimCheckResult, ClaimConflictCounts,
    ClaimConflictGroup, ClaimConflictRow, ClaimConflictsParams, ClaimConflictsResult, ClaimCounts,
    ClaimCreateParams, ClaimHistoryParams, ClaimHistoryResult, ClaimListParams, ClaimListResult,
    ClaimSupersedeParams, ClaimSupersedeResult, ClaimVerifyParams,
};

const LIST_DEFAULT_LIMIT: u32 = 100;
const EXPIRING_SOON_DAYS: i64 = 30;
const CHECK_MAX_CHUNKS: usize = 2_000;
const CHECK_MAX_CHARS: u64 = 4_000_000;

impl Engine {
    /// Create one explicit, source-backed claim. No extraction, no provider
    /// call, and no automatic tool exposure.
    pub async fn claim_create(&self, params: ClaimCreateParams) -> Result<Claim> {
        let project_id = params.project_id.trim().to_string();
        if project_id.is_empty() {
            anyhow::bail!("project_id is required");
        }
        let store = self.store.clone();
        let project_for_check = project_id.clone();
        if tokio::task::spawn_blocking(move || store.get_project(&project_for_check))
            .await??
            .is_none()
        {
            anyhow::bail!("project not found: {project_id}");
        }
        let key = bounded_text(&params.key, "key", CLAIM_MAX_KEY_CHARS)?;
        let statement = bounded_text(&params.statement, "statement", CLAIM_MAX_STATEMENT_CHARS)?;
        let quote = optional_bounded_text(params.quote.as_deref(), "quote", CLAIM_MAX_QUOTE_CHARS)?;
        let source_url = optional_bounded_text(
            params.source_url.as_deref(),
            "source_url",
            CLAIM_MAX_URL_CHARS,
        )?;
        let source_id = optional_bounded_text(params.source_id.as_deref(), "source_id", 200)?;
        let confidence = parse_confidence(params.confidence.as_deref())?;
        let published_at = parse_optional_time(params.published_at.as_deref(), "published_at")?;
        let valid_until = parse_optional_time(params.valid_until.as_deref(), "valid_until")?;
        if let Some(valid_until) = valid_until.as_deref()
            && parse_time(valid_until)? <= OffsetDateTime::now_utc()
        {
            anyhow::bail!("valid_until must be in the future");
        }
        let created_by = optional_bounded_text(params.created_by.as_deref(), "created_by", 120)?
            .unwrap_or_else(|| "operator".to_string());
        let source = match source_id.as_deref() {
            Some(source_id) => {
                let store = self.store.clone();
                let id = source_id.to_string();
                let row = tokio::task::spawn_blocking(move || store.get_source(&id)).await??;
                let row = row.ok_or_else(|| anyhow!("source not found: {source_id}"))?;
                if row.project_id != project_id {
                    anyhow::bail!("source belongs to a different project");
                }
                Some(row)
            }
            None => None,
        };
        if let (Some(source), Some(url)) = (source.as_ref(), source_url.as_deref())
            && let Some(uri) = source.uri.as_deref()
            && uri != url
        {
            anyhow::bail!("source_url does not match the selected source's URI");
        }
        let source_url = source_url.or_else(|| source.as_ref().and_then(|row| row.uri.clone()));
        if source_id.is_none() && source_url.is_none() {
            anyhow::bail!("a claim requires source_id or source_url evidence");
        }
        let quote_sha256 = quote
            .as_deref()
            .map(|value| crate::sha256_hex(value.as_bytes()));
        let source_derived = source
            .as_ref()
            .map(crate::engine::sources::freshness::default_source_freshness);
        let now = vp_protocol::now_rfc3339();
        let claim = Claim {
            id: format!("claim-{}", Uuid::new_v4()),
            project_id: project_id.clone(),
            key,
            statement,
            source_id,
            source_url,
            quote,
            quote_sha256,
            confidence,
            status: CLAIM_STATUS_ACTIVE.to_string(),
            published_at,
            retrieved_at: now.clone(),
            last_verified_at: None,
            valid_until,
            supersedes: Vec::new(),
            superseded_by: None,
            created_by,
            created_at: now.clone(),
            updated_at: now,
            stale: false,
            source_freshness_class: source_derived.as_ref().map(|(class, _, _)| class.clone()),
            source_age_days: source_derived.as_ref().and_then(|(_, age, _)| *age),
            source_stale: source_derived.as_ref().and_then(|(_, _, stale)| *stale),
        };
        let store = self.store.clone();
        let event = json!({
            "key": claim.key,
            "status": claim.status,
            "source_id": claim.source_id,
            "confidence": claim.confidence,
            "quote_sha256": claim.quote_sha256,
        });
        let stored =
            tokio::task::spawn_blocking(move || store.insert_claim(&claim, &event)).await??;
        let mut stored = stored;
        apply_stale(&mut stored, OffsetDateTime::now_utc());
        if let Some((class, age, stale)) = source_derived {
            stored.source_freshness_class = Some(class);
            stored.source_age_days = age;
            stored.source_stale = stale;
        }
        Ok(stored)
    }

    pub async fn claim_list(&self, params: ClaimListParams) -> Result<ClaimListResult> {
        let project_id = params.project_id.trim().to_string();
        if project_id.is_empty() {
            anyhow::bail!("project_id is required");
        }
        let store = self.store.clone();
        let project_for_check = project_id.clone();
        if tokio::task::spawn_blocking(move || store.get_project(&project_for_check))
            .await??
            .is_none()
        {
            anyhow::bail!("project not found: {project_id}");
        }
        let status = params
            .status
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty() && *value != "all")
            .map(str::to_ascii_lowercase);
        if let Some(status) = status.as_deref()
            && !matches!(
                status,
                CLAIM_STATUS_ACTIVE
                    | CLAIM_STATUS_STALE
                    | CLAIM_STATUS_SUPERSEDED
                    | CLAIM_STATUS_ARCHIVED
            )
        {
            anyhow::bail!("unknown claim status: {status}");
        }
        let key_prefix = params
            .key_prefix
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string);
        let source_stale_filter = params.source_stale;
        let limit = params.limit.unwrap_or(LIST_DEFAULT_LIMIT).clamp(1, 500) as usize;
        let store = self.store.clone();
        let project_for_rows = project_id.clone();
        let mut rows =
            tokio::task::spawn_blocking(move || store.claim_rows(&project_for_rows)).await??;
        let now = OffsetDateTime::now_utc();
        for row in &mut rows {
            apply_stale(row, now);
        }
        self.enrich_claim_sources(&mut rows).await?;
        let counts = claim_counts(&rows, now);
        let generated_at = vp_protocol::now_rfc3339();
        rows.retain(|row| {
            if let Some(prefix) = key_prefix.as_deref()
                && !row.key.starts_with(prefix)
            {
                return false;
            }
            if let Some(expected) = source_stale_filter
                && row.source_stale != Some(expected)
            {
                return false;
            }
            match status.as_deref() {
                Some(CLAIM_STATUS_ACTIVE) => row.status == CLAIM_STATUS_ACTIVE && !row.stale,
                Some(CLAIM_STATUS_STALE) => row.stale,
                Some(status) => row.status == status,
                None => true,
            }
        });
        rows.sort_by(|left, right| {
            right
                .stale
                .cmp(&left.stale)
                .then_with(|| right.updated_at.cmp(&left.updated_at))
                .then_with(|| left.id.cmp(&right.id))
        });
        let truncated = rows.len() > limit;
        rows.truncate(limit);
        let mut warnings = vec![
            "claims are explicit operator statements, not automatically extracted facts"
                .to_string(),
            "quote_sha256 is a content fingerprint; span/support verification is not implemented"
                .to_string(),
        ];
        if truncated {
            warnings.push(format!("claim list truncated to {limit} row(s)"));
        }
        Ok(ClaimListResult {
            project_id,
            generated_at,
            claims: rows,
            counts,
            truncated,
            warnings,
        })
    }

    pub async fn claim_verify(&self, params: ClaimVerifyParams) -> Result<Claim> {
        let claim_id = params.claim_id.trim().to_string();
        if claim_id.is_empty() {
            anyhow::bail!("claim_id is required");
        }
        let store = self.store.clone();
        let id = claim_id.clone();
        let existing = tokio::task::spawn_blocking(move || store.get_claim(&id)).await??;
        let existing = existing.ok_or_else(|| anyhow!("claim not found: {claim_id}"))?;
        if matches!(
            existing.status.as_str(),
            CLAIM_STATUS_SUPERSEDED | CLAIM_STATUS_ARCHIVED
        ) {
            anyhow::bail!("a superseded or archived claim cannot be verified");
        }
        let valid_until = parse_optional_time(params.valid_until.as_deref(), "valid_until")?;
        if let Some(valid_until) = valid_until.as_deref()
            && parse_time(valid_until)? <= OffsetDateTime::now_utc()
        {
            anyhow::bail!("valid_until must be in the future");
        }
        let note = optional_bounded_text(params.note.as_deref(), "note", CLAIM_MAX_NOTE_CHARS)?;
        let now = vp_protocol::now_rfc3339();
        let event = json!({"valid_until": valid_until, "note": note});
        let store = self.store.clone();
        let id_for_store = claim_id.clone();
        let stored = tokio::task::spawn_blocking(move || {
            store.verify_claim(&id_for_store, &now, valid_until.as_deref(), &event)
        })
        .await??;
        let mut stored = stored.ok_or_else(|| anyhow!("claim not found: {claim_id}"))?;
        apply_stale(&mut stored, OffsetDateTime::now_utc());
        self.enrich_claim_sources(std::slice::from_mut(&mut stored))
            .await?;
        Ok(stored)
    }

    pub async fn claim_supersede(
        &self,
        params: ClaimSupersedeParams,
    ) -> Result<ClaimSupersedeResult> {
        let claim_id = params.claim_id.trim().to_string();
        let replacement_id = params.replacement_claim_id.trim().to_string();
        if claim_id.is_empty() || replacement_id.is_empty() {
            anyhow::bail!("claim_id and replacement_claim_id are required");
        }
        let now = vp_protocol::now_rfc3339();
        let event = json!({"claim_id": claim_id, "replacement_claim_id": replacement_id});
        let store = self.store.clone();
        let pair = tokio::task::spawn_blocking(move || {
            store.supersede_claim(&claim_id, &replacement_id, &now, &event)
        })
        .await??;
        let (mut superseded, mut replacement) =
            pair.ok_or_else(|| anyhow!("claim or replacement not found"))?;
        let now = OffsetDateTime::now_utc();
        apply_stale(&mut superseded, now);
        apply_stale(&mut replacement, now);
        self.enrich_claim_sources(std::slice::from_mut(&mut superseded))
            .await?;
        self.enrich_claim_sources(std::slice::from_mut(&mut replacement))
            .await?;
        Ok(ClaimSupersedeResult {
            superseded,
            replacement,
        })
    }

    /// Read-only same-key grouping. It reports duplicate or competing active
    /// claims but never decides which one is true and never mutates them.
    pub async fn claim_conflicts(
        &self,
        params: ClaimConflictsParams,
    ) -> Result<ClaimConflictsResult> {
        let project_id = params.project_id.trim().to_string();
        if project_id.is_empty() {
            anyhow::bail!("project_id is required");
        }
        let store = self.store.clone();
        let project_for_check = project_id.clone();
        if tokio::task::spawn_blocking(move || store.get_project(&project_for_check))
            .await??
            .is_none()
        {
            anyhow::bail!("project not found: {project_id}");
        }
        let limit = params.limit.unwrap_or(100).clamp(1, 200) as usize;
        let store = self.store.clone();
        let project_for_rows = project_id.clone();
        let rows =
            tokio::task::spawn_blocking(move || store.claim_rows(&project_for_rows)).await??;
        let total_claims = rows.len() as u64;
        let now = OffsetDateTime::now_utc();
        let mut open = Vec::new();
        for mut row in rows {
            if matches!(
                row.status.as_str(),
                CLAIM_STATUS_SUPERSEDED | CLAIM_STATUS_ARCHIVED
            ) {
                continue;
            }
            apply_stale(&mut row, now);
            open.push(row);
        }
        let active_claims = open.len() as u64;
        self.enrich_claim_sources(&mut open).await?;
        let mut groups: std::collections::BTreeMap<String, Vec<Claim>> =
            std::collections::BTreeMap::new();
        for row in open {
            groups.entry(row.key.clone()).or_default().push(row);
        }
        let mut counts = ClaimConflictCounts::default();
        let mut conflicts = Vec::new();
        for (key, mut rows) in groups.into_iter().filter(|(_, rows)| rows.len() >= 2) {
            counts.keys_with_multiple_active = counts.keys_with_multiple_active.saturating_add(1);
            rows.sort_by(|left, right| {
                right
                    .updated_at
                    .cmp(&left.updated_at)
                    .then_with(|| left.id.cmp(&right.id))
            });
            let statements = rows
                .iter()
                .map(|row| crate::sha256_hex(row.statement.as_bytes()))
                .collect::<std::collections::BTreeSet<_>>();
            let kind = if statements.len() > 1 {
                counts.competing_groups = counts.competing_groups.saturating_add(1);
                "competing"
            } else {
                counts.duplicate_groups = counts.duplicate_groups.saturating_add(1);
                "duplicate"
            };
            let newest_at = rows
                .iter()
                .map(|row| row.updated_at.clone())
                .max()
                .unwrap_or_default();
            let oldest_at = rows
                .iter()
                .map(|row| row.updated_at.clone())
                .min()
                .unwrap_or_default();
            conflicts.push(ClaimConflictGroup {
                key,
                kind: kind.to_string(),
                claims: rows
                    .into_iter()
                    .take(20)
                    .map(|row| ClaimConflictRow {
                        id: row.id,
                        statement: truncate_chars(&row.statement, 240),
                        status: row.status,
                        stale: row.stale,
                        confidence: row.confidence,
                        updated_at: row.updated_at,
                        last_verified_at: row.last_verified_at,
                        source_url: row.source_url,
                        source_stale: row.source_stale,
                    })
                    .collect(),
                newest_at,
                oldest_at,
            });
        }
        conflicts.sort_by(|left, right| {
            right
                .kind
                .cmp(&left.kind)
                .then_with(|| right.newest_at.cmp(&left.newest_at))
                .then_with(|| left.key.cmp(&right.key))
        });
        let truncated = conflicts.len() > limit;
        conflicts.truncate(limit);
        Ok(ClaimConflictsResult {
            project_id,
            generated_at: vp_protocol::now_rfc3339(),
            advisory_only: true,
            total_claims,
            active_claims,
            counts,
            conflicts,
            truncated,
            warnings: vec![
                "grouping uses the operator-provided key; it is not semantic contradiction detection"
                    .to_string(),
                "different statements under one key may be complementary; no claim was resolved or changed"
                    .to_string(),
            ],
        })
    }

    /// Read-only claim audit history. It exposes bounded event metadata and
    /// never the statement, quote, or source content.
    pub async fn claim_history(&self, params: ClaimHistoryParams) -> Result<ClaimHistoryResult> {
        let claim_id = params.claim_id.trim().to_string();
        if claim_id.is_empty() {
            anyhow::bail!("claim_id is required");
        }
        let store = self.store.clone();
        let id = claim_id.clone();
        let claim = tokio::task::spawn_blocking(move || store.get_claim(&id))
            .await??
            .ok_or_else(|| anyhow!("claim not found: {claim_id}"))?;
        let limit = params.limit.unwrap_or(50).clamp(1, 200);
        let store = self.store.clone();
        let id = claim_id.clone();
        let (events, truncated) =
            tokio::task::spawn_blocking(move || store.list_claim_events(&id, limit)).await??;
        Ok(ClaimHistoryResult {
            claim_id,
            project_id: claim.project_id,
            events,
            truncated,
        })
    }

    /// Deterministic exact-substring check against local source chunks. It
    /// never fetches a URL, verifies semantic support, or modifies the claim.
    pub async fn claim_check(&self, params: ClaimCheckParams) -> Result<ClaimCheckResult> {
        let claim_id = params.claim_id.trim().to_string();
        if claim_id.is_empty() {
            anyhow::bail!("claim_id is required");
        }
        let store = self.store.clone();
        let id = claim_id.clone();
        let claim = tokio::task::spawn_blocking(move || store.get_claim(&id))
            .await??
            .ok_or_else(|| anyhow!("claim not found: {claim_id}"))?;
        let mut result = ClaimCheckResult {
            claim_id,
            source_id: claim.source_id.clone(),
            warnings: vec![
                "exact per-chunk substring check; a quote spanning chunk boundaries may not match"
                    .to_string(),
                "presence is not semantic support, factual truth, or approval".to_string(),
            ],
            ..ClaimCheckResult::default()
        };
        let Some(quote) = claim
            .quote
            .as_deref()
            .map(str::trim)
            .filter(|quote| !quote.is_empty())
        else {
            result.reason = "no_quote".to_string();
            return Ok(result);
        };
        result.quote_chars = quote.chars().count() as u64;
        let Some(source_id) = claim.source_id.clone() else {
            result.reason = "no_source_id".to_string();
            return Ok(result);
        };
        let store = self.store.clone();
        let id = source_id.clone();
        let (source, total_chunks, chunks) = tokio::task::spawn_blocking(move || {
            let source = store.get_source(&id)?;
            let total_chunks = store.source_chunk_count(&id)?;
            let mut chunks = Vec::new();
            let mut offset = 0u32;
            while chunks.len() < CHECK_MAX_CHUNKS {
                let page = store.source_chunks(&id, offset, 200)?;
                let page_len = page.len();
                chunks.extend(page);
                if page_len < 200 {
                    break;
                }
                offset = offset.saturating_add(page_len as u32);
            }
            Ok::<_, anyhow::Error>((source, total_chunks, chunks))
        })
        .await??;
        let Some(_source) = source else {
            result.reason = "source_missing".to_string();
            return Ok(result);
        };
        result.total_chunks = total_chunks as u64;
        result.checked = true;
        if total_chunks == 0 {
            result.found = Some(false);
            result.reason = "source_has_no_chunks".to_string();
            return Ok(result);
        }
        let mut found_chunk = None;
        let mut scanned_chars = 0u64;
        for chunk in &chunks {
            result.chunks_scanned = result.chunks_scanned.saturating_add(1);
            scanned_chars = scanned_chars.saturating_add(chunk.content.chars().count() as u64);
            if chunk.content.contains(quote) {
                found_chunk = Some(chunk.chunk_no);
                break;
            }
            if scanned_chars >= CHECK_MAX_CHARS {
                break;
            }
        }
        result.scanned_chars = scanned_chars;
        if let Some(chunk_no) = found_chunk {
            result.found = Some(true);
            result.first_chunk_no = Some(chunk_no);
            result.reason = "exact_match".to_string();
            return Ok(result);
        }
        result.truncated = result.chunks_scanned < result.total_chunks;
        result.found = if result.truncated { None } else { Some(false) };
        result.reason = if result.truncated {
            "truncated".to_string()
        } else {
            "exact_match_not_found".to_string()
        };
        Ok(result)
    }

    pub async fn claim_archive(&self, params: ClaimArchiveParams) -> Result<Claim> {
        let claim_id = params.claim_id.trim().to_string();
        if claim_id.is_empty() {
            anyhow::bail!("claim_id is required");
        }
        let now = vp_protocol::now_rfc3339();
        let event = json!({"claim_id": claim_id});
        let store = self.store.clone();
        let id_for_store = claim_id.clone();
        let stored =
            tokio::task::spawn_blocking(move || store.archive_claim(&id_for_store, &now, &event))
                .await??;
        let mut stored = stored.ok_or_else(|| anyhow!("claim not found: {claim_id}"))?;
        apply_stale(&mut stored, OffsetDateTime::now_utc());
        Ok(stored)
    }
}

fn bounded_text(value: &str, field: &str, max_chars: usize) -> Result<String> {
    let value = value.trim();
    if value.is_empty() {
        anyhow::bail!("{field} is required");
    }
    if value.chars().count() > max_chars {
        anyhow::bail!("{field} exceeds {max_chars} characters");
    }
    Ok(value.to_string())
}

fn optional_bounded_text(
    value: Option<&str>,
    field: &str,
    max_chars: usize,
) -> Result<Option<String>> {
    let Some(value) = value.map(str::trim).filter(|value| !value.is_empty()) else {
        return Ok(None);
    };
    if value.chars().count() > max_chars {
        anyhow::bail!("{field} exceeds {max_chars} characters");
    }
    Ok(Some(value.to_string()))
}

fn parse_confidence(value: Option<&str>) -> Result<String> {
    let confidence = value
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or(CLAIM_CONFIDENCE_MEDIUM)
        .to_ascii_lowercase();
    if !matches!(
        confidence.as_str(),
        CLAIM_CONFIDENCE_LOW | CLAIM_CONFIDENCE_MEDIUM | CLAIM_CONFIDENCE_HIGH
    ) {
        anyhow::bail!("confidence must be low, medium, or high");
    }
    Ok(confidence)
}

fn parse_optional_time(value: Option<&str>, field: &str) -> Result<Option<String>> {
    let Some(value) = value.map(str::trim).filter(|value| !value.is_empty()) else {
        return Ok(None);
    };
    parse_time(value).map_err(|_| anyhow!("{field} must be RFC 3339"))?;
    Ok(Some(value.to_string()))
}

fn parse_time(value: &str) -> Result<OffsetDateTime> {
    OffsetDateTime::parse(value, &Rfc3339).map_err(|error| anyhow!("invalid timestamp: {error}"))
}

impl Engine {
    /// Attach default-threshold source freshness to claim rows. Missing or
    /// unparsable sources leave the derived fields as `None`.
    async fn enrich_claim_sources(&self, claims: &mut [Claim]) -> Result<()> {
        let source_ids = claims
            .iter()
            .filter_map(|claim| claim.source_id.clone())
            .collect::<std::collections::BTreeSet<_>>();
        let mut derived = std::collections::BTreeMap::new();
        for source_id in source_ids {
            let store = self.store.clone();
            let id = source_id.clone();
            let source = tokio::task::spawn_blocking(move || store.get_source(&id)).await??;
            if let Some(source) = source {
                derived.insert(
                    source_id,
                    crate::engine::sources::freshness::default_source_freshness(&source),
                );
            }
        }
        for claim in claims {
            let Some(source_id) = claim.source_id.as_deref() else {
                continue;
            };
            let Some((class, age, stale)) = derived.get(source_id) else {
                continue;
            };
            claim.source_freshness_class = Some(class.clone());
            claim.source_age_days = *age;
            claim.source_stale = *stale;
        }
        Ok(())
    }
}

fn truncate_chars(value: &str, limit: usize) -> String {
    let mut chars = value.chars();
    let truncated = chars.by_ref().take(limit).collect::<String>();
    if chars.next().is_some() {
        format!("{truncated}…")
    } else {
        truncated
    }
}

fn apply_stale(claim: &mut Claim, now: OffsetDateTime) {
    let expired = claim
        .valid_until
        .as_deref()
        .and_then(|value| OffsetDateTime::parse(value, &Rfc3339).ok())
        .is_some_and(|value| value <= now);
    claim.stale =
        claim.status == CLAIM_STATUS_STALE || (claim.status == CLAIM_STATUS_ACTIVE && expired);
}

fn claim_counts(rows: &[Claim], now: OffsetDateTime) -> ClaimCounts {
    let mut counts = ClaimCounts {
        total: rows.len() as u64,
        ..ClaimCounts::default()
    };
    for row in rows {
        match row.status.as_str() {
            CLAIM_STATUS_ACTIVE if row.stale => counts.stale = counts.stale.saturating_add(1),
            CLAIM_STATUS_ACTIVE => counts.active = counts.active.saturating_add(1),
            CLAIM_STATUS_STALE => counts.stale = counts.stale.saturating_add(1),
            CLAIM_STATUS_SUPERSEDED => counts.superseded = counts.superseded.saturating_add(1),
            CLAIM_STATUS_ARCHIVED => counts.archived = counts.archived.saturating_add(1),
            _ => {}
        }
        if row.status == CLAIM_STATUS_ACTIVE && row.last_verified_at.is_none() {
            counts.unverified = counts.unverified.saturating_add(1);
        }
        if matches!(
            row.status.as_str(),
            CLAIM_STATUS_ACTIVE | CLAIM_STATUS_STALE
        ) && row.source_stale == Some(true)
        {
            counts.source_stale = counts.source_stale.saturating_add(1);
        }
        if row.status == CLAIM_STATUS_ACTIVE
            && (row.stale
                || row
                    .valid_until
                    .as_deref()
                    .and_then(|value| OffsetDateTime::parse(value, &Rfc3339).ok())
                    .is_some_and(|value| value <= now + time::Duration::days(EXPIRING_SOON_DAYS)))
        {
            counts.expiring_soon = counts.expiring_soon.saturating_add(1);
        }
    }
    counts
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;
    use time::Duration;

    fn rfc3339(value: OffsetDateTime) -> String {
        value.format(&Rfc3339).unwrap()
    }

    fn fixture() -> (
        TempDir,
        vp_store::Store,
        vp_protocol::types::Project,
        String,
    ) {
        let data = TempDir::new().unwrap();
        let repo = TempDir::new().unwrap();
        let store = vp_store::Store::open(data.path()).unwrap();
        let project = store
            .add_project(repo.path().to_str().unwrap(), Some("claims"))
            .unwrap();
        let source = vp_protocol::types::Source {
            id: "src-1".into(),
            project_id: project.id.clone(),
            kind: "web".into(),
            collection: None,
            title: "Docs".into(),
            uri: Some("https://example.com/docs".into()),
            mime_type: None,
            status: "indexed".into(),
            size_bytes: 10,
            sha256: "ab".repeat(32),
            revision: 1,
            chunk_count: 0,
            char_count: 0,
            token_count: 0,
            error: None,
            labels: Vec::new(),
            created_at: "2026-12-06T00:00:00Z".into(),
            updated_at: "2026-12-06T00:00:00Z".into(),
            indexed_at: None,
        };
        store.insert_source(&source, &[]).unwrap();
        (data, store, project, source.id)
    }

    fn create_params(project_id: &str, source_id: &str, key: &str) -> ClaimCreateParams {
        ClaimCreateParams {
            project_id: project_id.into(),
            key: key.into(),
            statement: "The cache TTL defaults to five minutes.".into(),
            source_id: Some(source_id.into()),
            source_url: None,
            quote: Some("defaults to five minutes".into()),
            published_at: None,
            valid_until: Some(rfc3339(OffsetDateTime::now_utc() + Duration::days(30))),
            confidence: Some("high".into()),
            created_by: Some("operator".into()),
        }
    }

    #[tokio::test]
    async fn claim_lifecycle_is_readable_and_non_destructive() {
        let (_data, store, project, source_id) = fixture();
        let engine = Engine::new(store.clone());
        let created = engine
            .claim_create(create_params(&project.id, &source_id, "api.ttl"))
            .await
            .unwrap();
        assert_eq!(created.key, "api.ttl");
        assert_eq!(created.status, "active");
        assert!(!created.stale);
        assert_eq!(
            created.source_url.as_deref(),
            Some("https://example.com/docs")
        );
        assert_eq!(created.source_freshness_class.as_deref(), Some("volatile"));
        assert_eq!(created.source_stale, Some(false));
        assert_eq!(created.quote_sha256.as_deref().map(str::len), Some(64));

        let listed = engine
            .claim_list(ClaimListParams {
                project_id: project.id.clone(),
                status: None,
                key_prefix: None,
                limit: None,
                source_stale: None,
            })
            .await
            .unwrap();
        assert_eq!(listed.counts.total, 1);
        assert_eq!(listed.counts.active, 1);
        assert_eq!(listed.counts.unverified, 1);
        assert_eq!(listed.claims[0].id, created.id);

        let replacement = engine
            .claim_create(ClaimCreateParams {
                statement: "The cache TTL is configurable; the default is five minutes.".into(),
                ..create_params(&project.id, &source_id, "api.ttl")
            })
            .await
            .unwrap();
        let conflicts = engine
            .claim_conflicts(ClaimConflictsParams {
                project_id: project.id.clone(),
                limit: None,
            })
            .await
            .unwrap();
        assert_eq!(conflicts.counts.competing_groups, 1);
        assert_eq!(conflicts.counts.keys_with_multiple_active, 1);
        assert_eq!(conflicts.conflicts[0].kind, "competing");
        assert_eq!(conflicts.conflicts[0].claims.len(), 2);

        for _ in 0..2 {
            engine
                .claim_create(ClaimCreateParams {
                    key: "same.key".into(),
                    statement: "Identical statement.".into(),
                    ..create_params(&project.id, &source_id, "same.key")
                })
                .await
                .unwrap();
        }
        let conflicts = engine
            .claim_conflicts(ClaimConflictsParams {
                project_id: project.id.clone(),
                limit: None,
            })
            .await
            .unwrap();
        assert_eq!(conflicts.counts.duplicate_groups, 1);
        assert_eq!(conflicts.counts.keys_with_multiple_active, 2);

        let verified = engine
            .claim_verify(ClaimVerifyParams {
                claim_id: replacement.id.clone(),
                valid_until: Some(rfc3339(OffsetDateTime::now_utc() + Duration::days(90))),
                note: Some("rechecked docs".into()),
            })
            .await
            .unwrap();
        assert!(verified.last_verified_at.is_some());
        assert!(!verified.stale);

        let pair = engine
            .claim_supersede(ClaimSupersedeParams {
                claim_id: created.id.clone(),
                replacement_claim_id: replacement.id.clone(),
            })
            .await
            .unwrap();
        assert_eq!(pair.superseded.status, "superseded");
        assert_eq!(
            pair.superseded.superseded_by.as_deref(),
            Some(replacement.id.as_str())
        );
        assert!(pair.replacement.supersedes.contains(&created.id));

        let archived = engine
            .claim_archive(ClaimArchiveParams {
                claim_id: replacement.id.clone(),
            })
            .await
            .unwrap();
        assert_eq!(archived.status, "archived");
        assert!(
            engine
                .claim_verify(ClaimVerifyParams {
                    claim_id: replacement.id,
                    valid_until: None,
                    note: None,
                })
                .await
                .is_err()
        );

        assert!(
            engine
                .claim_create(ClaimCreateParams {
                    statement: "No evidence.".into(),
                    source_id: None,
                    source_url: None,
                    ..create_params(&project.id, &source_id, "no.source")
                })
                .await
                .is_err()
        );
        assert!(
            engine
                .claim_create(ClaimCreateParams {
                    valid_until: Some("2020-01-01T00:00:00Z".into()),
                    ..create_params(&project.id, &source_id, "past")
                })
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn derived_stale_counts_do_not_change_stored_status() {
        let (_data, store, project, _source_id) = fixture();
        let engine = Engine::new(store.clone());
        let old_source = vp_protocol::types::Source {
            id: "src-old".into(),
            project_id: project.id.clone(),
            kind: "web".into(),
            collection: None,
            title: "Old docs".into(),
            uri: Some("https://example.com/old".into()),
            mime_type: None,
            status: "indexed".into(),
            size_bytes: 10,
            sha256: "cd".repeat(32),
            revision: 1,
            chunk_count: 0,
            char_count: 0,
            token_count: 0,
            error: None,
            labels: Vec::new(),
            created_at: "2025-01-01T00:00:00Z".into(),
            updated_at: "2025-01-01T00:00:00Z".into(),
            indexed_at: None,
        };
        store.insert_source(&old_source, &[]).unwrap();
        let claim = Claim {
            id: "claim-stale".into(),
            project_id: project.id.clone(),
            key: "api.old".into(),
            statement: "An older statement.".into(),
            source_id: Some("src-old".into()),
            source_url: Some("https://example.com/docs".into()),
            quote: None,
            quote_sha256: None,
            confidence: "medium".into(),
            status: CLAIM_STATUS_ACTIVE.into(),
            published_at: None,
            retrieved_at: "2026-01-01T00:00:00Z".into(),
            last_verified_at: Some("2026-01-01T00:00:00Z".into()),
            valid_until: Some("2026-02-01T00:00:00Z".into()),
            supersedes: Vec::new(),
            superseded_by: None,
            created_by: "operator".into(),
            created_at: "2026-01-01T00:00:00Z".into(),
            updated_at: "2026-01-01T00:00:00Z".into(),
            stale: false,
            source_freshness_class: None,
            source_age_days: None,
            source_stale: None,
        };
        store.insert_claim(&claim, &json!({})).unwrap();
        let listed = engine
            .claim_list(ClaimListParams {
                project_id: project.id.clone(),
                status: Some("stale".into()),
                key_prefix: None,
                limit: None,
                source_stale: None,
            })
            .await
            .unwrap();
        assert_eq!(listed.counts.stale, 1);
        assert_eq!(listed.claims.len(), 1);
        assert!(listed.claims[0].stale);
        assert_eq!(
            listed.claims[0].source_freshness_class.as_deref(),
            Some("volatile")
        );
        assert_eq!(listed.claims[0].source_stale, Some(true));
        assert_eq!(listed.counts.source_stale, 1);
        let filtered = engine
            .claim_list(ClaimListParams {
                project_id: project.id.clone(),
                status: None,
                key_prefix: None,
                limit: None,
                source_stale: Some(true),
            })
            .await
            .unwrap();
        assert_eq!(filtered.claims.len(), 1);
        assert_eq!(filtered.claims[0].id, "claim-stale");
        assert_eq!(
            store.get_claim("claim-stale").unwrap().unwrap().status,
            "active"
        );
    }
}

#[cfg(test)]
mod check_tests {
    use super::*;
    use tempfile::TempDir;

    fn fixture_with_chunks() -> (TempDir, vp_store::Store, vp_protocol::types::Project) {
        let data = TempDir::new().unwrap();
        let repo = TempDir::new().unwrap();
        let store = vp_store::Store::open(data.path()).unwrap();
        let project = store
            .add_project(repo.path().to_str().unwrap(), Some("claims-check"))
            .unwrap();
        let source = vp_protocol::types::Source {
            id: "src-chunks".into(),
            project_id: project.id.clone(),
            kind: "web".into(),
            collection: None,
            title: "Docs".into(),
            uri: Some("https://example.com/docs".into()),
            mime_type: None,
            status: "indexed".into(),
            size_bytes: 40,
            sha256: "ab".repeat(32),
            revision: 1,
            chunk_count: 1,
            char_count: 40,
            token_count: 10,
            error: None,
            labels: Vec::new(),
            created_at: "2026-12-06T00:00:00Z".into(),
            updated_at: "2026-12-06T00:00:00Z".into(),
            indexed_at: None,
        };
        let chunk = vp_protocol::types::SourceChunk {
            id: "chunk-1".into(),
            source_id: "src-chunks".into(),
            chunk_no: 0,
            heading: Some("TTL".into()),
            content: "The cache TTL defaults to five minutes.".into(),
            start_offset: 0,
            end_offset: 40,
            token_count: 10,
        };
        store.insert_source(&source, &[chunk]).unwrap();
        (data, store, project)
    }

    fn params(project_id: &str, source_id: &str, quote: Option<&str>) -> ClaimCreateParams {
        ClaimCreateParams {
            project_id: project_id.into(),
            key: "api.ttl".into(),
            statement: "The cache TTL defaults to five minutes.".into(),
            source_id: Some(source_id.into()),
            source_url: None,
            quote: quote.map(str::to_string),
            published_at: None,
            valid_until: None,
            confidence: Some("high".into()),
            created_by: Some("operator".into()),
        }
    }

    #[tokio::test]
    async fn claim_check_is_exact_and_read_only() {
        let (_data, store, project) = fixture_with_chunks();
        let engine = Engine::new(store.clone());
        let claim = engine
            .claim_create(params(&project.id, "src-chunks", Some("five minutes")))
            .await
            .unwrap();
        let found = engine
            .claim_check(ClaimCheckParams {
                claim_id: claim.id.clone(),
            })
            .await
            .unwrap();
        assert!(found.checked);
        assert_eq!(found.found, Some(true));
        assert_eq!(found.first_chunk_no, Some(0));
        assert_eq!(found.reason, "exact_match");
        assert_eq!(found.chunks_scanned, 1);

        let missing = engine
            .claim_create(params(&project.id, "src-chunks", Some("not in the source")))
            .await
            .unwrap();
        let missing = engine
            .claim_check(ClaimCheckParams {
                claim_id: missing.id,
            })
            .await
            .unwrap();
        assert_eq!(missing.found, Some(false));
        assert_eq!(missing.reason, "exact_match_not_found");

        let no_quote = engine
            .claim_create(params(&project.id, "src-chunks", None))
            .await
            .unwrap();
        let no_quote = engine
            .claim_check(ClaimCheckParams {
                claim_id: no_quote.id,
            })
            .await
            .unwrap();
        assert!(!no_quote.checked);
        assert_eq!(no_quote.reason, "no_quote");

        let no_source = engine
            .claim_create(ClaimCreateParams {
                source_id: None,
                source_url: Some("https://example.com/docs".into()),
                quote: Some("five minutes".into()),
                ..params(&project.id, "src-chunks", None)
            })
            .await
            .unwrap();
        let no_source = engine
            .claim_check(ClaimCheckParams {
                claim_id: no_source.id,
            })
            .await
            .unwrap();
        assert!(!no_source.checked);
        assert_eq!(no_source.reason, "no_source_id");

        let before = store.claim_rows(&project.id).unwrap().len();
        assert_eq!(before, 4);
    }
}
