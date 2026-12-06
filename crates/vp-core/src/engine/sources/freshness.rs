use super::*;

use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use vp_protocol::types::{SourceFreshnessResult, SourceFreshnessRow};

const DEFAULT_VOLATILE_DAYS: u32 = 30;
const DEFAULT_STABLE_DAYS: u32 = 180;
const MAX_ROWS: usize = 1_000;

impl Engine {
    /// Read-only source freshness audit. It classifies sources by an explicit
    /// `freshness:*` label, then URI scheme, then kind, and compares local
    /// `updated_at`/`created_at` age against per-request thresholds.
    ///
    /// It does not fetch the URI, re-hash content, verify a claim, or mutate a
    /// source. A "fresh" source can still be wrong.
    pub async fn source_freshness(
        &self,
        project_id: &str,
        volatile_days: Option<u32>,
        stable_days: Option<u32>,
    ) -> Result<SourceFreshnessResult> {
        let store = self.store.clone();
        let project = project_id.to_string();
        if tokio::task::spawn_blocking(move || store.get_project(&project))
            .await??
            .is_none()
        {
            anyhow::bail!("project not found: {project_id}");
        }
        let volatile_days = volatile_days
            .unwrap_or(DEFAULT_VOLATILE_DAYS)
            .clamp(1, 3_650);
        let stable_days = stable_days.unwrap_or(DEFAULT_STABLE_DAYS).clamp(1, 3_650);
        let listing = self
            .list_sources(project_id.to_string(), None, None, Some(MAX_ROWS as u32))
            .await?;
        let total_sources = listing.stats.sources as u64;
        let now = OffsetDateTime::now_utc();
        let mut rows = Vec::with_capacity(listing.sources.len().min(MAX_ROWS));
        for source in listing.sources.iter().take(MAX_ROWS) {
            let (class, threshold) = classify_source(source, volatile_days, stable_days);
            let age_days = parse_age_days(&source.updated_at, now)
                .or_else(|| parse_age_days(&source.created_at, now));
            let stale = match (class, age_days) {
                ("immutable", _) => Some(false),
                (_, Some(age)) => Some(age > threshold),
                _ => None,
            };
            let missing_uri = source
                .uri
                .as_deref()
                .is_none_or(|uri| uri.trim().is_empty());
            rows.push(SourceFreshnessRow {
                source_id: source.id.clone(),
                title: source.title.clone(),
                kind: source.kind.clone(),
                collection: source.collection.clone(),
                labels: source.labels.clone(),
                uri: source.uri.clone(),
                sha256: source.sha256.clone(),
                status: source.status.clone(),
                freshness_class: class.to_string(),
                age_days,
                threshold_days: (class != "immutable").then_some(threshold),
                stale,
                updated_at: source.updated_at.clone(),
                missing_uri,
                missing_hash: source.sha256.trim().is_empty(),
            });
        }
        rows.sort_by(|left, right| {
            right
                .stale
                .cmp(&left.stale)
                .then_with(|| right.age_days.cmp(&left.age_days))
                .then_with(|| left.title.cmp(&right.title))
                .then_with(|| left.source_id.cmp(&right.source_id))
        });

        let volatile_sources = rows
            .iter()
            .filter(|row| row.freshness_class == "volatile")
            .count() as u64;
        let stable_sources = rows
            .iter()
            .filter(|row| row.freshness_class == "stable")
            .count() as u64;
        let immutable_sources = rows
            .iter()
            .filter(|row| row.freshness_class == "immutable")
            .count() as u64;
        let stale_sources = rows.iter().filter(|row| row.stale == Some(true)).count() as u64;
        let unknown_age_sources = rows.iter().filter(|row| row.age_days.is_none()).count() as u64;
        let missing_uri_sources = rows.iter().filter(|row| row.missing_uri).count() as u64;
        let truncated = total_sources > rows.len() as u64;
        let mut warnings = vec![
            "age is based on local updated_at (fallback created_at), not the source's publication date"
                .to_string(),
            "no network re-fetch, content-hash verification, or claim support check was performed"
                .to_string(),
            "freshness:volatile|stable|immutable labels override URI/kind classification; a fresh source can still be wrong"
                .to_string(),
        ];
        if truncated {
            warnings.push(format!(
                "source list is capped at {MAX_ROWS}; counts cover the newest rows"
            ));
        }

        Ok(SourceFreshnessResult {
            project_id: project_id.to_string(),
            generated_at: vp_protocol::now_rfc3339(),
            advisory_only: true,
            volatile_days,
            stable_days,
            total_sources,
            volatile_sources,
            stable_sources,
            immutable_sources,
            stale_sources,
            unknown_age_sources,
            missing_uri_sources,
            truncated,
            sources: rows,
            warnings,
        })
    }
}

/// Default-threshold source freshness used by the claim ledger. It is the
/// same classification/age rule as the audit, without per-request overrides.
pub(crate) fn default_source_freshness(
    source: &vp_protocol::types::Source,
) -> (String, Option<u64>, Option<bool>) {
    let (class, threshold) = classify_source(source, DEFAULT_VOLATILE_DAYS, DEFAULT_STABLE_DAYS);
    let now = OffsetDateTime::now_utc();
    let age_days =
        parse_age_days(&source.updated_at, now).or_else(|| parse_age_days(&source.created_at, now));
    let stale = match (class, age_days) {
        ("immutable", _) => Some(false),
        (_, Some(age)) => Some(age > threshold),
        _ => None,
    };
    (class.to_string(), age_days, stale)
}

fn classify_source(
    source: &vp_protocol::types::Source,
    volatile_days: u32,
    stable_days: u32,
) -> (&'static str, u64) {
    for label in &source.labels {
        let label = label.trim().to_ascii_lowercase();
        if let Some(class) = label.strip_prefix("freshness:") {
            match class {
                "volatile" => return ("volatile", u64::from(volatile_days)),
                "stable" => return ("stable", u64::from(stable_days)),
                "immutable" => return ("immutable", u64::MAX),
                _ => {}
            }
        }
    }
    let uri = source.uri.as_deref().unwrap_or("").to_ascii_lowercase();
    if uri.starts_with("http://") || uri.starts_with("https://") {
        return ("volatile", u64::from(volatile_days));
    }
    match source.kind.as_str() {
        "web" | "url" | "http" => ("volatile", u64::from(volatile_days)),
        _ => ("stable", u64::from(stable_days)),
    }
}

fn parse_age_days(value: &str, now: OffsetDateTime) -> Option<u64> {
    let parsed = OffsetDateTime::parse(value.trim(), &Rfc3339).ok()?;
    Some((now - parsed).whole_days().max(0) as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source(labels: &[&str], uri: Option<&str>, kind: &str) -> vp_protocol::types::Source {
        vp_protocol::types::Source {
            id: "src-1".into(),
            project_id: "prj-1".into(),
            kind: kind.into(),
            collection: None,
            title: "source".into(),
            uri: uri.map(str::to_string),
            mime_type: None,
            status: "indexed".into(),
            size_bytes: 1,
            sha256: "00".repeat(32),
            revision: 1,
            chunk_count: 1,
            char_count: 1,
            token_count: 1,
            error: None,
            labels: labels.iter().map(|label| (*label).to_string()).collect(),
            created_at: "2026-01-01T00:00:00Z".into(),
            updated_at: "2026-01-01T00:00:00Z".into(),
            indexed_at: None,
        }
    }

    #[test]
    fn classification_prefers_labels_then_uri_then_kind() {
        let labeled = source(&["freshness:immutable"], Some("https://example.com"), "web");
        assert_eq!(classify_source(&labeled, 30, 180).0, "immutable");
        let web = source(&[], Some("https://example.com"), "file");
        assert_eq!(classify_source(&web, 30, 180).0, "volatile");
        let file = source(&[], None, "file");
        assert_eq!(classify_source(&file, 30, 180).0, "stable");
        let unknown_label = source(&["freshness:other"], None, "file");
        assert_eq!(classify_source(&unknown_label, 30, 180).0, "stable");
    }
}

#[cfg(test)]
mod engine_tests {
    use super::*;
    use tempfile::TempDir;

    fn init_repo(path: &std::path::Path) {
        for args in [
            vec!["init", "-b", "main"],
            vec!["add", "."],
            vec![
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.com",
                "commit",
                "-m",
                "init",
            ],
        ] {
            let status = std::process::Command::new("git")
                .args(&args)
                .current_dir(path)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .unwrap();
            assert!(status.success(), "git {args:?} failed");
            if args[0] == "init" {
                std::fs::write(path.join("README.md"), "freshness test\n").unwrap();
            }
        }
    }

    fn source(
        id: &str,
        project_id: &str,
        kind: &str,
        uri: Option<&str>,
        labels: &[&str],
        updated_at: &str,
    ) -> vp_protocol::types::Source {
        vp_protocol::types::Source {
            id: id.into(),
            project_id: project_id.into(),
            kind: kind.into(),
            collection: None,
            title: format!("source {id}"),
            uri: uri.map(str::to_string),
            mime_type: None,
            status: "indexed".into(),
            size_bytes: 10,
            sha256: "ab".repeat(32),
            revision: 1,
            chunk_count: 0,
            char_count: 0,
            token_count: 0,
            error: None,
            labels: labels.iter().map(|label| (*label).to_string()).collect(),
            created_at: updated_at.into(),
            updated_at: updated_at.into(),
            indexed_at: None,
        }
    }

    #[tokio::test]
    async fn source_freshness_is_read_only_and_classifies_age() {
        let data = TempDir::new().unwrap();
        let repo = TempDir::new().unwrap();
        init_repo(repo.path());
        let store = vp_store::Store::open(data.path()).unwrap();
        let project = store
            .add_project(repo.path().to_str().unwrap(), Some("freshness"))
            .unwrap();
        let engine = Engine::new(store.clone());
        let old = "2026-08-01T00:00:00Z";
        let recent = "2026-11-26T00:00:00Z";
        for row in [
            source(
                "web-old",
                &project.id,
                "web",
                Some("https://example.com"),
                &[],
                old,
            ),
            source("file-recent", &project.id, "file", None, &[], recent),
            source(
                "immutable-old",
                &project.id,
                "file",
                None,
                &["freshness:immutable"],
                old,
            ),
            source("bad-date", &project.id, "file", None, &[], "not-a-date"),
        ] {
            store.insert_source(&row, &[]).unwrap();
        }
        let before = store.list_sources(&project.id, None, None, None).unwrap();
        let result = engine
            .source_freshness(&project.id, Some(30), Some(180))
            .await
            .unwrap();
        let after = store.list_sources(&project.id, None, None, None).unwrap();
        assert_eq!(before.len(), after.len());
        assert_eq!(before[0].updated_at, after[0].updated_at);
        assert_eq!(result.total_sources, 4);
        assert_eq!(result.volatile_sources, 1);
        assert_eq!(result.stable_sources, 2);
        assert_eq!(result.immutable_sources, 1);
        assert_eq!(result.stale_sources, 1);
        assert_eq!(result.unknown_age_sources, 1);
        assert!(result.advisory_only);
        let web = result
            .sources
            .iter()
            .find(|row| row.source_id == "web-old")
            .expect("web row");
        assert_eq!(web.freshness_class, "volatile");
        assert_eq!(web.stale, Some(true));
        let immutable = result
            .sources
            .iter()
            .find(|row| row.source_id == "immutable-old")
            .expect("immutable row");
        assert_eq!(immutable.freshness_class, "immutable");
        assert_eq!(immutable.stale, Some(false));
        let unknown = result
            .sources
            .iter()
            .find(|row| row.source_id == "bad-date")
            .expect("unknown row");
        assert_eq!(unknown.age_days, None);
        assert_eq!(unknown.stale, None);
        let serialized = serde_json::to_string(&result).unwrap();
        assert!(!serialized.contains("goal"));
    }
}
