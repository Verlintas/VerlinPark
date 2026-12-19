use super::*;

#[cfg(test)]
mod tests {
    use super::*;
    use time::OffsetDateTime;
    use vp_protocol::types::{PlanDepartment, PlanTask, TeamPlan};

    fn plan() -> TeamPlan {
        TeamPlan {
            goal: "custos L2b replay".into(),
            departments: vec![PlanDepartment {
                name: "impl".into(),
                manager_title: "Implementation".into(),
                profile: "coding".into(),
                objective: "implement".into(),
                token_budget: None,
                cost_budget_usd: None,
            }],
            tasks: vec![PlanTask {
                id: "T1".into(),
                department: "impl".into(),
                title: "T1".into(),
                kind: "coding".into(),
                priority: 0,
                profile: None,
                deps: vec![],
                write_scope: vec!["src/**".into()],
                acceptance: vec!["done".into()],
                token_budget: None,
                cost_budget_usd: None,
                parent_task_id: None,
                fanout_key: None,
                fanout_join_for: None,
            }],
        }
    }

    #[tokio::test]
    async fn rpr_02_release_replays_as_a_pending_task_queue() {
        let temp = tempfile::TempDir::new().unwrap();
        let store = vp_store::Store::open(temp.path()).unwrap();
        let project = store
            .add_project(temp.path().to_str().unwrap(), Some("custos l2b"))
            .unwrap();
        let session = store.create_session(&project.id, "custos l2b").unwrap();
        let plan = plan();
        let event = store
            .append_event(
                &session.id,
                "team_plan.submitted",
                serde_json::to_value(&plan).unwrap(),
            )
            .unwrap();
        store
            .sync_plan_tasks(&session.id, &project.id, event.seq, &plan)
            .unwrap();
        let claimed = store
            .claim_plan_tasks(&session.id, event.seq, &["T1".into()])
            .unwrap();
        assert_eq!(claimed[0].status, "running");

        let target = vp_protocol::custos::PlanTaskClaimTarget {
            session_id: session.id.clone(),
            plan_seq: event.seq,
            task_id: "T1".into(),
            status: claimed[0].status.clone(),
            attempts: claimed[0].attempts,
            started_at: claimed[0].started_at.clone(),
        };
        let request = CustosTaskClaimReleaseRequest {
            target_hash: target.target_hash().unwrap(),
            target,
            intent_id: "11".repeat(16),
            intent_hash: "22".repeat(32),
            now_unix: OffsetDateTime::now_utc().unix_timestamp()
                + vp_protocol::custos::STALE_TASK_CLAIM_SECS
                + 1,
        };
        let outcome = store
            .release_stale_plan_task_for_custos_action(&request)
            .unwrap();
        let CustosTaskClaimReleaseOutcome::Applied { task, .. } = outcome else {
            panic!("expected applied");
        };
        assert_eq!(task.status, "pending");
        assert_eq!(task.attempts, claimed[0].attempts);

        let engine = Engine::new(store);
        let report = engine.replay_session(&session.id).await.unwrap();
        assert!(
            report.task_queue_matches,
            "task queue drift after RPR-02: {:?}",
            report.mismatches
        );
    }

    #[test]
    fn key_history_accepts_only_active_or_in_grace_roles() {
        use ring::signature::{Ed25519KeyPair, KeyPair as _};
        use vp_protocol::custos::{
            CustosIntentRole, CustosKeyHistory, CustosKeyRecord, CustosKeyStatus,
            KEY_HISTORY_RELATIVE, KEY_HISTORY_SCHEMA, key_history_message,
        };

        let temp = tempfile::TempDir::new().unwrap();
        let public = temp.path().join("public");
        let keys = public.join("keys");
        fs::create_dir_all(&keys).unwrap();
        let install = Ed25519KeyPair::from_seed_unchecked(&[7u8; 32]).unwrap();
        let install_public: [u8; 32] = install.public_key().as_ref().try_into().unwrap();
        fs::write(keys.join("install.pub"), install_public).unwrap();
        let old = Ed25519KeyPair::from_seed_unchecked(&[21u8; 32]).unwrap();
        let new = Ed25519KeyPair::from_seed_unchecked(&[22u8; 32]).unwrap();
        let old_public: [u8; 32] = old.public_key().as_ref().try_into().unwrap();
        let new_public: [u8; 32] = new.public_key().as_ref().try_into().unwrap();
        let now = 1_800_000_000i64;
        let record =
            |key: &[u8; 32], status: CustosKeyStatus, until: Option<i64>| CustosKeyRecord {
                key_id: action_install_key_id(key),
                public_key: BASE64.encode(key),
                status,
                not_after_unix: until,
            };
        let mut role_keys = std::collections::BTreeMap::new();
        role_keys.insert(
            "core".to_string(),
            vec![
                record(&old_public, CustosKeyStatus::Retired, Some(now + 60)),
                record(&new_public, CustosKeyStatus::Active, None),
            ],
        );
        for (role, key) in [
            ("warden", &[23u8; 32]),
            ("anchor", &[24u8; 32]),
            ("sentinel", &[25u8; 32]),
        ] {
            role_keys.insert(
                role.to_string(),
                vec![record(key, CustosKeyStatus::Active, None)],
            );
        }
        let mut history = CustosKeyHistory {
            schema: KEY_HISTORY_SCHEMA.into(),
            install_id: "install-test".into(),
            generation: 1,
            updated_at_unix: now,
            install_keys: vec![record(&install_public, CustosKeyStatus::Active, None)],
            role_keys,
            key_id: action_install_key_id(&install_public),
            signature: None,
        };
        let message = key_history_message(&history).unwrap();
        history.signature = Some(BASE64.encode(install.sign(&message).as_ref()));
        let path = keys.join(KEY_HISTORY_RELATIVE);
        fs::write(&path, serde_json::to_vec(&history).unwrap()).unwrap();
        let guard = CustosGuard::at(public.join("advanced.json"), false);
        assert_eq!(
            role_public_key(
                &guard,
                CustosIntentRole::Core,
                &action_install_key_id(&old_public),
                "install-test",
                now,
            )
            .unwrap(),
            old_public
        );
        assert!(
            role_public_key(
                &guard,
                CustosIntentRole::Core,
                &action_install_key_id(&old_public),
                "install-test",
                now + 61,
            )
            .is_err()
        );

        history.role_keys.get_mut("core").unwrap()[0].status = CustosKeyStatus::Revoked;
        history.role_keys.get_mut("core").unwrap()[0].not_after_unix = None;
        let message = key_history_message(&history).unwrap();
        history.signature = Some(BASE64.encode(install.sign(&message).as_ref()));
        fs::write(&path, serde_json::to_vec(&history).unwrap()).unwrap();
        assert!(
            role_public_key(
                &guard,
                CustosIntentRole::Core,
                &action_install_key_id(&old_public),
                "install-test",
                now,
            )
            .is_err()
        );
        assert_eq!(
            role_public_key(
                &guard,
                CustosIntentRole::Core,
                &action_install_key_id(&new_public),
                "install-test",
                now,
            )
            .unwrap(),
            new_public
        );

        let marker = vp_protocol::custos::CustosAdvancedMarker {
            schema: vp_protocol::custos::ADVANCED_MARKER_SCHEMA.into(),
            install_id: "install-test".into(),
            build_hash: "build".into(),
            charter_hash: "charter".into(),
            root_key_id: action_install_key_id(&install_public),
            created_at: "2026-12-05T00:00:00Z".into(),
            tier: Some("advanced".into()),
            epoch: Some(1),
            installed_at_unix: Some(now),
            key_history_generation: 2,
            signature: None,
        };
        assert!(verify_history_generation(&guard, &marker).is_err());
        let mut current = marker.clone();
        current.key_history_generation = 1;
        assert!(verify_history_generation(&guard, &current).is_ok());
        current.key_history_generation = 0;
        assert!(
            verify_history_generation(&guard, &current).is_err(),
            "history initialized means a zero marker generation is a rollback/tamper"
        );

        history.signature = Some(BASE64.encode([0u8; 64]));
        fs::write(&path, serde_json::to_vec(&history).unwrap()).unwrap();
        assert!(
            role_public_key(
                &guard,
                CustosIntentRole::Core,
                &action_install_key_id(&new_public),
                "install-test",
                now,
            )
            .is_err()
        );
    }

    #[test]
    fn attestation_epoch_is_exact_for_current_and_bounded_for_historical_keys() {
        assert!(validate_attestation_epoch(Some(7), 7, true).is_ok());
        assert!(validate_attestation_epoch(Some(8), 7, true).is_err());
        assert!(validate_attestation_epoch(None, 7, true).is_err());
        assert!(validate_attestation_epoch(Some(8), 7, false).is_ok());
        assert!(validate_attestation_epoch(Some(8), 8, false).is_ok());
        assert!(validate_attestation_epoch(Some(8), 9, false).is_err());
        assert!(validate_attestation_epoch(None, 7, false).is_err());
    }

    #[test]
    fn attestation_public_key_resolves_active_and_in_grace_history_entries() {
        use ring::signature::{Ed25519KeyPair, KeyPair as _};
        use vp_protocol::custos::{
            CustosKeyHistory, CustosKeyRecord, CustosKeyStatus, KEY_HISTORY_RELATIVE,
            KEY_HISTORY_SCHEMA, key_history_message,
        };

        let temp = tempfile::TempDir::new().unwrap();
        let public = temp.path().join("public");
        let keys = public.join("keys");
        fs::create_dir_all(&keys).unwrap();
        let current = Ed25519KeyPair::from_seed_unchecked(&[31u8; 32]).unwrap();
        let current_public: [u8; 32] = current.public_key().as_ref().try_into().unwrap();
        let old = [32u8; 32];
        let revoked = [33u8; 32];
        fs::write(keys.join("install.pub"), current_public).unwrap();
        let now = 1_800_000_000i64;
        let record = |key: &[u8; 32], status, until| CustosKeyRecord {
            key_id: action_install_key_id(key),
            public_key: BASE64.encode(key),
            status,
            not_after_unix: until,
        };
        let mut role_keys = std::collections::BTreeMap::new();
        for (role, key) in [
            ("core", &[41u8; 32]),
            ("warden", &[42u8; 32]),
            ("anchor", &[43u8; 32]),
            ("sentinel", &[44u8; 32]),
        ] {
            role_keys.insert(
                role.to_string(),
                vec![record(key, CustosKeyStatus::Active, None)],
            );
        }
        let mut history = CustosKeyHistory {
            schema: KEY_HISTORY_SCHEMA.into(),
            install_id: "install-test".into(),
            generation: 2,
            updated_at_unix: now,
            install_keys: vec![
                record(&current_public, CustosKeyStatus::Active, None::<i64>),
                record(&old, CustosKeyStatus::Retired, Some(now + 60)),
                record(&revoked, CustosKeyStatus::Revoked, None),
            ],
            role_keys,
            key_id: action_install_key_id(&current_public),
            signature: None,
        };
        let message = key_history_message(&history).unwrap();
        history.signature = Some(BASE64.encode(current.sign(&message).as_ref()));
        let path = keys.join(KEY_HISTORY_RELATIVE);
        fs::write(&path, serde_json::to_vec(&history).unwrap()).unwrap();
        let guard = CustosGuard::at(public.join("advanced.json"), false);

        assert_eq!(
            attestation_public_key(
                &guard,
                &action_install_key_id(&current_public),
                "install-test",
                now,
            )
            .unwrap(),
            current_public
        );
        assert_eq!(
            attestation_public_key(&guard, &action_install_key_id(&old), "install-test", now)
                .unwrap(),
            old
        );
        assert!(
            attestation_public_key(
                &guard,
                &action_install_key_id(&old),
                "install-test",
                now + 61,
            )
            .is_err()
        );
        assert!(
            attestation_public_key(
                &guard,
                &action_install_key_id(&revoked),
                "install-test",
                now,
            )
            .is_err()
        );
        history.install_id = "other-install".into();
        let message = key_history_message(&history).unwrap();
        history.signature = Some(BASE64.encode(current.sign(&message).as_ref()));
        fs::write(&path, serde_json::to_vec(&history).unwrap()).unwrap();
        assert!(
            attestation_public_key(&guard, &action_install_key_id(&old), "install-test", now)
                .is_err()
        );
        assert_eq!(
            attestation_public_key(
                &guard,
                &action_install_key_id(&current_public),
                "install-test",
                now,
            )
            .unwrap(),
            current_public
        );
    }
}
