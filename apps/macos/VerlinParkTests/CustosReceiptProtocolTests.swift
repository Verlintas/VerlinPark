import Foundation
@testable import VerlinPark
import XCTest

final class CustosReceiptProtocolTests: XCTestCase {
    // MARK: Mirror status

    func testMirrorStatusDecodesAllReportedFields() throws {
        let status = try decodeStatus(Self.statusJSON)

        XCTAssertTrue(status.mirrorPresent)
        XCTAssertTrue(status.mirrorValid)
        XCTAssertFalse(status.manifestStale)
        XCTAssertEqual(status.records, 41)
        XCTAssertEqual(status.tombstones, 3)
        XCTAssertEqual(status.headHash, "0123456789abcdef0123456789abcdef")
        XCTAssertEqual(status.dbReceipts, 42)
        XCTAssertEqual(status.dbTombstones, 3)
        XCTAssertEqual(status.pendingTombstones, 0)
        XCTAssertEqual(status.drift, 0)
        XCTAssertTrue(status.issues.isEmpty)
        XCTAssertEqual(status.stateLabel, "Valid")
        XCTAssertEqual(status.manifestLabel, "Current")
        XCTAssertEqual(status.headLabel, "0123456789…abcdef")
        XCTAssertEqual(status.issueCountLabel, "0")
        XCTAssertTrue(status.stateDetail.contains("local hash chain valid"))
        XCTAssertTrue(status.stateDetail.contains("not a second authorization source"))
    }

    func testMirrorStatusToleratesMissingFieldsWithoutClaimingValidity() throws {
        let status = try decodeStatus(
            """
            {
              "mirror_present": true,
              "mirror_valid": false,
              "unknown_daemon_field": {"added_later": true}
            }
            """
        )

        XCTAssertTrue(status.mirrorPresent)
        XCTAssertFalse(status.mirrorValid)
        XCTAssertFalse(status.manifestStale)
        XCTAssertEqual(status.records, 0)
        XCTAssertEqual(status.tombstones, 0)
        XCTAssertNil(status.headHash)
        XCTAssertEqual(status.dbReceipts, 0)
        XCTAssertEqual(status.dbTombstones, 0)
        XCTAssertEqual(status.pendingTombstones, 0)
        XCTAssertEqual(status.drift, 0)
        XCTAssertTrue(status.issues.isEmpty)
        XCTAssertEqual(status.stateLabel, "Invalid")
        XCTAssertEqual(status.headLabel, "--")
        XCTAssertTrue(status.stateDetail.contains("invalid"))
    }

    func testAbsentMirrorIsNotReportedAsValid() throws {
        let status = try decodeStatus(#"{"mirror_present": false, "mirror_valid": true}"#)

        XCTAssertFalse(status.mirrorPresent)
        XCTAssertTrue(status.mirrorValid, "the raw wire flag is preserved")
        XCTAssertEqual(status.stateLabel, "Not present")
        XCTAssertEqual(status.manifestLabel, "--")
        XCTAssertTrue(status.stateDetail.contains("No receipt mirror was reported"))
        XCTAssertFalse(status.stateDetail.contains("hash chain valid"))
    }

    func testMirrorStatusReportsDriftPendingAndIssues() throws {
        let status = try decodeStatus(
            """
            {
              "mirror_present": true,
              "mirror_valid": true,
              "manifest_stale": true,
              "records": 2,
              "tombstones": 1,
              "head_hash": "",
              "db_receipts": 3,
              "db_tombstones": 1,
              "pending_tombstones": 2,
              "drift": 1,
              "issues": ["manifest is behind the log", "mirror-only record preserved"]
            }
            """
        )

        XCTAssertEqual(status.headLabel, "--")
        XCTAssertEqual(status.manifestLabel, "Stale")
        XCTAssertEqual(status.issueCountLabel, "2")
        XCTAssertTrue(status.stateDetail.contains("drift"))
        XCTAssertTrue(status.stateDetail.contains("Reconciliation is explicit"))
    }

    // MARK: Action receipts

    func testReceiptListDecodesReportedFieldsAndLabels() throws {
        let receipts = try decodeList(Self.listJSON)

        XCTAssertEqual(receipts.count, 2)
        let applied = receipts[0]
        XCTAssertEqual(applied.actionID, "RPR-01")
        XCTAssertEqual(applied.intentID, "intent-applied-1")
        XCTAssertEqual(applied.sessionID, "session-1")
        XCTAssertEqual(applied.targetKind, "runtime_lease")
        XCTAssertEqual(applied.targetRef, "lease-1")
        XCTAssertEqual(applied.status, "applied")
        XCTAssertEqual(applied.statusLabel, "Applied")
        XCTAssertTrue(applied.statusIsApplied)
        XCTAssertFalse(applied.replayed)
        XCTAssertEqual(applied.targetLabel, "runtime_lease · lease-1")
        XCTAssertEqual(applied.targetKindLabel, "runtime_lease")
        XCTAssertEqual(applied.targetRefLabel, "lease-1")
        XCTAssertEqual(
            applied.targetHashLabel,
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
        )
        XCTAssertEqual(applied.replayLabel, "No")
        XCTAssertEqual(applied.appliedAtUnixLabel, "1764550000")
        XCTAssertEqual(applied.failedAtUnixLabel, "--")
        XCTAssertEqual(applied.sessionLabel, "session-1")
        XCTAssertEqual(applied.intentLabel, "intent-applied-1")
        XCTAssertEqual(applied.postconditionLabel, "expired lease reclaimed")
        XCTAssertEqual(applied.id, "intent-applied-1")
        XCTAssertNotEqual(applied.appliedAtLabel, "--")

        let failed = receipts[1]
        XCTAssertEqual(failed.statusLabel, "Postcondition failed")
        XCTAssertTrue(failed.statusIsFailure)
        XCTAssertTrue(failed.replayed)
        XCTAssertEqual(failed.replayLabel, "Replayed")
        XCTAssertEqual(failed.targetLabel, "plan_task_claim · task-7")
        XCTAssertEqual(failed.targetHashLabel, "--")
        XCTAssertEqual(failed.appliedAtUnixLabel, "1764550100")
        XCTAssertEqual(failed.failedAtUnixLabel, "1764550200")
        XCTAssertNil(failed.postconditionLabel)
        XCTAssertNotNil(failed.failedAtLabel)
    }

    func testReceiptToleratesMissingFields() throws {
        let receipt = try JSONDecoder().decode(
            CustosActionReceiptView.self,
            from: Data(#"{"intent_id": "legacy-intent"}"#.utf8)
        )

        XCTAssertEqual(receipt.id, "legacy-intent")
        XCTAssertEqual(receipt.actionID, "")
        XCTAssertEqual(receipt.actionLabel, "UNKNOWN")
        XCTAssertEqual(receipt.status, "unknown")
        XCTAssertEqual(receipt.statusLabel, "Unknown")
        XCTAssertEqual(receipt.targetLabel, "--")
        XCTAssertEqual(receipt.targetKindLabel, "--")
        XCTAssertEqual(receipt.targetRefLabel, "--")
        XCTAssertEqual(receipt.targetHashLabel, "--")
        XCTAssertEqual(receipt.replayLabel, "No")
        XCTAssertEqual(receipt.appliedAtUnixLabel, "--")
        XCTAssertEqual(receipt.failedAtUnixLabel, "--")
        XCTAssertEqual(receipt.sessionLabel, "--")
        XCTAssertEqual(receipt.appliedAtLabel, "--")
        XCTAssertNil(receipt.failedAtLabel)
        XCTAssertNil(receipt.postconditionLabel)
    }

    func testEmptyReceiptListDecodesAsNoRows() throws {
        let receipts = try decodeList(#"{"receipts": []}"#)
        XCTAssertTrue(receipts.isEmpty)

        let missing = try decodeList("{}")
        XCTAssertTrue(missing.isEmpty)
    }

    func testReceiptStatusLabelsPreserveUnknownValues() {
        let requested = CustosActionReceiptView(status: "requested")
        XCTAssertEqual(requested.statusLabel, "Requested")
        XCTAssertTrue(requested.statusIsRequested)

        let unknown = CustosActionReceiptView(status: "future_state")
        XCTAssertEqual(unknown.statusLabel, "Future State")
        XCTAssertFalse(unknown.statusIsApplied)
        XCTAssertFalse(unknown.statusIsRequested)
        XCTAssertFalse(unknown.statusIsFailure)
    }

    // MARK: Filters and window

    func testReceiptStatusFilterMapsAllToNoWireValue() {
        XCTAssertNil(CustosReceiptStatusFilter.all.wireValue)
        XCTAssertEqual(CustosReceiptStatusFilter.requested.wireValue, "requested")
        XCTAssertEqual(CustosReceiptStatusFilter.applied.wireValue, "applied")
        XCTAssertEqual(
            CustosReceiptStatusFilter.postconditionFailed.wireValue,
            "postcondition_failed"
        )
        XCTAssertEqual(CustosReceiptStatusFilter.all.label, "All")
        XCTAssertEqual(CustosReceiptStatusFilter.requested.label, "Requested")
        XCTAssertEqual(CustosReceiptStatusFilter.applied.label, "Applied")
        XCTAssertEqual(
            CustosReceiptStatusFilter.postconditionFailed.label,
            "Postcondition failed"
        )
        XCTAssertEqual(
            CustosReceiptStatusFilter.allCases.map(\.rawValue),
            ["all", "requested", "applied", "postcondition_failed"]
        )
    }

    func testReceiptWindowCasesAndClampingStayWithinTheBoundedRPCWindow() {
        XCTAssertEqual(CustosReceiptWindow.allCases.map(\.limit), [20, 50, 100, 200])
        XCTAssertEqual(CustosReceiptWindow.minimumLimit, 20)
        XCTAssertEqual(CustosReceiptWindow.maximumLimit, 200)
        XCTAssertEqual(CustosReceiptWindow.clamp(0), 20)
        XCTAssertEqual(CustosReceiptWindow.clamp(1), 20)
        XCTAssertEqual(CustosReceiptWindow.clamp(20), 20)
        XCTAssertEqual(CustosReceiptWindow.clamp(50), 50)
        XCTAssertEqual(CustosReceiptWindow.clamp(200), 200)
        XCTAssertEqual(CustosReceiptWindow.clamp(201), 200)
        XCTAssertEqual(CustosReceiptWindow.clamp(5000), 200)
    }

    // MARK: Fixtures

    private func decodeStatus(_ json: String) throws -> CustosReceiptMirrorStatusView {
        try JSONDecoder().decode(CustosReceiptMirrorStatusView.self, from: Data(json.utf8))
    }

    private func decodeList(_ json: String) throws -> [CustosActionReceiptView] {
        try JSONDecoder().decode(CustosReceiptListResultView.self, from: Data(json.utf8))
            .receipts
    }

    static let statusJSON = """
    {
      "mirror_present": true,
      "mirror_valid": true,
      "manifest_stale": false,
      "records": 41,
      "tombstones": 3,
      "head_hash": "0123456789abcdef0123456789abcdef",
      "db_receipts": 42,
      "db_tombstones": 3,
      "pending_tombstones": 0,
      "drift": 0,
      "issues": [],
      "future_field": true
    }
    """

    static let listJSON = """
    {
      "receipts": [
        {
          "schema": "verlinpark.custos_action_receipt/v1",
          "action_id": "RPR-01",
          "intent_id": "intent-applied-1",
          "target_hash": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
          "session_id": "session-1",
          "target_kind": "runtime_lease",
          "target_ref": "lease-1",
          "lease_id": "lease-1",
          "generation": 2,
          "status": "applied",
          "replayed": false,
          "applied_at_unix": 1764550000,
          "postcondition": "expired lease reclaimed"
        },
        {
          "action_id": "RPR-05",
          "intent_id": "intent-failed-2",
          "session_id": "session-2",
          "target_kind": "plan_task_claim",
          "target_ref": "task-7",
          "generation": 4,
          "status": "postcondition_failed",
          "replayed": true,
          "applied_at_unix": 1764550100,
          "failed_at_unix": 1764550200
        }
      ]
    }
    """
}
