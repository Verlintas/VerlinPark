import Foundation
@testable import VerlinPark
import XCTest

final class CustosSetupProtocolTests: XCTestCase {
    // MARK: Status decode

    func testStatusDecodesTierPolicyMarkerAndGateMatrix() throws {
        let status = try decodeStatus(Self.statusJSON)

        XCTAssertEqual(status.projectID, "project-1")
        XCTAssertEqual(status.tier, .observer)
        XCTAssertEqual(status.tierLabel, "observer")
        XCTAssertEqual(status.tierDisplayLabel, "OBSERVER")
        XCTAssertFalse(status.advancedReported)
        XCTAssertEqual(status.policy?.highValue, false)
        XCTAssertEqual(status.policy?.largePlanThreshold, 25)
        XCTAssertEqual(status.policy?.observerUnattendedAck, false)
        XCTAssertNil(status.policy?.observerAckAt)
        XCTAssertNil(status.policyUpdatedAt)
        XCTAssertEqual(
            status.markerPath,
            "/Library/Application Support/VerlinParkCustos/public/advanced.json"
        )
        XCTAssertTrue(status.markerRequireRootOwner)
        XCTAssertFalse(status.markerPresent)
        XCTAssertFalse(status.markerValid)
        XCTAssertEqual(status.gates.count, 4)
        XCTAssertEqual(status.gates.map(\.reason), [
            "unattended",
            "scheduler_auto_dispatch",
            "large_plan",
            "high_value_project",
        ])
        XCTAssertEqual(status.gates[0].reasonLabel, "Unattended")
        XCTAssertTrue(status.gates[0].applies)
        XCTAssertEqual(status.gates[0].decisionLabel, "Observer acknowledgement required")
        XCTAssertEqual(status.gates[0].codeLabel, "CUSTOS_OBSERVER_ACK_REQUIRED")
        XCTAssertEqual(status.gates[0].severity, .acknowledgementRequired)
        XCTAssertEqual(status.gates[2].applicationLabel, "No")
        XCTAssertEqual(status.gates[2].decisionLabel, "Not evaluated")
        XCTAssertEqual(status.gates[2].codeLabel, "--")
        XCTAssertEqual(status.gates[2].severity, .notApplicable)
        XCTAssertEqual(status.gates[3].decisionLabel, "Not evaluated")
        XCTAssertFalse(status.gates[3].applies)
        XCTAssertTrue(status.warnings.isEmpty)
    }

    func testStatusEncodesAndRoundTripsWithoutUnknownFields() throws {
        let status = try decodeStatus(Self.statusJSON)
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.sortedKeys]
        let data = try encoder.encode(status)
        let object = try XCTUnwrap(
            JSONSerialization.jsonObject(with: data) as? [String: Any]
        )
        XCTAssertEqual(object["tier"] as? String, "observer")
        XCTAssertEqual(object["project_id"] as? String, "project-1")
        let policy = try XCTUnwrap(object["policy"] as? [String: Any])
        XCTAssertEqual(policy["large_plan_threshold"] as? Int, 25)
        XCTAssertEqual(policy["observer_unattended_ack"] as? Bool, false)
        XCTAssertFalse(object.keys.contains("future_field"))

        let decoded = try JSONDecoder().decode(ProjectCustosStatusView.self, from: data)
        XCTAssertEqual(decoded, status)
    }

    func testStatusToleratesUnknownAndMissingFields() throws {
        let status = try decodeStatus(
            """
            {
              "project_id": "project-1",
              "tier": "mystery",
              "unknown_daemon_field": {"added_later": true}
            }
            """
        )
        XCTAssertEqual(status.tier, .unknown)
        XCTAssertEqual(status.tierDisplayLabel, "UNKNOWN")
        XCTAssertFalse(status.advancedReported)
        XCTAssertNil(status.policy)
        XCTAssertEqual(status.markerPathLabel, "not reported")
        XCTAssertFalse(status.markerRequireRootOwner)
        XCTAssertFalse(status.markerPresent)
        XCTAssertFalse(status.markerValid)
        XCTAssertTrue(status.gates.isEmpty)
        XCTAssertTrue(status.warnings.isEmpty)
    }

    func testTierLabelsDoNotOverclaimAdvanced() throws {
        let advanced = try decodeStatus(
            Self.statusJSON
                .replacingOccurrences(of: #""tier": "observer""#, with: #""tier": "advanced""#)
                .replacingOccurrences(of: #""marker_present": false"#, with: #""marker_present": true"#)
                .replacingOccurrences(of: #""marker_valid": false"#, with: #""marker_valid": true"#)
        )
        XCTAssertEqual(advanced.tierDisplayLabel, "ADVANCED")
        XCTAssertTrue(advanced.advancedReported)
        XCTAssertEqual(advanced.markerStatusLabel, "Valid root-owned marker reported")

        let notRootEnforced = try decodeStatus(
            Self.statusJSON
                .replacingOccurrences(of: #""tier": "observer""#, with: #""tier": "advanced""#)
                .replacingOccurrences(of: #""marker_present": false"#, with: #""marker_present": true"#)
                .replacingOccurrences(of: #""marker_valid": false"#, with: #""marker_valid": true"#)
                .replacingOccurrences(
                    of: #""marker_require_root_owner": true"#,
                    with: #""marker_require_root_owner": false"#
                )
        )
        XCTAssertEqual(notRootEnforced.tierDisplayLabel, "UNKNOWN")
        XCTAssertFalse(notRootEnforced.advancedReported)
        XCTAssertEqual(
            notRootEnforced.markerStatusLabel,
            "Marker valid but root ownership not enforced"
        )

        let contradictory = try decodeStatus(
            Self.statusJSON
                .replacingOccurrences(of: #""tier": "observer""#, with: #""tier": "advanced""#)
        )
        XCTAssertEqual(contradictory.tierDisplayLabel, "UNKNOWN")
        XCTAssertFalse(contradictory.advancedReported)
        XCTAssertEqual(contradictory.markerStatusLabel, "No valid marker reported")
    }

    func testGateMatrixNeverLabelsNonApplicableRowAllowed() throws {
        let status = try decodeStatus(Self.statusJSON)
        let row = try XCTUnwrap(status.gates.first { !$0.applies })
        XCTAssertEqual(row.applicationLabel, "No")
        XCTAssertEqual(row.decisionLabel, "Not evaluated")
        XCTAssertNotEqual(row.decisionLabel, "Allowed")
        XCTAssertEqual(row.codeLabel, "--")
        XCTAssertNil(row.code)
    }

    func testUnknownGateDecisionAndReasonArePreserved() throws {
        let row = try JSONDecoder().decode(
            CustosGateRowView.self,
            from: Data(
                """
                {
                  "reason": "future_reason",
                  "applies": true,
                  "decision": "require_human_review",
                  "message": "future"
                }
                """.utf8
            )
        )
        XCTAssertEqual(row.reasonLabel, "Future Reason")
        XCTAssertEqual(row.decisionLabel, "REQUIRE HUMAN REVIEW")
        XCTAssertEqual(row.severity, .unknown)
        XCTAssertEqual(row.codeLabel, "--")
        XCTAssertEqual(row.decision.wireValue, "require_human_review")
    }

    // MARK: Policy encode/decode

    func testPolicyEncodesSnakeCaseWireShape() throws {
        let policy = ProjectCustosPolicyView(
            highValue: true,
            largePlanThreshold: 12,
            observerUnattendedAck: true,
            observerAckAt: "2026-11-29T12:34:56Z"
        )
        let data = try JSONEncoder().encode(policy)
        let object = try XCTUnwrap(
            JSONSerialization.jsonObject(with: data) as? [String: Any]
        )
        XCTAssertEqual(object["high_value"] as? Bool, true)
        XCTAssertEqual(object["large_plan_threshold"] as? Int, 12)
        XCTAssertEqual(object["observer_unattended_ack"] as? Bool, true)
        XCTAssertEqual(object["observer_ack_at"] as? String, "2026-11-29T12:34:56Z")
        XCTAssertNil(object["highValue"])
    }

    func testPolicyMissingFieldsDecodeToSafeDefaults() throws {
        let policy = try JSONDecoder().decode(
            ProjectCustosPolicyView.self,
            from: Data(#"{"high_value": true, "future": 1}"#.utf8)
        )
        XCTAssertTrue(policy.highValue)
        XCTAssertEqual(policy.largePlanThreshold, 25)
        XCTAssertFalse(policy.observerUnattendedAck)
        XCTAssertNil(policy.observerAckAt)
        XCTAssertEqual(policy.observerAcknowledgementLabel, "Not acknowledged")
        XCTAssertEqual(policy.thresholdLabel, "25 tasks")
    }

    func testPolicyResultOmitsMissingUpdatedAtAsBuiltIn() throws {
        let result = try JSONDecoder().decode(
            ProjectCustosPolicyResultView.self,
            from: Data(
                """
                {
                  "project_id": "project-1",
                  "policy": {"high_value": false},
                  "future_field": true
                }
                """.utf8
            )
        )
        XCTAssertEqual(result.projectID, "project-1")
        XCTAssertEqual(result.policy.largePlanThreshold, 25)
        XCTAssertNil(result.updatedAt)
        XCTAssertFalse(result.isExplicit)
    }

    // MARK: Draft and copy

    func testDraftValidatesBoundedThresholdAndBuildsPayload() throws {
        var draft = CustosPolicyDraft(policy: ProjectCustosPolicyView())
        XCTAssertEqual(draft.largePlanThreshold, 25)
        XCTAssertFalse(draft.hasChanges)
        XCTAssertNil(draft.validationIssue)

        draft.highValue = true
        draft.largePlanThresholdText = " 12 "
        draft.observerUnattendedAck = true
        XCTAssertTrue(draft.hasChanges)
        let policy = try XCTUnwrap(draft.makePolicy(now: "2026-11-29T12:00:00Z"))
        XCTAssertTrue(policy.highValue)
        XCTAssertEqual(policy.largePlanThreshold, 12)
        XCTAssertTrue(policy.observerUnattendedAck)
        XCTAssertEqual(policy.observerAckAt, "2026-11-29T12:00:00Z")

        draft.largePlanThresholdText = "0"
        XCTAssertEqual(draft.validationIssue?.code, "CUSTOS_THRESHOLD_INVALID")
        XCTAssertNil(draft.makePolicy(now: "2026-11-29T12:00:00Z"))
        draft.largePlanThresholdText = "1001"
        XCTAssertEqual(draft.validationIssue?.code, "CUSTOS_THRESHOLD_INVALID")
        draft.largePlanThresholdText = "not-a-number"
        XCTAssertEqual(draft.validationIssue?.code, "CUSTOS_THRESHOLD_INVALID")
        draft.largePlanThresholdText = "1000"
        XCTAssertNil(draft.validationIssue)
    }

    func testDraftPreservesExistingAcknowledgementAndClearsIt() throws {
        let existing = ProjectCustosPolicyView(
            highValue: false,
            largePlanThreshold: 25,
            observerUnattendedAck: true,
            observerAckAt: "2026-11-01T09:00:00Z"
        )
        var draft = CustosPolicyDraft(policy: existing)
        XCTAssertFalse(draft.acknowledgementWillRecordNewTimestamp)
        draft.highValue = true
        let updated = try XCTUnwrap(draft.makePolicy(now: "2026-11-29T12:00:00Z"))
        XCTAssertEqual(updated.observerAckAt, "2026-11-01T09:00:00Z")

        draft.observerUnattendedAck = false
        XCTAssertTrue(draft.acknowledgementWillClear)
        let cleared = try XCTUnwrap(draft.makePolicy(now: "2026-11-29T12:00:00Z"))
        XCTAssertFalse(cleared.observerUnattendedAck)
        XCTAssertNil(cleared.observerAckAt)
    }

    func testInstallCopyIsExactAndNeverClaimsAutoElevation() {
        XCTAssertTrue(
            CustosAdvancedInstall.command.contains(
                "cargo build --release -p vp-custos-root --bins"
            )
        )
        XCTAssertTrue(
            CustosAdvancedInstall.command.contains(
                "sudo target/release/custos-install install --yes --source-dir target/release"
            )
        )
        XCTAssertTrue(CustosAdvancedInstall.noElevation.contains("never auto-elevates"))
        XCTAssertTrue(CustosAdvancedInstall.noElevation.contains("cannot install root components"))
        XCTAssertTrue(CustosSetupCopy.advancedNotInstalled.contains("not reported as installed"))
        XCTAssertTrue(CustosSetupCopy.observerWarning.contains("cannot stop a runaway process"))
        XCTAssertTrue(CustosSetupCopy.observerWarning.contains("High-value work requires CUSTOS Advanced"))
    }

    func testSetupIssueMapsTypedRPCErrorAndHint() {
        let issue = CustosSetupIssue.from(
            CoreError.rpc(
                code: -32000,
                message: "large_plan_threshold must be between 1 and 1000",
                data: .object([
                    "code": .string("INVALID_ARGUMENT"),
                    "hint": .string("use a value in range"),
                ])
            )
        )
        XCTAssertEqual(issue.code, "INVALID_ARGUMENT")
        XCTAssertEqual(issue.hint, "use a value in range")
        XCTAssertTrue(issue.displayText.contains("INVALID_ARGUMENT"))
        XCTAssertTrue(issue.displayText.contains("use a value in range"))

        let unavailable = CustosSetupIssue.from(CoreError.notConnected)
        XCTAssertEqual(unavailable.code, "DAEMON_UNAVAILABLE")
    }

    // MARK: Fixtures

    private func decodeStatus(_ json: String) throws -> ProjectCustosStatusView {
        try JSONDecoder().decode(ProjectCustosStatusView.self, from: Data(json.utf8))
    }

    static let statusJSON = """
    {
      "project_id": "project-1",
      "tier": "observer",
      "tier_label": "observer",
      "policy": {
        "high_value": false,
        "large_plan_threshold": 25,
        "observer_unattended_ack": false,
        "observer_ack_at": null
      },
      "policy_updated_at": null,
      "marker_path": "/Library/Application Support/VerlinParkCustos/public/advanced.json",
      "marker_require_root_owner": true,
      "marker_present": false,
      "marker_valid": false,
      "marker_install_id": null,
      "marker_created_at": null,
      "marker_epoch": null,
      "gates": [
        {
          "reason": "unattended",
          "applies": true,
          "decision": "require_observer_acknowledgement",
          "code": "CUSTOS_OBSERVER_ACK_REQUIRED",
          "message": "Unattended work is eligible for Advanced."
        },
        {
          "reason": "scheduler_auto_dispatch",
          "applies": true,
          "decision": "require_observer_acknowledgement",
          "code": "CUSTOS_OBSERVER_ACK_REQUIRED",
          "message": "Scheduler auto-dispatch is eligible for Advanced."
        },
        {
          "reason": "large_plan",
          "applies": false,
          "decision": "allow",
          "code": null,
          "message": "CUSTOS large_plan gate does not apply to this project action."
        },
        {
          "reason": "high_value_project",
          "applies": false,
          "decision": "allow",
          "code": null,
          "message": "CUSTOS high_value_project gate does not apply to this project action."
        }
      ],
      "warnings": [],
      "future_field": {"nested": true}
    }
    """
}
