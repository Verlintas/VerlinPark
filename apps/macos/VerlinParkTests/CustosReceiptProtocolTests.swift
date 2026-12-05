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

    // MARK: Imported evidence bundles

    func testImportedBundleListDecodesReportedFieldsAndLabels() throws {
        let bundles = try decodeImported(Self.importedBundlesJSON)

        XCTAssertEqual(bundles.count, 2)
        let first = bundles[0]
        XCTAssertEqual(
            first.bundleSHA256,
            "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
        )
        XCTAssertEqual(first.importedAt, "2026-12-01T10:00:00Z")
        XCTAssertEqual(first.exportedAtUnix, 1_764_600_000)
        XCTAssertEqual(first.receipts, 9)
        XCTAssertEqual(first.tombstones, 0)
        XCTAssertEqual(first.shortHashLabel, "0123456789…abcdef")
        XCTAssertEqual(first.importedAtLabel, "2026-12-01 10:00:00")
        XCTAssertEqual(first.exportedAtUnixLabel, "1764600000")
        XCTAssertNotEqual(first.exportedAtLabel, "--")
        XCTAssertEqual(first.receiptsLabel, "9")
        XCTAssertEqual(first.tombstonesLabel, "0")
        XCTAssertEqual(
            first.bundleHashLabel,
            "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
        )

        let second = bundles[1]
        XCTAssertEqual(second.shortHashLabel, "bbbbbbbbbb…bbbbbb")
        XCTAssertEqual(second.tombstones, 3)
        XCTAssertEqual(second.receiptsLabel, "0")
        XCTAssertNotEqual(second.id, first.id)
    }

    func testImportedBundleToleratesMissingAndLegacyFields() throws {
        let missing = try decodeImported("{}")
        XCTAssertTrue(missing.isEmpty)

        let legacy = try decodeImported(
            """
            {
              "bundles": [
                {"unknown_field": true}
              ]
            }
            """
        )
        XCTAssertEqual(legacy.count, 1)
        let bundle = legacy[0]
        XCTAssertEqual(bundle.bundleSHA256, "")
        XCTAssertEqual(bundle.importedAt, "")
        XCTAssertEqual(bundle.exportedAtUnix, 0)
        XCTAssertEqual(bundle.receipts, 0)
        XCTAssertEqual(bundle.tombstones, 0)
        XCTAssertEqual(bundle.shortHashLabel, "--")
        XCTAssertEqual(bundle.bundleHashLabel, "--")
        XCTAssertEqual(bundle.importedAtLabel, "--")
        XCTAssertEqual(bundle.exportedAtUnixLabel, "--")
        XCTAssertEqual(bundle.exportedAtLabel, "--")
        XCTAssertEqual(bundle.receiptsLabel, "0")
        XCTAssertEqual(bundle.tombstonesLabel, "0")
    }

    func testImportedBundleNegativeCountsAndShortHashStayDefensive() throws {
        let bundle = try JSONDecoder().decode(
            CustosImportedReceiptBundleView.self,
            from: Data(
                #"{"bundle_sha256": "abc123", "receipts": -4, "tombstones": -2}"#.utf8
            )
        )
        XCTAssertEqual(bundle.receipts, 0)
        XCTAssertEqual(bundle.tombstones, 0)
        XCTAssertEqual(bundle.shortHashLabel, "abc123")
        XCTAssertEqual(bundle.exportedAtUnixLabel, "--")
    }

    func testImportedBundlesSortNewestFirstAndKeepTheBoundedWindow() {
        let bundles = [
            CustosImportedReceiptBundleView(
                bundleSHA256: "old",
                importedAt: "2026-10-15T10:00:00Z"
            ),
            CustosImportedReceiptBundleView(
                bundleSHA256: "newest",
                importedAt: "2026-12-01T10:00:00Z"
            ),
            CustosImportedReceiptBundleView(
                bundleSHA256: "middle",
                importedAt: "2026-11-02T10:00:00+00:00"
            ),
            CustosImportedReceiptBundleView(
                bundleSHA256: "unparsable",
                importedAt: "not-a-timestamp"
            ),
        ]

        let sorted = CustosImportedReceiptBundleView.sortedNewestFirst(bundles, limit: 3)

        XCTAssertEqual(sorted.map(\.bundleSHA256), ["newest", "middle", "old"])
        XCTAssertFalse(sorted.contains { $0.bundleSHA256 == "unparsable" })
        XCTAssertTrue(
            CustosImportedReceiptBundleView.sortedNewestFirst(bundles, limit: 0).isEmpty
        )
    }

    func testImportedBundleWindowClampsWithinTheDaemonBound() {
        XCTAssertEqual(CustosImportedReceiptWindow.limit, 20)
        XCTAssertEqual(CustosImportedReceiptWindow.maximumLimit, 500)
        XCTAssertEqual(CustosImportedReceiptWindow.clamp(0), 1)
        XCTAssertEqual(CustosImportedReceiptWindow.clamp(1), 1)
        XCTAssertEqual(CustosImportedReceiptWindow.clamp(20), 20)
        XCTAssertEqual(CustosImportedReceiptWindow.clamp(500), 500)
        XCTAssertEqual(CustosImportedReceiptWindow.clamp(501), 500)
        XCTAssertEqual(CustosImportedReceiptWindow.clamp(5000), 500)
    }

    func testReceiptCardOnlyReadsTheImportedListAndOffersNoBundleMutation() {
        let sourceURL = URL(fileURLWithPath: #filePath)
            .deletingLastPathComponent()
            .deletingLastPathComponent()
            .appendingPathComponent("VerlinPark/Features/CustosReceiptCard.swift")
        guard let source = try? String(contentsOf: sourceURL, encoding: .utf8) else {
            XCTFail("Could not read the CUSTOS receipt card at \(sourceURL.path)")
            return
        }

        XCTAssertTrue(source.contains("custos.receipts.imported.list"))
        XCTAssertTrue(source.contains("model.reloadCustosImportedBundles()"))
        let forbiddenRPCs = [
            "custos.receipts.imported.prune",
            "custos.receipts.prune",
            "custos.receipts.erase",
            "custos.receipts.compact",
            "custos.receipts.reconcile",
            "custos.receipts.export",
            "custos.receipts.import\"",
        ]
        for rpc in forbiddenRPCs {
            XCTAssertFalse(
                source.contains(rpc),
                "The read-only receipt card must not call \(rpc)"
            )
        }
    }

    // MARK: Fixtures

    private func decodeStatus(_ json: String) throws -> CustosReceiptMirrorStatusView {
        try JSONDecoder().decode(CustosReceiptMirrorStatusView.self, from: Data(json.utf8))
    }

    private func decodeList(_ json: String) throws -> [CustosActionReceiptView] {
        try JSONDecoder().decode(CustosReceiptListResultView.self, from: Data(json.utf8))
            .receipts
    }

    private func decodeImported(
        _ json: String
    ) throws -> [CustosImportedReceiptBundleView] {
        try JSONDecoder()
            .decode(CustosImportedReceiptBundleListResultView.self, from: Data(json.utf8))
            .bundles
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

    static let importedBundlesJSON = """
    {
      "bundles": [
        {
          "bundle_sha256": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
          "imported_at": "2026-12-01T10:00:00Z",
          "exported_at_unix": 1764600000,
          "receipts": 9,
          "tombstones": 0
        },
        {
          "bundle_sha256": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
          "imported_at": "2026-11-02T10:00:00Z",
          "exported_at_unix": 1764500000,
          "receipts": 0,
          "tombstones": 3
        }
      ]
    }
    """
}
