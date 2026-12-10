use super::*;

use std::collections::BTreeMap;

use vp_protocol::types::{
    SecretExposureCount, SecretExposureEntry, SecretExposureParams, SecretExposureResult,
};

const MAX_SCAN: u32 = 5_000;
const MAX_ENTRIES: usize = 200;
const CAVEAT: &str = "Pattern/key audit only. It uses the deterministic persistence redactor; it is not an entropy classifier, does not return matched values, and does not rewrite rows, bundles, or backups. A-class execution inputs (messages/tool calls, artifact/source bytes, spill output, mailbox/steering/questions/memory/compaction summaries) remain raw by design because the provider or resume path reads them. No cryptographic erasure is provided.";

impl Engine {
    /// Read-only audit of persisted secret-shaped text. It never appends an
    /// event, mutates a row, or returns the matched value.
    pub async fn session_secret_exposure(
        &self,
        params: SecretExposureParams,
    ) -> Result<SecretExposureResult> {
        let requested = params.session_id.clone();
        let store = self.store.clone();
        let session = tokio::task::spawn_blocking(move || store.get_session(&requested))
            .await??
            .ok_or_else(|| anyhow!("session not found: {}", params.session_id))?;
        let limit = params.limit.unwrap_or(1_000).clamp(1, MAX_SCAN);
        let acknowledged = match self.get_project_run_policy(&session.project_id).await {
            Ok(result) => result.policy.acknowledge_execution_inputs,
            Err(_) => false,
        };

        let messages = self.list_messages(&session.id).await?;
        let effect_rows = self
            .session_effects(&session.id, None, true, limit)
            .await
            .map(|result| result.receipts)
            .unwrap_or_default();
        let store = self.store.clone();
        let session_id = session.id.clone();
        let events = tokio::task::spawn_blocking(move || {
            store.list_recent_events_window(&session_id, limit)
        })
        .await??;

        let mut counts = BTreeMap::new();
        let mut entries = Vec::new();
        let mut findings = 0u64;
        let mut push = |surface: &str, row_id: &str, field: &str, kind: &str| {
            findings = findings.saturating_add(1);
            *counts.entry(surface.to_string()).or_insert(0u64) += 1;
            if entries.len() < MAX_ENTRIES {
                entries.push(SecretExposureEntry {
                    surface: surface.to_string(),
                    row_id: row_id.to_string(),
                    field: field.to_string(),
                    match_kind: kind.to_string(),
                });
            }
        };

        let scanned_messages = messages.len() as u64;
        for message in &messages {
            if text_has_redaction(&message.content) {
                push("messages", &message.id, "content", "credential_shape");
            }
            if json_has_redaction(&message.tool_calls) {
                push("messages", &message.id, "tool_calls", "sensitive_key");
            }
        }

        let scanned_events = events.len() as u64;
        for event in &events {
            if json_has_redaction(&event.payload) {
                push(
                    "events",
                    &event.seq.to_string(),
                    &event.kind,
                    "sensitive_key",
                );
            }
        }

        let scanned_effects = effect_rows.len() as u64;
        for receipt in &effect_rows {
            if let Some(external_id) = receipt.external_id.as_deref()
                && text_has_redaction(external_id)
            {
                push("effects", &receipt.id, "external_id", "credential_shape");
            }
            if let Some(note) = receipt.evidence.note.as_deref()
                && text_has_redaction(note)
            {
                push("effects", &receipt.id, "note", "credential_shape");
            }
        }

        let counts = counts
            .into_iter()
            .map(|(surface, count)| SecretExposureCount { surface, count })
            .collect::<Vec<_>>();
        Ok(SecretExposureResult {
            session_id: session.id,
            generated_at: now_rfc3339(),
            read_only: true,
            pattern_only: true,
            acknowledged,
            scanned_messages,
            scanned_events,
            scanned_effects,
            findings,
            counts,
            truncated: entries.len() == MAX_ENTRIES
                || messages.len() as u32 >= limit
                || events.len() as u32 >= limit,
            entries,
            caveat: CAVEAT.to_string(),
        })
    }
}

fn text_has_redaction(text: &str) -> bool {
    !text.is_empty() && crate::tooling::errors::redact_secrets_for_display(text) != text
}

fn json_has_redaction(value: &serde_json::Value) -> bool {
    !value.is_null() && crate::tooling::redaction::redact_persisted_value(value) != *value
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn git_repo(path: &std::path::Path) {
        std::fs::write(path.join("README.md"), "secret exposure\n").unwrap();
        for args in [
            vec!["init", "-q", "-b", "main"],
            vec!["add", "README.md"],
            vec![
                "-c",
                "user.name=Secret Test",
                "-c",
                "user.email=secret@example.test",
                "commit",
                "-q",
                "-m",
                "initial",
            ],
        ] {
            let status = std::process::Command::new("git")
                .args(&args)
                .current_dir(path)
                .status()
                .unwrap();
            assert!(status.success(), "git {args:?} failed");
        }
    }

    async fn fixture() -> (TempDir, Engine, vp_protocol::types::Session) {
        let data = TempDir::new().unwrap();
        let repo = TempDir::new().unwrap();
        git_repo(repo.path());
        let engine = Engine::new(Store::open(data.path()).unwrap());
        let project = engine
            .store()
            .add_project(repo.path().to_str().unwrap(), Some("secret"))
            .unwrap();
        let session = engine
            .create_session(project.id.clone(), "secret audit".into(), None)
            .await
            .unwrap();
        (data, engine, session)
    }

    #[tokio::test]
    async fn secret_exposure_flags_message_and_event_without_returning_the_secret() {
        let (_data, engine, session) = fixture().await;
        let secret = "sk_live_1234567890abcdef";
        engine
            .append_message(
                &session.id,
                "assistant",
                &format!("copied Authorization: Bearer {secret}"),
                serde_json::json!([]),
                None,
            )
            .await
            .unwrap();
        engine
            .append_event(
                &session.id,
                "agent.message",
                serde_json::json!({"text": format!("API_KEY={secret}")}),
            )
            .await
            .unwrap();
        let result = engine
            .session_secret_exposure(SecretExposureParams {
                session_id: session.id.clone(),
                limit: Some(100),
            })
            .await
            .unwrap();
        assert!(result.read_only);
        assert!(result.pattern_only);
        assert!(!result.acknowledged);
        assert!(result.findings >= 2, "{result:?}");
        assert!(
            result
                .entries
                .iter()
                .any(|entry| entry.surface == "messages")
        );
        assert!(result.entries.iter().any(|entry| entry.surface == "events"));
        let encoded = serde_json::to_string(&result).unwrap();
        assert!(!encoded.contains(secret), "audit must not echo the secret");
    }

    #[tokio::test]
    async fn secret_exposure_reports_project_acknowledgement() {
        let (_data, engine, session) = fixture().await;
        let mut policy = engine
            .get_project_run_policy(&session.project_id)
            .await
            .unwrap()
            .policy;
        policy.acknowledge_execution_inputs = true;
        engine
            .set_project_run_policy(vp_protocol::types::SetProjectRunPolicyParams {
                project_id: session.project_id.clone(),
                policy,
            })
            .await
            .unwrap();
        let result = engine
            .session_secret_exposure(SecretExposureParams {
                session_id: session.id,
                limit: None,
            })
            .await
            .unwrap();
        assert!(result.acknowledged);
        assert_eq!(result.findings, 0);
    }
}
