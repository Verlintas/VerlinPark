//! Project claim-ledger commands.

use super::*;

pub(super) async fn dispatch(
    command: Command,
    discovery: Discovery,
    _json: bool,
) -> Result<Option<Value>> {
    let value = match command {
        Command::ClaimCreate {
            project,
            key,
            statement,
            source_id,
            source_url,
            quote,
            published_at,
            valid_until,
            confidence,
            created_by,
        } => {
            let mut params = json!({
                "project_id": project,
                "key": key,
                "statement": statement,
            });
            if let Some(source_id) = source_id {
                params["source_id"] = json!(source_id);
            }
            if let Some(source_url) = source_url {
                params["source_url"] = json!(source_url);
            }
            if let Some(quote) = quote {
                params["quote"] = json!(quote);
            }
            if let Some(published_at) = published_at {
                params["published_at"] = json!(published_at);
            }
            if let Some(valid_until) = valid_until {
                params["valid_until"] = json!(valid_until);
            }
            if let Some(confidence) = confidence {
                params["confidence"] = json!(confidence);
            }
            if let Some(created_by) = created_by {
                params["created_by"] = json!(created_by);
            }
            rpc(&discovery, "claim.create", params).await?
        }
        Command::Claims {
            project,
            status,
            key_prefix,
            limit,
            source_stale,
        } => {
            let mut params = json!({"project_id": project});
            if let Some(status) = status {
                params["status"] = json!(status);
            }
            if let Some(key_prefix) = key_prefix {
                params["key_prefix"] = json!(key_prefix);
            }
            if let Some(limit) = limit {
                params["limit"] = json!(limit);
            }
            if source_stale {
                params["source_stale"] = json!(true);
            }
            rpc(&discovery, "claim.list", params).await?
        }
        Command::ClaimVerify {
            claim_id,
            valid_until,
            note,
        } => {
            let mut params = json!({"claim_id": claim_id});
            if let Some(valid_until) = valid_until {
                params["valid_until"] = json!(valid_until);
            }
            if let Some(note) = note {
                params["note"] = json!(note);
            }
            rpc(&discovery, "claim.verify", params).await?
        }
        Command::ClaimCheck { claim_id } => {
            rpc(&discovery, "claim.check", json!({"claim_id": claim_id})).await?
        }
        Command::ClaimConflicts { project, limit } => {
            let mut params = json!({"project_id": project});
            if let Some(limit) = limit {
                params["limit"] = json!(limit);
            }
            rpc(&discovery, "claim.conflicts", params).await?
        }
        Command::ClaimHistory { claim_id, limit } => {
            let mut params = json!({"claim_id": claim_id});
            if let Some(limit) = limit {
                params["limit"] = json!(limit);
            }
            rpc(&discovery, "claim.history", params).await?
        }
        Command::ClaimSupersede {
            claim_id,
            replacement_claim_id,
        } => {
            rpc(
                &discovery,
                "claim.supersede",
                json!({
                    "claim_id": claim_id,
                    "replacement_claim_id": replacement_claim_id,
                }),
            )
            .await?
        }
        Command::ClaimArchive { claim_id } => {
            rpc(&discovery, "claim.archive", json!({"claim_id": claim_id})).await?
        }
        _ => unreachable!("non-claim command routed to claim dispatch"),
    };
    Ok(Some(value))
}
