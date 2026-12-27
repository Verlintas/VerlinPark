use super::*;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_policy_is_observer_safe_and_bounded() {
        let policy = ProjectCustosPolicy::default();
        assert!(!policy.high_value);
        assert!(!policy.observer_unattended_ack);
        assert_eq!(policy.large_plan_threshold, 25);
        assert!(policy.validate().is_ok());
        assert!(!policy.is_large_plan(25));
        assert!(policy.is_large_plan(26));
        assert!(
            ProjectCustosPolicy {
                large_plan_threshold: 0,
                ..ProjectCustosPolicy::default()
            }
            .validate()
            .is_err()
        );
    }

    #[test]
    fn advanced_marker_requires_all_public_fields() {
        let marker = CustosAdvancedMarker {
            schema: ADVANCED_MARKER_SCHEMA.into(),
            install_id: "install".into(),
            build_hash: "build".into(),
            charter_hash: "charter".into(),
            root_key_id: "key".into(),
            created_at: "2026-11-29T00:00:00Z".into(),
            tier: Some("advanced".into()),
            epoch: Some(1),
            installed_at_unix: Some(1_764_460_800),
            key_history_generation: 0,
            signature: None,
        };
        assert!(marker.is_compatible());
        let mut broken = marker;
        broken.charter_hash.clear();
        assert!(!broken.is_compatible());
    }

    #[test]
    fn advanced_allows_all_risk_reasons() {
        for reason in [
            CustosGateReason::Unattended,
            CustosGateReason::SchedulerAutoDispatch,
            CustosGateReason::LargePlan,
            CustosGateReason::HighValueProject,
        ] {
            let gate = evaluate(
                CustosTier::Advanced,
                &ProjectCustosPolicy::default(),
                reason,
            );
            assert!(gate.allowed(), "{reason:?}: {gate:?}");
        }
    }

    #[test]
    fn observer_requires_advanced_for_high_value_even_with_ack() {
        let policy = ProjectCustosPolicy {
            high_value: true,
            observer_unattended_ack: true,
            ..ProjectCustosPolicy::default()
        };
        let gate = evaluate(
            CustosTier::Observer,
            &policy,
            CustosGateReason::HighValueProject,
        );
        assert_eq!(gate.decision, CustosGateDecision::RequireAdvanced);
        assert_eq!(gate_code(gate.decision), Some(CUSTOS_ADVANCED_REQUIRED));
        assert!(!gate.allowed());
    }

    #[test]
    fn observer_requires_ack_for_risky_work_then_allows_it() {
        for reason in [
            CustosGateReason::Unattended,
            CustosGateReason::SchedulerAutoDispatch,
            CustosGateReason::LargePlan,
        ] {
            let gate = evaluate(
                CustosTier::Observer,
                &ProjectCustosPolicy::default(),
                reason,
            );
            assert_eq!(
                gate.decision,
                CustosGateDecision::RequireObserverAcknowledgement,
                "{reason:?}"
            );
            assert_eq!(gate_code(gate.decision), Some(CUSTOS_OBSERVER_ACK_REQUIRED));
            assert!(!gate.allowed());
        }

        let acknowledged = ProjectCustosPolicy {
            observer_unattended_ack: true,
            ..ProjectCustosPolicy::default()
        };
        for reason in [
            CustosGateReason::Unattended,
            CustosGateReason::SchedulerAutoDispatch,
            CustosGateReason::LargePlan,
        ] {
            let gate = evaluate(CustosTier::Observer, &acknowledged, reason);
            assert!(gate.allowed(), "{reason:?}: {gate:?}");
        }
    }

    #[test]
    fn plan_threshold_is_strictly_greater_than() {
        let policy = ProjectCustosPolicy::default(); // threshold 25
        assert!(evaluate_plan(CustosTier::Observer, &policy, 25).is_none());
        let gate = evaluate_plan(CustosTier::Observer, &policy, 26).unwrap();
        assert_eq!(
            gate.decision,
            CustosGateDecision::RequireObserverAcknowledgement
        );
    }

    #[test]
    fn reason_applicability_comes_from_the_project_policy() {
        let policy = ProjectCustosPolicy::default();
        assert!(!gate_applies(
            &policy,
            CustosGateReason::HighValueProject,
            1
        ));
        assert!(!gate_applies(&policy, CustosGateReason::LargePlan, 25));
        assert!(gate_applies(&policy, CustosGateReason::LargePlan, 26));
        assert!(gate_applies(
            &policy,
            CustosGateReason::SchedulerAutoDispatch,
            1
        ));
        let high_value = ProjectCustosPolicy {
            high_value: true,
            ..ProjectCustosPolicy::default()
        };
        assert!(gate_applies(
            &high_value,
            CustosGateReason::HighValueProject,
            1
        ));
    }

    #[test]
    fn gate_matrix_is_fixed_and_bounded_and_non_applicable_rows_allow() {
        let policy = ProjectCustosPolicy::default();
        let matrix = gate_matrix(CustosTier::Observer, &policy);
        assert_eq!(matrix.len(), 4);
        assert_eq!(matrix[0].reason, "unattended");
        assert!(matrix[0].applies);
        // Default project is not high-value: explicit allow, no false block.
        assert!(!matrix[3].applies);
        assert_eq!(matrix[3].decision, "allow");
        assert!(matrix[3].code.is_none());

        // A small plan is not a false LargePlan block.
        let small = gate_matrix_for_task_count(CustosTier::Observer, &policy, 5);
        assert!(!small[2].applies);
        assert_eq!(small[2].decision, "allow");
        assert!(small[2].code.is_none());

        // A high-value project still reports the real Advanced requirement.
        let high_value = ProjectCustosPolicy {
            high_value: true,
            ..policy
        };
        let matrix = gate_matrix(CustosTier::Observer, &high_value);
        assert!(matrix[3].applies);
        assert_eq!(matrix[3].decision, "require_advanced");
        assert_eq!(matrix[3].code.as_deref(), Some(CUSTOS_ADVANCED_REQUIRED));
    }

    #[test]
    fn marker_metadata_rejects_owner_mode_and_oversize() {
        assert!(advanced_marker_metadata_valid(
            true, false, 100, 0, 0o644, true
        ));
        assert!(!advanced_marker_metadata_valid(
            true, false, 100, 501, 0o644, true
        ));
        // Injected owner is ignored only when root ownership is not required.
        assert!(advanced_marker_metadata_valid(
            true, false, 100, 501, 0o644, false
        ));
        assert!(!advanced_marker_metadata_valid(
            true, false, 100, 0, 0o666, true
        ));
        assert!(!advanced_marker_metadata_valid(
            true, false, 100, 0, 0o664, false
        ));
        assert!(!advanced_marker_metadata_valid(
            false, false, 100, 0, 0o644, true
        ));
        assert!(!advanced_marker_metadata_valid(
            true, true, 100, 0, 0o644, true
        ));
        assert!(!advanced_marker_metadata_valid(
            true,
            false,
            MAX_ADVANCED_MARKER_BYTES + 1,
            0,
            0o644,
            true
        ));
    }

    fn test_marker() -> CustosAdvancedMarker {
        CustosAdvancedMarker {
            schema: ADVANCED_MARKER_SCHEMA.into(),
            install_id: "install".into(),
            build_hash: "build".into(),
            charter_hash: "charter".into(),
            root_key_id: "key".into(),
            created_at: "2026-11-29T00:00:00Z".into(),
            tier: Some("advanced".into()),
            epoch: Some(1),
            installed_at_unix: Some(1_764_460_800),
            key_history_generation: 0,
            signature: None,
        }
    }

    fn temp_marker_path() -> std::path::PathBuf {
        std::env::temp_dir().join(format!("vp-protocol-custos-{}", uuid::Uuid::new_v4()))
    }

    #[test]
    fn marker_reader_accepts_a_valid_regular_file() {
        let dir = temp_marker_path();
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("advanced.json");
        std::fs::write(&path, serde_json::to_vec(&test_marker()).unwrap()).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        }
        assert_eq!(detect_tier_at(&path, false), CustosTier::Advanced);
        assert!(read_advanced_marker(&path, false).is_some());
        // A non-root-owned file is not Advanced in production mode.
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let uid = std::fs::metadata(&path).unwrap().uid();
            if uid != 0 {
                assert_eq!(detect_tier_at(&path, true), CustosTier::Observer);
            }
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn signed_test_marker() -> (CustosAdvancedMarker, [u8; 32]) {
        use ring::signature::{Ed25519KeyPair, KeyPair as _};
        let pair = Ed25519KeyPair::from_seed_unchecked(&[3u8; 32]).unwrap();
        let key: [u8; 32] = pair.public_key().as_ref().try_into().unwrap();
        let mut marker = test_marker();
        marker.root_key_id = action_install_key_id(&key);
        let message = advanced_marker_message(&marker).unwrap();
        marker.signature = Some(BASE64.encode(pair.sign(&message).as_ref()));
        (marker, key)
    }

    #[test]
    fn key_history_signature_covers_status_and_grace() {
        use ring::signature::{Ed25519KeyPair, KeyPair as _};
        let pair = Ed25519KeyPair::from_seed_unchecked(&[7u8; 32]).unwrap();
        let public: [u8; 32] = pair.public_key().as_ref().try_into().unwrap();
        let role_public = [8u8; 32];
        let new_role_public = [9u8; 32];
        let record = |key: &[u8; 32], status, not_after_unix| CustosKeyRecord {
            key_id: action_install_key_id(key),
            public_key: BASE64.encode(key),
            status,
            not_after_unix,
        };
        let mut role_keys = std::collections::BTreeMap::new();
        role_keys.insert(
            "core".to_string(),
            vec![
                record(&role_public, CustosKeyStatus::Retired, Some(1_800_000_060)),
                record(&new_role_public, CustosKeyStatus::Active, None),
            ],
        );
        for (role, key) in [
            ("warden", &[10u8; 32]),
            ("anchor", &[11u8; 32]),
            ("sentinel", &[12u8; 32]),
        ] {
            role_keys.insert(
                role.to_string(),
                vec![record(key, CustosKeyStatus::Active, None)],
            );
        }
        let mut history = CustosKeyHistory {
            schema: KEY_HISTORY_SCHEMA.into(),
            install_id: "install".into(),
            generation: 1,
            updated_at_unix: 1_800_000_000,
            install_keys: vec![record(&public, CustosKeyStatus::Active, None)],
            role_keys,
            key_id: action_install_key_id(&public),
            signature: None,
        };
        let message = key_history_message(&history).unwrap();
        history.signature = Some(BASE64.encode(pair.sign(&message).as_ref()));
        assert!(key_history_signature_valid(&history, &public));
        assert_eq!(
            history.role_public_key("core", &action_install_key_id(&role_public), 1_800_000_000),
            Some(role_public)
        );
        assert!(
            history
                .role_public_key("core", &action_install_key_id(&role_public), 1_800_000_061)
                .is_none()
        );
        assert_eq!(
            history.role_public_key(
                "core",
                &action_install_key_id(&new_role_public),
                1_800_000_061
            ),
            Some(new_role_public)
        );
        let mut tampered = history.clone();
        tampered.generation = 2;
        assert!(!key_history_signature_valid(&tampered, &public));

        let mut wrong_signer = history.clone();
        wrong_signer.key_id = action_install_key_id(&new_role_public);
        assert!(!key_history_signature_valid(&wrong_signer, &public));

        let mut duplicate = history.clone();
        duplicate.install_keys.push(record(
            &public,
            CustosKeyStatus::Retired,
            Some(1_800_000_060),
        ));
        assert!(!duplicate.is_compatible());

        let mut expired_active = history.clone();
        expired_active.role_keys.get_mut("warden").unwrap()[0].not_after_unix = Some(1_800_000_060);
        assert!(!expired_active.is_compatible());

        let mut no_active = history.clone();
        no_active.role_keys.get_mut("anchor").unwrap()[0].status = CustosKeyStatus::Retired;
        no_active.role_keys.get_mut("anchor").unwrap()[0].not_after_unix = Some(1_800_000_060);
        assert!(!no_active.is_compatible());

        let mut cross_role = history.clone();
        let core_active = cross_role.role_keys["core"][1].clone();
        cross_role.role_keys.get_mut("warden").unwrap()[0] = core_active;
        assert!(!cross_role.is_compatible());
    }

    #[test]
    fn intent_payload_is_domain_separated_and_role_names_are_lowercase() {
        let payload = CustosIntentPayload {
            version: 1,
            intent_id: "11".repeat(16),
            action_id: CUSTOS_ACTION_RPR_01.into(),
            epoch: 7,
            issued_at_unix: 1_800_000_000,
            expires_at_unix: 1_800_000_060,
            target_hash: "22".repeat(32),
            nonce: "nonce".into(),
        };
        let message = payload.signing_message().unwrap();
        assert!(message.starts_with(CUSTOS_INTENT_DOMAIN));
        let intent = CustosSignedIntent {
            schema: CUSTOS_INTENT_SCHEMA.into(),
            payload: payload.clone(),
            signatures: vec![CustosRoleSignature {
                role: CustosIntentRole::Core,
                key_id: "ed25519:key".into(),
                signature: "c2ln".into(),
            }],
        };
        let value = serde_json::to_value(&intent).unwrap();
        assert_eq!(value["signatures"][0]["role"], "core");
        let hash = custos_intent_hash(&intent).unwrap();
        assert_eq!(hash.len(), 64);
        let mut changed = intent;
        changed.payload.nonce = "other".into();
        assert_ne!(hash, custos_intent_hash(&changed).unwrap());
    }

    #[test]
    fn verified_marker_requires_the_sibling_install_key_signature() {
        let dir = temp_marker_path();
        std::fs::create_dir_all(dir.join("keys")).unwrap();
        let path = dir.join("advanced.json");
        let (marker, key) = signed_test_marker();
        std::fs::write(&path, serde_json::to_vec(&marker).unwrap()).unwrap();
        std::fs::write(dir.join("keys/install.pub"), key).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for file in [&path, &dir.join("keys/install.pub")] {
                std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o644)).unwrap();
            }
        }
        assert_eq!(detect_verified_tier_at(&path, false), CustosTier::Advanced);
        assert!(read_verified_advanced_marker(&path, false).is_some());
        assert!(advanced_marker_signature_valid(&marker, &key));

        let mut tampered = marker.clone();
        tampered.install_id = "other-install".into();
        assert!(!advanced_marker_signature_valid(&tampered, &key));
        std::fs::write(&path, serde_json::to_vec(&tampered).unwrap()).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        }
        assert_eq!(detect_verified_tier_at(&path, false), CustosTier::Observer);

        std::fs::write(&path, serde_json::to_vec(&marker).unwrap()).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        }
        let mut unsigned = marker.clone();
        unsigned.signature = None;
        std::fs::write(&path, serde_json::to_vec(&unsigned).unwrap()).unwrap();
        assert_eq!(detect_verified_tier_at(&path, false), CustosTier::Observer);

        std::fs::remove_file(dir.join("keys/install.pub")).unwrap();
        std::fs::write(&path, serde_json::to_vec(&marker).unwrap()).unwrap();
        assert_eq!(detect_verified_tier_at(&path, false), CustosTier::Observer);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn marker_reader_rejects_symlink_malformed_and_writable_files() {
        let dir = temp_marker_path();
        std::fs::create_dir_all(&dir).unwrap();
        let target = dir.join("target.json");
        std::fs::write(&target, serde_json::to_vec(&test_marker()).unwrap()).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o644)).unwrap();
        }
        let symlink = dir.join("advanced.json");
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&target, &symlink).unwrap();
            assert!(read_advanced_marker(&symlink, false).is_none());
            std::fs::remove_file(&symlink).unwrap();
        }

        std::fs::write(&symlink, b"{not-json").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&symlink, std::fs::Permissions::from_mode(0o644)).unwrap();
        }
        assert!(read_advanced_marker(&symlink, false).is_none());

        std::fs::write(&symlink, serde_json::to_vec(&test_marker()).unwrap()).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&symlink, std::fs::Permissions::from_mode(0o666)).unwrap();
        }
        assert!(read_advanced_marker(&symlink, false).is_none());

        // A syntactically valid marker over the size cap is still refused.
        let mut oversized = serde_json::to_vec(&test_marker()).unwrap();
        oversized.resize(MAX_ADVANCED_MARKER_BYTES as usize + 1, b' ');
        std::fs::write(&symlink, oversized).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&symlink, std::fs::Permissions::from_mode(0o644)).unwrap();
        }
        assert!(read_advanced_marker(&symlink, false).is_none());

        std::fs::remove_file(&symlink).unwrap();
        std::fs::create_dir(&symlink).unwrap();
        assert!(read_advanced_marker(&symlink, false).is_none());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn lease_target() -> RuntimeLeaseTarget {
        RuntimeLeaseTarget {
            lease_id: "session:s1".into(),
            session_id: "s1".into(),
            daemon_id: "instance-a:4242".into(),
            generation: 3,
        }
    }

    fn session_target() -> SessionTarget {
        SessionTarget {
            session_id: "s1".into(),
            expected_status: Some("running".into()),
        }
    }

    #[test]
    fn runtime_lease_serialization_and_hash_are_unchanged() {
        let target = lease_target();
        let canonical = String::from_utf8(target.canonical_json().unwrap()).unwrap();
        assert_eq!(
            canonical,
            r#"{"daemon_id":"instance-a:4242","generation":3,"lease_id":"session:s1","session_id":"s1"}"#
        );
        let wrapped = CustosActionTarget::RuntimeLease(target.clone());
        let wrapped_json = String::from_utf8(wrapped.canonical_json().unwrap()).unwrap();
        assert_eq!(wrapped_json, canonical);
        assert_eq!(
            wrapped
                .target_hash_for_action(CUSTOS_ACTION_RPR_01)
                .unwrap(),
            target.target_hash().unwrap()
        );
        let parsed: CustosActionTarget = serde_json::from_str(&canonical).unwrap();
        assert_eq!(parsed, wrapped);
        // A tagged lease target is accepted but still normalizes to the bare
        // legacy shape, so its target hash is identical.
        let tagged = format!(r#"{{"kind":"runtime_lease",{}"#, &canonical[1..]);
        let parsed: CustosActionTarget = serde_json::from_str(&tagged).unwrap();
        assert_eq!(parsed, wrapped);
        assert_eq!(
            parsed.target_hash_for_action(CUSTOS_ACTION_RPR_01).unwrap(),
            target.target_hash().unwrap()
        );
    }

    #[test]
    fn session_target_is_tagged_bounded_and_action_bound() {
        let target = session_target();
        let value = serde_json::to_value(CustosActionTarget::Session(target.clone())).unwrap();
        assert_eq!(
            value,
            serde_json::json!({
                "kind": "session",
                "session_id": "s1",
                "expected_status": "running",
            })
        );
        let parsed: CustosActionTarget = serde_json::from_value(value).unwrap();
        assert_eq!(parsed, CustosActionTarget::Session(target.clone()));
        assert!(parsed.matches_action(CUSTOS_ACTION_CTN_01));
        assert!(parsed.matches_action(CUSTOS_ACTION_CTN_02));
        assert!(parsed.matches_action(CUSTOS_ACTION_RPR_04));
        assert!(parsed.matches_action(CUSTOS_ACTION_RPR_06));
        assert!(!parsed.matches_action(CUSTOS_ACTION_RPR_01));
        assert!(!parsed.matches_action(CUSTOS_ACTION_RPR_02));
        assert!(!parsed.matches_action(CUSTOS_ACTION_RPR_07));
        assert_eq!(parsed.session_id(), "s1");
        let pause_hash = parsed.target_hash_for_action(CUSTOS_ACTION_CTN_01).unwrap();
        let preempt_hash = parsed.target_hash_for_action(CUSTOS_ACTION_CTN_02).unwrap();
        assert_eq!(pause_hash.len(), 64);
        assert_ne!(pause_hash, preempt_hash);
        assert_ne!(
            pause_hash,
            CustosActionTarget::RuntimeLease(lease_target())
                .target_hash_for_action(CUSTOS_ACTION_CTN_01)
                .unwrap()
        );

        let mut changed = target.clone();
        changed.expected_status = None;
        assert_ne!(
            pause_hash,
            CustosActionTarget::Session(changed)
                .target_hash_for_action(CUSTOS_ACTION_CTN_01)
                .unwrap()
        );

        let mut unknown =
            serde_json::to_value(CustosActionTarget::Session(target.clone())).unwrap();
        unknown
            .as_object_mut()
            .unwrap()
            .insert("extra".into(), Value::Bool(true));
        assert!(serde_json::from_value::<CustosActionTarget>(unknown).is_err());

        let mut invalid = target;
        invalid.expected_status = Some("running\nother".into());
        assert!(invalid.validate().is_err());
    }

    fn plan_task_target() -> PlanTaskClaimTarget {
        PlanTaskClaimTarget {
            session_id: "s1".into(),
            plan_seq: 2,
            task_id: "T1".into(),
            status: "running".into(),
            attempts: 1,
            started_at: Some("2026-11-30T00:00:00Z".into()),
        }
    }

    #[test]
    fn plan_task_target_is_tagged_bounded_and_action_bound() {
        let target = plan_task_target();
        let wrapped = CustosActionTarget::PlanTask(target.clone());
        let value = serde_json::to_value(&wrapped).unwrap();
        assert_eq!(value["kind"], "plan_task_claim");
        assert_eq!(value["plan_seq"], 2);
        assert_eq!(value["attempts"], 1);
        let parsed: CustosActionTarget = serde_json::from_value(value).unwrap();
        assert_eq!(parsed, wrapped);
        assert!(parsed.matches_action(CUSTOS_ACTION_RPR_02));
        assert!(!parsed.matches_action(CUSTOS_ACTION_RPR_01));
        assert!(!parsed.matches_action(CUSTOS_ACTION_CTN_01));
        let hash = parsed.target_hash_for_action(CUSTOS_ACTION_RPR_02).unwrap();
        assert_eq!(hash.len(), 64);
        assert_ne!(
            hash,
            parsed.target_hash_for_action(CUSTOS_ACTION_RPR_04).unwrap()
        );
        assert_ne!(
            hash,
            CustosActionTarget::Session(session_target())
                .target_hash_for_action(CUSTOS_ACTION_RPR_02)
                .unwrap()
        );

        let mut changed = target.clone();
        changed.attempts = 2;
        assert_ne!(
            hash,
            changed
                .target_hash_for_action(CUSTOS_ACTION_RPR_02)
                .unwrap()
        );
        let mut invalid = target;
        invalid.status = "pending".into();
        assert!(invalid.validate().is_err());
    }

    fn process_target() -> SupervisedProcessTarget {
        SupervisedProcessTarget {
            session_id: "s1".into(),
            process_id: "proc-1".into(),
            state: "lost".into(),
            command_hash: "33".repeat(32),
        }
    }

    #[test]
    fn process_target_is_tagged_bounded_and_action_bound() {
        let target = process_target();
        let wrapped = CustosActionTarget::Process(target.clone());
        let value = serde_json::to_value(&wrapped).unwrap();
        assert_eq!(value["kind"], "supervised_process");
        let parsed: CustosActionTarget = serde_json::from_value(value).unwrap();
        assert_eq!(parsed, wrapped);
        assert!(parsed.matches_action(CUSTOS_ACTION_RPR_07));
        assert!(parsed.matches_action(CUSTOS_ACTION_CTN_03));
        assert!(!parsed.matches_action(CUSTOS_ACTION_RPR_06));
        assert!(!parsed.matches_action(CUSTOS_ACTION_CTN_01));
        let hash = parsed.target_hash_for_action(CUSTOS_ACTION_RPR_07).unwrap();
        assert_eq!(hash.len(), 64);
        assert_ne!(
            hash,
            parsed.target_hash_for_action(CUSTOS_ACTION_RPR_06).unwrap()
        );
        let mut changed = target.clone();
        changed.command_hash = "44".repeat(32);
        assert_ne!(
            hash,
            changed
                .target_hash_for_action(CUSTOS_ACTION_RPR_07)
                .unwrap()
        );
        let mut invalid = target;
        invalid.state = "sleeping".into();
        assert!(invalid.validate().is_err());
    }

    #[test]
    fn run_and_task_retry_targets_are_tagged_bounded_and_action_bound() {
        let run = CustosActionTarget::SessionRun(SessionRunTarget {
            session_id: "s1".into(),
            run_id: "run-1".into(),
            status: "interrupted".into(),
            attempt: 1,
        });
        let value = serde_json::to_value(&run).unwrap();
        assert_eq!(value["kind"], "session_run");
        let parsed: CustosActionTarget = serde_json::from_value(value).unwrap();
        assert_eq!(parsed, run);
        assert!(parsed.matches_action(CUSTOS_ACTION_RPR_03));
        assert!(!parsed.matches_action(CUSTOS_ACTION_RPR_05));
        assert_eq!(
            parsed
                .target_hash_for_action(CUSTOS_ACTION_RPR_03)
                .unwrap()
                .len(),
            64
        );

        let task = CustosActionTarget::PlanTaskRetry(PlanTaskRetryTarget {
            session_id: "s1".into(),
            plan_seq: 1,
            task_id: "T1".into(),
            status: "failed".into(),
            attempts: 1,
        });
        let value = serde_json::to_value(&task).unwrap();
        assert_eq!(value["kind"], "plan_task_retry");
        let parsed: CustosActionTarget = serde_json::from_value(value).unwrap();
        assert_eq!(parsed, task);
        assert!(parsed.matches_action(CUSTOS_ACTION_RPR_05));
        assert!(!parsed.matches_action(CUSTOS_ACTION_RPR_03));

        let mut invalid = PlanTaskRetryTarget {
            session_id: "s1".into(),
            plan_seq: 1,
            task_id: "T1".into(),
            status: "completed".into(),
            attempts: 1,
        };
        assert!(invalid.validate().is_err());
        invalid.status = "interrupted".into();
        assert!(invalid.validate().is_ok());
    }

    #[test]
    fn gui_lease_target_is_tagged_bounded_and_action_bound() {
        let target = CustosActionTarget::GuiLease(GuiLeaseTarget {
            lease_id: "gui-1".into(),
            generation: 3,
            surface: "gui".into(),
            session_id: "s1".into(),
            expires_at: "2026-12-01T00:00:00Z".into(),
        });
        let value = serde_json::to_value(&target).unwrap();
        assert_eq!(value["kind"], "gui_lease");
        let parsed: CustosActionTarget = serde_json::from_value(value).unwrap();
        assert_eq!(parsed, target);
        assert!(parsed.matches_action(CUSTOS_ACTION_CTN_07));
        assert!(!parsed.matches_action(CUSTOS_ACTION_CTN_03));
        let mut invalid = GuiLeaseTarget {
            lease_id: "gui-1".into(),
            generation: 0,
            surface: "gui".into(),
            session_id: "s1".into(),
            expires_at: "2026-12-01T00:00:00Z".into(),
        };
        assert!(invalid.validate().is_err());
        invalid.generation = 1;
        invalid.surface = "screen".into();
        assert!(invalid.validate().is_err());
    }

    #[test]
    fn worktree_and_merge_entry_targets_are_tagged_and_action_bound() {
        let worktree = CustosActionTarget::Worktree(WorktreeQuarantineTarget {
            session_id: "s1".into(),
            branch: "verlinpark/sessions/s1".into(),
        });
        let value = serde_json::to_value(&worktree).unwrap();
        assert_eq!(value["kind"], "worktree");
        let parsed: CustosActionTarget = serde_json::from_value(value).unwrap();
        assert_eq!(parsed, worktree);
        assert!(parsed.matches_action(CUSTOS_ACTION_CTN_04));
        assert!(!parsed.matches_action(CUSTOS_ACTION_CTN_05));

        let entry = CustosActionTarget::MergeEntry(MergeEntryQuarantineTarget {
            session_id: "s1".into(),
            entry_id: "entry-1".into(),
        });
        let value = serde_json::to_value(&entry).unwrap();
        assert_eq!(value["kind"], "merge_entry");
        let parsed: CustosActionTarget = serde_json::from_value(value).unwrap();
        assert_eq!(parsed, entry);
        assert!(parsed.matches_action(CUSTOS_ACTION_CTN_05));
        assert!(!parsed.matches_action(CUSTOS_ACTION_CTN_04));
        assert_ne!(
            parsed.target_hash_for_action(CUSTOS_ACTION_CTN_05).unwrap(),
            worktree
                .target_hash_for_action(CUSTOS_ACTION_CTN_04)
                .unwrap()
        );
    }

    #[test]
    fn project_dispatch_target_is_tagged_and_action_bound() {
        let target = CustosActionTarget::ProjectDispatch(ProjectDispatchTarget {
            project_id: "p1".into(),
        });
        let value = serde_json::to_value(&target).unwrap();
        assert_eq!(value["kind"], "project_dispatch");
        let parsed: CustosActionTarget = serde_json::from_value(value).unwrap();
        assert_eq!(parsed, target);
        assert!(parsed.matches_action(CUSTOS_ACTION_CTN_06));
        assert!(!parsed.matches_action(CUSTOS_ACTION_CTN_04));
        assert_eq!(parsed.session_id(), "");
        assert_eq!(
            parsed
                .target_hash_for_action(CUSTOS_ACTION_CTN_06)
                .unwrap()
                .len(),
            64
        );
    }

    #[test]
    fn daemon_target_is_tagged_and_accepts_rec_03_and_rec_04() {
        let target = CustosActionTarget::Daemon(DaemonTarget {});
        let value = serde_json::to_value(&target).unwrap();
        assert_eq!(value["kind"], "daemon");
        let parsed: CustosActionTarget = serde_json::from_value(value).unwrap();
        assert_eq!(parsed, target);
        assert!(parsed.matches_action(CUSTOS_ACTION_REC_03));
        assert!(parsed.matches_action(CUSTOS_ACTION_REC_04));
        assert!(!parsed.matches_action(CUSTOS_ACTION_CTN_06));
        assert_eq!(parsed.session_id(), "");
        assert_eq!(
            parsed
                .target_hash_for_action(CUSTOS_ACTION_REC_03)
                .unwrap()
                .len(),
            64
        );
        assert_ne!(
            parsed.target_hash_for_action(CUSTOS_ACTION_REC_03).unwrap(),
            parsed.target_hash_for_action(CUSTOS_ACTION_REC_04).unwrap()
        );
    }

    #[test]
    fn service_target_is_tagged_and_only_accepts_self_04() {
        let target = CustosActionTarget::Service(ServiceTarget {
            service: CustosService::Core,
        });
        let value = serde_json::to_value(&target).unwrap();
        assert_eq!(value["kind"], "service");
        assert_eq!(value["service"], "core");
        let parsed: CustosActionTarget = serde_json::from_value(value).unwrap();
        assert_eq!(parsed, target);
        assert!(parsed.matches_action(CUSTOS_ACTION_SELF_04));
        assert!(!parsed.matches_action(CUSTOS_ACTION_REC_04));
        assert_eq!(parsed.session_id(), "");
        assert_eq!(
            parsed
                .target_hash_for_action(CUSTOS_ACTION_SELF_04)
                .unwrap()
                .len(),
            64
        );
    }

    #[test]
    fn target_hash_is_canonical_action_bound_and_field_sensitive() {
        let target = lease_target();
        let canonical = String::from_utf8(target.canonical_json().unwrap()).unwrap();
        assert_eq!(
            canonical,
            r#"{"daemon_id":"instance-a:4242","generation":3,"lease_id":"session:s1","session_id":"s1"}"#
        );
        let hash = target.target_hash().unwrap();
        assert_eq!(hash.len(), 64);
        assert_eq!(hash, target.target_hash().unwrap());
        assert_ne!(hash, target.target_hash_for_action("SELFTEST-01").unwrap());

        let mut changed = target.clone();
        changed.generation = 4;
        assert_ne!(hash, changed.target_hash().unwrap());
        changed = target.clone();
        changed.daemon_id = "instance-a:4243".into();
        assert_ne!(hash, changed.target_hash().unwrap());
    }

    #[test]
    fn target_validation_rejects_empty_control_and_zero_generation() {
        let mut target = lease_target();
        target.lease_id.clear();
        assert!(target.validate().is_err());
        target = lease_target();
        target.session_id = "s1\nother".into();
        assert!(target.validate().is_err());
        target = lease_target();
        target.generation = 0;
        assert!(target.validate().is_err());
        assert!(lease_target().validate().is_ok());
    }

    #[test]
    fn attestation_signing_message_omits_signature_and_is_key_order_independent() {
        let mut attestation = CustosActionAttestation {
            schema: ACTION_ATTESTATION_SCHEMA.into(),
            install_id: "install".into(),
            action_id: CUSTOS_ACTION_RPR_01.into(),
            intent_id: "11".repeat(16),
            intent_hash: "22".repeat(32),
            target_hash: lease_target().target_hash().unwrap(),
            epoch: 7,
            issued_at_unix: 1_800_000_000,
            expires_at_unix: 1_800_000_060,
            key_id: "ed25519:test".into(),
            signature: None,
        };
        let unsigned = attestation.signing_message().unwrap();
        attestation.signature = Some("c2ln".into());
        assert_eq!(unsigned, attestation.signing_message().unwrap());
        assert!(unsigned.starts_with(ACTION_ATTESTATION_DOMAIN));
        let text = String::from_utf8(unsigned).unwrap();
        assert!(text.contains("\"install_id\":\"install\""));
        assert!(!text.contains("signature"));
    }

    #[test]
    fn install_key_id_uses_the_root_derivation_shape() {
        let key = [9u8; 32];
        let id = action_install_key_id(&key);
        assert!(id.starts_with("ed25519:"));
        assert_eq!(id.len(), "ed25519:".len() + 32);
        assert_ne!(id, action_install_key_id(&[8u8; 32]));
    }

    #[test]
    fn older_receipts_without_target_fields_still_deserialize() {
        let target = lease_target();
        let receipt =
            CustosActionReceipt::new(&target, &target.target_hash().unwrap(), &"11".repeat(16), 1);
        let mut value = serde_json::to_value(receipt).unwrap();
        value.as_object_mut().unwrap().remove("target_kind");
        value.as_object_mut().unwrap().remove("target_ref");
        let parsed: CustosActionReceipt = serde_json::from_value(value).unwrap();
        assert!(parsed.target_kind.is_none());
        assert!(parsed.target_ref.is_none());
    }

    #[test]
    fn receipt_bundle_hash_covers_receipts_and_tombstones() {
        let receipt = CustosActionReceipt::new_scoped(
            "session",
            "session",
            Some("session"),
            CUSTOS_ACTION_CTN_01,
            &"11".repeat(32),
            &"22".repeat(16),
            ACTION_STATUS_REQUESTED,
            "pause_requested",
            1_800_000_000,
        );
        let mut bundle = CustosReceiptBundle {
            schema: RECEIPT_BUNDLE_SCHEMA.into(),
            exported_at_unix: 1_800_000_000,
            receipts: vec![receipt],
            tombstones: vec![CustosReceiptTombstone {
                intent_id: "33".repeat(16),
                erased_at_unix: 1_800_000_001,
                reason: "retention".into(),
                content_sha256: "44".repeat(32),
            }],
            content_sha256: String::new(),
        };
        bundle.content_sha256 = bundle.content_hash().unwrap();
        assert!(bundle.verify_content_hash());
        let mut tampered = bundle.clone();
        tampered.receipts[0].status = ACTION_STATUS_APPLIED.into();
        assert!(!tampered.verify_content_hash());
        let mut duplicate = bundle.clone();
        duplicate.tombstones[0].intent_id = duplicate.receipts[0].intent_id.clone();
        duplicate.content_sha256 = duplicate.content_hash().unwrap();
        assert!(duplicate.verify_content_hash());
    }

    #[test]
    fn apply_params_reject_unknown_fields() {
        let params = CustosActionApplyParams {
            target: CustosActionTarget::RuntimeLease(lease_target()),
            attestation: CustosActionAttestation {
                schema: ACTION_ATTESTATION_SCHEMA.into(),
                install_id: "install".into(),
                action_id: CUSTOS_ACTION_RPR_01.into(),
                intent_id: "11".repeat(16),
                intent_hash: "22".repeat(32),
                target_hash: lease_target().target_hash().unwrap(),
                epoch: 7,
                issued_at_unix: 1_800_000_000,
                expires_at_unix: 1_800_000_060,
                key_id: "ed25519:test".into(),
                signature: None,
            },
            intent: None,
            challenge: None,
            challenge_response: None,
        };
        let mut value = serde_json::to_value(&params).unwrap();
        value
            .as_object_mut()
            .unwrap()
            .insert("method".into(), serde_json::json!("other"));
        assert!(serde_json::from_value::<CustosActionApplyParams>(value).is_err());

        let target = session_target();
        let session = CustosActionApplyParams {
            target: CustosActionTarget::Session(target.clone()),
            attestation: CustosActionAttestation {
                schema: ACTION_ATTESTATION_SCHEMA.into(),
                install_id: "install".into(),
                action_id: CUSTOS_ACTION_CTN_01.into(),
                intent_id: "11".repeat(16),
                intent_hash: "22".repeat(32),
                target_hash: target.target_hash_for_action(CUSTOS_ACTION_CTN_01).unwrap(),
                epoch: 7,
                issued_at_unix: 1_800_000_000,
                expires_at_unix: 1_800_000_060,
                key_id: "ed25519:test".into(),
                signature: None,
            },
            intent: None,
            challenge: None,
            challenge_response: None,
        };
        let value = serde_json::to_value(&session).unwrap();
        let parsed: CustosActionApplyParams = serde_json::from_value(value).unwrap();
        assert_eq!(parsed, session);
    }

    #[test]
    fn challenge_fields_are_optional_and_round_trip() {
        let target = lease_target();
        let params = CustosActionApplyParams {
            target: CustosActionTarget::RuntimeLease(target.clone()),
            attestation: CustosActionAttestation {
                schema: ACTION_ATTESTATION_SCHEMA.into(),
                install_id: "install".into(),
                action_id: CUSTOS_ACTION_RPR_01.into(),
                intent_id: "11".repeat(16),
                intent_hash: "22".repeat(32),
                target_hash: target.target_hash().unwrap(),
                epoch: 7,
                issued_at_unix: 1_800_000_000,
                expires_at_unix: 1_800_000_060,
                key_id: "ed25519:test".into(),
                signature: None,
            },
            intent: None,
            challenge: Some(CustosDaemonChallenge {
                schema: "verlinpark.custos_daemon_challenge/v1".into(),
                nonce: "nonce".into(),
                action_id: CUSTOS_ACTION_RPR_01.into(),
                target_hash: target.target_hash().unwrap(),
                intent_digest: "33".repeat(32),
                expires_at_unix: 1_800_000_060,
                daemon_key_id: "ed25519:daemon".into(),
                signature: "sig".into(),
            }),
            challenge_response: None,
        };
        let value = serde_json::to_value(&params).unwrap();
        let parsed: CustosActionApplyParams = serde_json::from_value(value).unwrap();
        assert_eq!(parsed, params);

        let mut legacy = serde_json::to_value(&params).unwrap();
        let object = legacy.as_object_mut().unwrap();
        object.remove("challenge");
        object.remove("challenge_response");
        let parsed: CustosActionApplyParams = serde_json::from_value(legacy).unwrap();
        assert!(parsed.challenge.is_none());
        assert!(parsed.challenge_response.is_none());
    }
}
