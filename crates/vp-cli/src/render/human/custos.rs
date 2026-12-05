//! Human rendering for CUSTOS receipt lifecycle commands.
//!
//! Kept separate so the generic effects and memory-prune renderers cannot
//! mistake a receipt list or a tombstone result for a different shape.

use serde_json::Value;

pub(crate) fn print(value: &Value) -> bool {
    if value.get("output").is_some()
        && value.get("bytes").is_some()
        && value.get("bundle_sha256").is_some()
    {
        println!(
            "wrote CUSTOS receipt bundle {} ({} bytes, sha256 {})",
            value["output"].as_str().unwrap_or("?"),
            value["bytes"].as_u64().unwrap_or(0),
            value["bundle_sha256"].as_str().unwrap_or("?")
        );
        return true;
    }
    if value.get("bundle_sha256").is_some()
        && value.get("receipts").is_some()
        && value.get("imported").is_some()
    {
        println!(
            "CUSTOS receipt bundle {} imported={} receipts={} tombstones={}",
            value["bundle_sha256"].as_str().unwrap_or("?"),
            value["imported"].as_bool().unwrap_or(false),
            value["receipts"].as_u64().unwrap_or(0),
            value["tombstones"].as_u64().unwrap_or(0)
        );
        return true;
    }
    if value.get("mirror_valid").is_some() && value.get("db_receipts").is_some() {
        println!(
            "receipt mirror: present={} valid={} manifest_stale={}",
            value
                .get("mirror_present")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            value
                .get("mirror_valid")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            value
                .get("manifest_stale")
                .and_then(Value::as_bool)
                .unwrap_or(false)
        );
        println!(
            "records={} tombstones={} db_receipts={} db_tombstones={} pending_tombstones={} drift={}",
            value.get("records").and_then(Value::as_u64).unwrap_or(0),
            value.get("tombstones").and_then(Value::as_u64).unwrap_or(0),
            value
                .get("db_receipts")
                .and_then(Value::as_u64)
                .unwrap_or(0),
            value
                .get("db_tombstones")
                .and_then(Value::as_u64)
                .unwrap_or(0),
            value
                .get("pending_tombstones")
                .and_then(Value::as_u64)
                .unwrap_or(0),
            value.get("drift").and_then(Value::as_u64).unwrap_or(0)
        );
        if let Some(head) = value.get("head_hash").and_then(Value::as_str) {
            println!("head={head}");
        }
        if let Some(issues) = value.get("issues").and_then(Value::as_array) {
            for issue in issues {
                if let Some(issue) = issue.as_str() {
                    println!("issue: {issue}");
                }
            }
        }
        return true;
    }

    if value.get("candidates").is_some()
        && value.get("deleted").is_some()
        && value.get("dry_run").is_some()
        && value.get("mirror_pending").is_some()
    {
        let candidates = value.get("candidates").and_then(Value::as_u64).unwrap_or(0);
        let deleted = value.get("deleted").and_then(Value::as_u64).unwrap_or(0);
        if value
            .get("dry_run")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            println!("CUSTOS receipt prune candidates: {candidates} (dry run)");
        } else {
            println!(
                "CUSTOS receipt prune candidates={candidates} deleted={deleted} mirror_pending={}",
                value
                    .get("mirror_pending")
                    .and_then(Value::as_u64)
                    .unwrap_or(0)
            );
        }
        return true;
    }

    if let Some(bundles) = value.get("bundles").and_then(Value::as_array) {
        println!("CUSTOS imported receipt bundles: {}", bundles.len());
        for bundle in bundles {
            println!(
                "{}  receipts={} tombstones={} imported={}",
                bundle
                    .get("bundle_sha256")
                    .and_then(Value::as_str)
                    .unwrap_or("-"),
                bundle.get("receipts").and_then(Value::as_u64).unwrap_or(0),
                bundle
                    .get("tombstones")
                    .and_then(Value::as_u64)
                    .unwrap_or(0),
                bundle
                    .get("imported_at")
                    .and_then(Value::as_str)
                    .unwrap_or("-")
            );
        }
        return true;
    }

    if value.get("candidates").is_some()
        && value.get("deleted").is_some()
        && value.get("dry_run").is_some()
        && value.get("mirror_pending").is_none()
    {
        let candidates = value.get("candidates").and_then(Value::as_u64).unwrap_or(0);
        let deleted = value.get("deleted").and_then(Value::as_u64).unwrap_or(0);
        if value
            .get("dry_run")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            println!("imported CUSTOS bundle prune candidates: {candidates} (dry run)");
        } else {
            println!("imported CUSTOS bundle prune candidates={candidates} deleted={deleted}");
        }
        return true;
    }

    if value
        .as_object()
        .is_some_and(|object| object.len() == 1 && object.contains_key("receipts"))
        && let Some(receipts) = value.get("receipts").and_then(Value::as_array)
    {
        println!("CUSTOS receipts: {}", receipts.len());
        for receipt in receipts {
            println!(
                "{}  {}  {}  session={}  {}",
                receipt
                    .get("intent_id")
                    .and_then(Value::as_str)
                    .unwrap_or("-"),
                receipt
                    .get("action_id")
                    .and_then(Value::as_str)
                    .unwrap_or("-"),
                receipt.get("status").and_then(Value::as_str).unwrap_or("-"),
                receipt
                    .get("session_id")
                    .and_then(Value::as_str)
                    .filter(|session| !session.is_empty())
                    .unwrap_or("-"),
                receipt
                    .get("postcondition")
                    .and_then(Value::as_str)
                    .unwrap_or("")
            );
        }
        return true;
    }

    false
}
