//! Daemon-side CUSTOS L2a scoped-action tests. All state is a temp store; no
//! root install, sudo, `/Library`, or real daemon is used.

mod custos_action_rpc_tests {
    use crate::tests::*;
    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD as BASE64;
    use ring::signature::{Ed25519KeyPair, KeyPair as _};
    use serde_json::{Value, json};
    use std::os::unix::fs::PermissionsExt;
    use tempfile::TempDir;
    use vp_core::custos_guard::CustosGuard;
    use vp_protocol::custos::{
        ACTION_ATTESTATION_SCHEMA, CUSTOS_ACTION_EXPIRED, CUSTOS_ACTION_REPLAYED,
        CUSTOS_ACTION_RPR_01, CUSTOS_ACTION_RPR_02, CUSTOS_ACTION_UNAVAILABLE,
        CUSTOS_ATTESTATION_INVALID, CUSTOS_INTENT_SCHEMA, CUSTOS_SESSION_IMPORTED,
        CUSTOS_TARGET_LIVE, CUSTOS_TARGET_MISMATCH, CUSTOS_TARGET_MISSING,
        CUSTOS_TASK_CLAIM_MISSING, CustosActionApplyParams, CustosActionAttestation,
        CustosActionTarget, CustosIntentPayload, CustosIntentRole, CustosRoleSignature,
        CustosSignedIntent, PlanTaskClaimTarget, RuntimeLeaseTarget, action_install_key_id,
        advanced_marker_message, custos_intent_hash,
    };
    use vp_store::store::RuntimeLease;

    const INSTALL_ID: &str = "install-action-test";
    const EPOCH: u64 = 9;

    fn now_unix() -> i64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| i64::try_from(duration.as_secs()).unwrap_or(i64::MAX))
            .unwrap_or(0)
    }

    struct Fixture {
        _temp: TempDir,
        store: Store,
        state: AppState,
        session_id: String,
        key: Ed25519KeyPair,
        key_bytes: [u8; 32],
        core_key: Ed25519KeyPair,
        warden_key: Ed25519KeyPair,
        marker: std::path::PathBuf,
    }

    impl Fixture {
        fn new() -> Self {
            let temp = TempDir::new().unwrap();
            let data = temp.path().join("data");
            std::fs::create_dir_all(&data).unwrap();
            let store = Store::open(&data).unwrap();
            let project = store
                .add_project(data.to_str().unwrap(), Some("custos action"))
                .unwrap();
            let session = store.create_session(&project.id, "custos action").unwrap();

            let key = Ed25519KeyPair::from_seed_unchecked(&[7u8; 32]).unwrap();
            let mut key_bytes = [0u8; 32];
            key_bytes.copy_from_slice(key.public_key().as_ref());
            let keys = temp.path().join("custos/public/keys");
            std::fs::create_dir_all(&keys).unwrap();
            write_public_key(&keys.join("install.pub"), &key_bytes);
            let core_key = Ed25519KeyPair::from_seed_unchecked(&[21u8; 32]).unwrap();
            let warden_key = Ed25519KeyPair::from_seed_unchecked(&[22u8; 32]).unwrap();
            for (name, pair) in [("core", &core_key), ("warden", &warden_key)] {
                let mut bytes = [0u8; 32];
                bytes.copy_from_slice(pair.public_key().as_ref());
                write_public_key(&keys.join(format!("{name}.pub")), &bytes);
            }
            let marker = temp.path().join("custos/public/advanced.json");
            write_signed_marker(
                &marker,
                INSTALL_ID,
                EPOCH,
                &action_install_key_id(&key_bytes),
                &key,
            );

            let guard = CustosGuard::at(&marker, false);
            let engine = Engine::new(store.clone()).with_custos_guard(guard);
            let state = AppState {
                agent: AgentService::from_env(engine.clone()),
                engine,
                token: Arc::new("test-token".into()),
                data_dir: data,
                started_at: now_rfc3339(),
                started: Instant::now(),
                pid: std::process::id(),
            };
            Self {
                _temp: temp,
                store,
                state,
                session_id: session.id,
                key,
                key_bytes,
                core_key,
                warden_key,
                marker,
            }
        }

        fn expired_lease(&self, lease_key: &str) -> RuntimeLease {
            let owner = format!("foreign-instance:{}", dead_pid());
            self.store
                .acquire_runtime_lease_at(
                    lease_key,
                    &format!("{owner}:nonce"),
                    &owner,
                    "session",
                    Some(&self.session_id),
                    0,
                    time::OffsetDateTime::now_utc() - time::Duration::seconds(120),
                )
                .unwrap()
                .lease
        }

        fn target(&self, lease: &RuntimeLease) -> CustosActionTarget {
            CustosActionTarget::RuntimeLease(RuntimeLeaseTarget {
                lease_id: lease.lease_key.clone(),
                session_id: lease.session_id.clone().unwrap(),
                daemon_id: lease.owner_instance.clone(),
                generation: lease.fencing_token,
            })
        }

        fn attestation(
            &self,
            target: &CustosActionTarget,
            action_id: &str,
            intent_id: &str,
            issued: i64,
            expires: i64,
        ) -> CustosActionAttestation {
            let mut attestation = CustosActionAttestation {
                schema: ACTION_ATTESTATION_SCHEMA.into(),
                install_id: INSTALL_ID.into(),
                action_id: action_id.into(),
                intent_id: intent_id.into(),
                intent_hash: "22".repeat(32),
                target_hash: target.target_hash_for_action(action_id).unwrap(),
                epoch: EPOCH,
                issued_at_unix: issued,
                expires_at_unix: expires,
                key_id: action_install_key_id(&self.key_bytes),
                signature: None,
            };
            let message = attestation.signing_message().unwrap();
            attestation.signature = Some(BASE64.encode(self.key.sign(&message).as_ref()));
            attestation
        }

        fn signed_intent(
            &self,
            target: &CustosActionTarget,
            action_id: &str,
            intent_id: &str,
            issued: i64,
            expires: i64,
        ) -> CustosSignedIntent {
            let payload = CustosIntentPayload {
                version: 1,
                intent_id: intent_id.into(),
                action_id: action_id.into(),
                epoch: EPOCH,
                issued_at_unix: issued,
                expires_at_unix: expires,
                target_hash: target.target_hash_for_action(action_id).unwrap(),
                nonce: format!("nonce-{intent_id}"),
            };
            let message = payload.signing_message().unwrap();
            let signature = |role, key: &Ed25519KeyPair| {
                let mut bytes = [0u8; 32];
                bytes.copy_from_slice(key.public_key().as_ref());
                CustosRoleSignature {
                    role,
                    key_id: action_install_key_id(&bytes),
                    signature: BASE64.encode(key.sign(&message).as_ref()),
                }
            };
            CustosSignedIntent {
                schema: CUSTOS_INTENT_SCHEMA.into(),
                payload,
                signatures: vec![
                    signature(CustosIntentRole::Core, &self.core_key),
                    signature(CustosIntentRole::Warden, &self.warden_key),
                ],
            }
        }

        fn params_for(
            &self,
            target: &CustosActionTarget,
            action_id: &str,
            intent_id: &str,
        ) -> CustosActionApplyParams {
            let intent = self.signed_intent(
                target,
                action_id,
                intent_id,
                now_unix() - 1,
                now_unix() + 60,
            );
            let mut attestation = self.attestation(
                target,
                action_id,
                intent_id,
                now_unix() - 1,
                now_unix() + 60,
            );
            attestation.intent_hash = custos_intent_hash(&intent).unwrap();
            let message = attestation.signing_message().unwrap();
            attestation.signature = Some(BASE64.encode(self.key.sign(&message).as_ref()));
            CustosActionApplyParams {
                target: target.clone(),
                attestation,
                intent: Some(intent),
                challenge: None,
                challenge_response: None,
            }
        }

        fn params(&self, target: &CustosActionTarget, intent_id: &str) -> CustosActionApplyParams {
            self.params_for(target, CUSTOS_ACTION_RPR_01, intent_id)
        }
    }

    fn dead_pid() -> u32 {
        let mut child = std::process::Command::new("true").spawn().unwrap();
        let pid = child.id();
        child.wait().unwrap();
        pid
    }

    fn write_public_key(path: &std::path::Path, bytes: &[u8]) {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o644)).ok();
        std::fs::write(path, bytes).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o444)).unwrap();
    }

    fn marker_value(
        install_id: &str,
        epoch: u64,
        key_id: &str,
    ) -> vp_protocol::custos::CustosAdvancedMarker {
        vp_protocol::custos::CustosAdvancedMarker {
            schema: vp_protocol::custos::ADVANCED_MARKER_SCHEMA.into(),
            install_id: install_id.into(),
            build_hash: "build".into(),
            charter_hash: "charter".into(),
            root_key_id: key_id.into(),
            created_at: "2026-11-29T00:00:00Z".into(),
            tier: Some("advanced".into()),
            epoch: Some(epoch),
            installed_at_unix: Some(1_764_460_800),
            key_history_generation: 0,
            signature: None,
        }
    }

    fn write_marker(path: &std::path::Path, install_id: &str, epoch: u64, key_id: &str) {
        let marker = marker_value(install_id, epoch, key_id);
        std::fs::write(path, serde_json::to_vec(&marker).unwrap()).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o644)).unwrap();
    }

    fn write_signed_marker(
        path: &std::path::Path,
        install_id: &str,
        epoch: u64,
        key_id: &str,
        key: &Ed25519KeyPair,
    ) {
        let mut marker = marker_value(install_id, epoch, key_id);
        let message = advanced_marker_message(&marker).unwrap();
        marker.signature = Some(BASE64.encode(key.sign(&message).as_ref()));
        std::fs::write(path, serde_json::to_vec(&marker).unwrap()).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o644)).unwrap();
    }

    async fn call(state: &AppState, params: Value) -> Result<Value, vp_protocol::rpc::RpcError> {
        let response = dispatch(
            state,
            vp_protocol::rpc::RpcRequest::new(json!(1), "custos.action.apply", params),
        )
        .await;
        match (response.result, response.error) {
            (Some(result), None) => Ok(result),
            (_, Some(error)) => Err(error),
            _ => panic!("malformed RPC response"),
        }
    }

    fn typed_code(error: &vp_protocol::rpc::RpcError) -> &str {
        error
            .data
            .as_ref()
            .and_then(|data| data.get("code"))
            .and_then(Value::as_str)
            .unwrap_or_default()
    }

    #[tokio::test]
    async fn valid_reclaim_is_idempotent_and_leaves_other_leases_alone() {
        let fixture = Fixture::new();
        let target_lease = fixture.expired_lease("session:s1");
        let other = fixture.expired_lease("session:s2");
        let target = fixture.target(&target_lease);
        let params = fixture.params(&target, &"11".repeat(16));

        let result = call(&fixture.state, serde_json::to_value(&params).unwrap())
            .await
            .expect("apply");
        assert_eq!(result["status"], "applied");
        assert_eq!(result["replayed"], false);
        assert_eq!(result["session_id"], fixture.session_id);
        assert_eq!(result["generation"], target_lease.fencing_token);
        assert!(
            fixture
                .store
                .runtime_lease_owner("session:s1")
                .unwrap()
                .is_none()
        );
        let untouched = fixture
            .store
            .runtime_lease_owner("session:s2")
            .unwrap()
            .expect("other lease");
        assert_eq!(untouched.fencing_token, other.fencing_token);
        let events = fixture
            .store
            .list_events(&fixture.session_id, 0, 100)
            .unwrap();
        assert!(
            events
                .iter()
                .any(|event| event.kind == "session.lease.released")
        );
        assert!(
            events
                .iter()
                .any(|event| event.kind == "custos.action.applied")
        );

        let replay = call(&fixture.state, serde_json::to_value(&params).unwrap())
            .await
            .expect("replay");
        assert_eq!(replay["replayed"], true);
        let seq_after_replay = fixture
            .store
            .latest_session_seq(&fixture.session_id)
            .unwrap();
        assert_eq!(seq_after_replay, events.last().unwrap().seq);

        let conflict = fixture.params_for(
            &fixture.target(&other),
            CUSTOS_ACTION_RPR_01,
            &"11".repeat(16),
        );
        let error = call(&fixture.state, serde_json::to_value(&conflict).unwrap())
            .await
            .expect_err("different target must conflict");
        assert_eq!(typed_code(&error), CUSTOS_ACTION_REPLAYED);
    }

    #[tokio::test]
    async fn quorum_intent_is_required_and_rejects_insufficient_or_tampered_signatures() {
        let fixture = Fixture::new();
        let lease = fixture.expired_lease("session:quorum");
        let target = fixture.target(&lease);

        let mut missing = fixture.params(&target, &"31".repeat(16));
        missing.intent = None;
        let error = call(&fixture.state, serde_json::to_value(&missing).unwrap())
            .await
            .expect_err("missing intent");
        assert_eq!(typed_code(&error), CUSTOS_ATTESTATION_INVALID);

        let mut insufficient = fixture.params(&target, &"32".repeat(16));
        insufficient.intent.as_mut().unwrap().signatures.truncate(1);
        let error = call(&fixture.state, serde_json::to_value(&insufficient).unwrap())
            .await
            .expect_err("one signature");
        assert_eq!(typed_code(&error), CUSTOS_ATTESTATION_INVALID);

        let mut duplicate = fixture.params(&target, &"33".repeat(16));
        duplicate.intent.as_mut().unwrap().signatures[1].role = CustosIntentRole::Core;
        let error = call(&fixture.state, serde_json::to_value(&duplicate).unwrap())
            .await
            .expect_err("duplicate role");
        assert_eq!(typed_code(&error), CUSTOS_ATTESTATION_INVALID);

        let mut wrong_target = fixture.params(&target, &"34".repeat(16));
        wrong_target.intent.as_mut().unwrap().payload.target_hash = "00".repeat(32);
        let error = call(&fixture.state, serde_json::to_value(&wrong_target).unwrap())
            .await
            .expect_err("wrong target hash");
        assert_eq!(typed_code(&error), CUSTOS_ATTESTATION_INVALID);
    }

    #[tokio::test]
    async fn live_missing_mismatch_and_imported_sessions_are_typed() {
        let fixture = Fixture::new();
        let live = fixture
            .store
            .acquire_runtime_lease(
                "session:live",
                "foreign:1:nonce",
                &format!("foreign:{}", dead_pid()),
                "session",
                Some(&fixture.session_id),
                60,
            )
            .unwrap()
            .lease;
        let params = fixture.params(&fixture.target(&live), &"31".repeat(16));
        let error = call(&fixture.state, serde_json::to_value(&params).unwrap())
            .await
            .expect_err("live");
        assert_eq!(typed_code(&error), CUSTOS_TARGET_LIVE);

        let missing = CustosActionTarget::RuntimeLease(RuntimeLeaseTarget {
            lease_id: "session:missing".into(),
            session_id: fixture.session_id.clone(),
            daemon_id: format!("foreign:{}", dead_pid()),
            generation: 1,
        });
        let params = fixture.params(&missing, &"32".repeat(16));
        let error = call(&fixture.state, serde_json::to_value(&params).unwrap())
            .await
            .expect_err("missing");
        assert_eq!(typed_code(&error), CUSTOS_TARGET_MISSING);

        let expired = fixture.expired_lease("session:mismatch");
        let mut target = fixture.target(&expired);
        let CustosActionTarget::RuntimeLease(lease) = &mut target else {
            panic!("expected a runtime lease target");
        };
        lease.generation = lease.generation.saturating_add(1);
        let params = fixture.params(&target, &"33".repeat(16));
        let error = call(&fixture.state, serde_json::to_value(&params).unwrap())
            .await
            .expect_err("mismatch");
        assert_eq!(typed_code(&error), CUSTOS_TARGET_MISMATCH);

        fixture
            .store
            .update_session_status(&fixture.session_id, "imported")
            .unwrap();
        let expired = fixture.expired_lease("session:imported");
        let params = fixture.params(&fixture.target(&expired), &"34".repeat(16));
        let error = call(&fixture.state, serde_json::to_value(&params).unwrap())
            .await
            .expect_err("imported");
        assert_eq!(typed_code(&error), CUSTOS_SESSION_IMPORTED);
    }

    #[tokio::test]
    async fn rpr_02_target_is_routed_and_missing_claims_fail_typed() {
        let fixture = Fixture::new();
        let target = CustosActionTarget::PlanTask(PlanTaskClaimTarget {
            session_id: fixture.session_id.clone(),
            plan_seq: 1,
            task_id: "T1".into(),
            status: "running".into(),
            attempts: 1,
            started_at: Some("2026-11-30T00:00:00Z".into()),
        });
        let params = fixture.params_for(&target, CUSTOS_ACTION_RPR_02, &"61".repeat(16));
        let error = call(&fixture.state, serde_json::to_value(&params).unwrap())
            .await
            .expect_err("missing claim");
        assert_eq!(typed_code(&error), CUSTOS_TASK_CLAIM_MISSING);
    }

    #[tokio::test]
    async fn expired_bad_signature_and_wrong_key_are_rejected() {
        let fixture = Fixture::new();
        let lease = fixture.expired_lease("session:auth");
        let target = fixture.target(&lease);
        let mut params = fixture.params(&target, &"41".repeat(16));
        params.attestation = fixture.attestation(
            &target,
            CUSTOS_ACTION_RPR_01,
            &"41".repeat(16),
            now_unix() - 120,
            now_unix() - 1,
        );
        let error = call(&fixture.state, serde_json::to_value(&params).unwrap())
            .await
            .expect_err("expired");
        assert_eq!(typed_code(&error), CUSTOS_ACTION_EXPIRED);

        let mut params = fixture.params(&target, &"42".repeat(16));
        params.attestation.signature = Some(BASE64.encode([0u8; 64]));
        let error = call(&fixture.state, serde_json::to_value(&params).unwrap())
            .await
            .expect_err("bad signature");
        assert_eq!(typed_code(&error), CUSTOS_ATTESTATION_INVALID);

        let wrong = Ed25519KeyPair::from_seed_unchecked(&[8u8; 32]).unwrap();
        let mut params = fixture.params(&target, &"43".repeat(16));
        let message = params.attestation.signing_message().unwrap();
        params.attestation.signature = Some(BASE64.encode(wrong.sign(&message).as_ref()));
        let error = call(&fixture.state, serde_json::to_value(&params).unwrap())
            .await
            .expect_err("wrong attestation key");
        assert_eq!(typed_code(&error), CUSTOS_ATTESTATION_INVALID);
    }

    #[tokio::test]
    async fn marker_identity_epoch_key_and_missing_marker_are_rejected() {
        let fixture = Fixture::new();
        let lease = fixture.expired_lease("session:marker");
        let target = fixture.target(&lease);
        let key_path = fixture.marker.parent().unwrap().join("keys/install.pub");
        write_public_key(&key_path, &fixture.key_bytes);

        write_signed_marker(
            &fixture.marker,
            "different-install",
            EPOCH,
            &action_install_key_id(&fixture.key_bytes),
            &fixture.key,
        );
        let params = fixture.params(&target, &"51".repeat(16));
        let error = call(&fixture.state, serde_json::to_value(&params).unwrap())
            .await
            .expect_err("install");
        assert_eq!(typed_code(&error), CUSTOS_ATTESTATION_INVALID);

        write_signed_marker(
            &fixture.marker,
            INSTALL_ID,
            EPOCH + 1,
            &action_install_key_id(&fixture.key_bytes),
            &fixture.key,
        );
        let params = fixture.params(&target, &"52".repeat(16));
        let error = call(&fixture.state, serde_json::to_value(&params).unwrap())
            .await
            .expect_err("epoch");
        assert_eq!(typed_code(&error), CUSTOS_ATTESTATION_INVALID);

        write_marker(&fixture.marker, INSTALL_ID, EPOCH, "ed25519:different");
        let params = fixture.params(&target, &"53".repeat(16));
        let error = call(&fixture.state, serde_json::to_value(&params).unwrap())
            .await
            .expect_err("root key");
        assert_eq!(typed_code(&error), CUSTOS_ACTION_UNAVAILABLE);

        let wrong = Ed25519KeyPair::from_seed_unchecked(&[8u8; 32]).unwrap();
        let key_path = fixture.marker.parent().unwrap().join("keys/install.pub");
        write_public_key(&key_path, wrong.public_key().as_ref());
        write_signed_marker(
            &fixture.marker,
            INSTALL_ID,
            EPOCH,
            &action_install_key_id(&fixture.key_bytes),
            &fixture.key,
        );
        let params = fixture.params(&target, &"54".repeat(16));
        let error = call(&fixture.state, serde_json::to_value(&params).unwrap())
            .await
            .expect_err("marker key file");
        assert_eq!(typed_code(&error), CUSTOS_ACTION_UNAVAILABLE);

        std::fs::remove_file(&fixture.marker).unwrap();
        let params = fixture.params(&target, &"55".repeat(16));
        let error = call(&fixture.state, serde_json::to_value(&params).unwrap())
            .await
            .expect_err("observer");
        assert_eq!(typed_code(&error), CUSTOS_ACTION_UNAVAILABLE);
    }
}
