import Foundation
@testable import VerlinPark
import XCTest

final class CustosReceiptModelTests: XCTestCase {
    @MainActor
    func testLoadAppliesStatusAndBoundedReceiptList() async {
        let receipts = (0 ..< 25).map { index in
            CustosActionReceiptView(
                actionID: "RPR-01",
                intentID: "intent-\(index)",
                sessionID: "session-1",
                targetKind: "runtime_lease",
                targetRef: "lease-\(index)",
                status: "applied",
                appliedAtUnix: 1_764_550_000 + index
            )
        }
        let fake = FakeCustosReceiptsRPC(
            status: Self.status(present: true, valid: true),
            receipts: receipts
        )
        let model = AppModel(custosReceiptsRPC: fake)

        await model.loadCustosReceipts()

        XCTAssertEqual(model.custosReceiptsStatus?.stateLabel, "Valid")
        XCTAssertEqual(model.custosReceipts.count, 20, "the card keeps a bounded window")
        XCTAssertEqual(model.custosReceipts.first?.intentID, "intent-0")
        XCTAssertNil(model.custosReceiptsStatusError)
        XCTAssertNil(model.custosReceiptsListError)
        XCTAssertFalse(model.custosReceiptsBusy)

        let limits = await fake.listLimits
        XCTAssertEqual(limits, [20])
        let requestedStatuses = await fake.listStatuses
        XCTAssertEqual(requestedStatuses, [nil])
        let statusCalls = await fake.statusCallCount
        XCTAssertEqual(statusCalls, 1)
    }

    @MainActor
    func testLoadWithoutForceRunsOnceUntilExplicitRefresh() async {
        let fake = FakeCustosReceiptsRPC(
            status: Self.status(present: true, valid: true),
            receipts: [CustosActionReceiptView(intentID: "intent-1")]
        )
        let model = AppModel(custosReceiptsRPC: fake)

        await model.loadCustosReceipts()
        await model.loadCustosReceipts()
        let firstStatusCalls = await fake.statusCallCount
        XCTAssertEqual(firstStatusCalls, 1)

        await model.reloadCustosReceipts()
        let refreshedStatusCalls = await fake.statusCallCount
        XCTAssertEqual(refreshedStatusCalls, 2)
        let listCalls = await fake.listCallCount
        XCTAssertEqual(listCalls, 2)
    }

    @MainActor
    func testStatusFailureClearsStaleMirrorAndReceipts() async {
        let fake = FakeCustosReceiptsRPC(
            status: Self.status(present: true, valid: true),
            receipts: [CustosActionReceiptView(intentID: "intent-1", status: "applied")]
        )
        let model = AppModel(custosReceiptsRPC: fake)
        await model.loadCustosReceipts()
        XCTAssertNotNil(model.custosReceiptsStatus)

        await fake.configureStatusError(
            .rpc(
                code: -32000,
                message: "receipt mirror unavailable",
                data: .object(["code": .string("CUSTOS_RECEIPT_STATUS_FAILED")])
            )
        )
        await model.reloadCustosReceipts()

        XCTAssertNil(model.custosReceiptsStatus, "no stale validity is shown")
        XCTAssertTrue(model.custosReceipts.isEmpty)
        XCTAssertEqual(
            model.custosReceiptsStatusError?.code,
            "CUSTOS_RECEIPT_STATUS_FAILED"
        )
        XCTAssertTrue(
            model.custosReceiptsStatusError?.displayText.contains("unavailable") == true
        )
        let listCalls = await fake.listCallCount
        XCTAssertEqual(listCalls, 1, "the list is not called after a status failure")
    }

    @MainActor
    func testListFailureKeepsValidStatusAndShowsTypedListError() async {
        let fake = FakeCustosReceiptsRPC(
            status: Self.status(present: true, valid: true),
            receipts: [CustosActionReceiptView(intentID: "intent-1", status: "applied")]
        )
        await fake.configureListError(
            .rpc(
                code: -32000,
                message: "receipt list failed",
                data: .object(["code": .string("CUSTOS_RECEIPT_LIST_FAILED")])
            )
        )
        let model = AppModel(custosReceiptsRPC: fake)

        await model.loadCustosReceipts()

        XCTAssertEqual(model.custosReceiptsStatus?.stateLabel, "Valid")
        XCTAssertNil(model.custosReceiptsStatusError)
        XCTAssertTrue(model.custosReceipts.isEmpty)
        XCTAssertEqual(model.custosReceiptsListError?.code, "CUSTOS_RECEIPT_LIST_FAILED")
    }

    @MainActor
    func testEmptyReceiptListIsASuccessfulEmptyState() async {
        let fake = FakeCustosReceiptsRPC(
            status: Self.status(present: true, valid: true),
            receipts: []
        )
        let model = AppModel(custosReceiptsRPC: fake)

        await model.loadCustosReceipts()

        XCTAssertNotNil(model.custosReceiptsStatus)
        XCTAssertTrue(model.custosReceipts.isEmpty)
        XCTAssertNil(model.custosReceiptsListError)
        XCTAssertNil(model.custosReceiptsStatusError)
    }

    @MainActor
    func testFilterChangeReloadsOnlyTheListAndPreservesStatus() async {
        let fake = FakeCustosReceiptsRPC(
            status: Self.status(present: true, valid: true),
            receipts: [CustosActionReceiptView(intentID: "intent-1", status: "applied")]
        )
        let model = AppModel(custosReceiptsRPC: fake)
        await model.loadCustosReceipts()
        XCTAssertNotNil(model.custosReceiptsStatus)

        await model.setCustosReceiptsFilter(.applied)

        XCTAssertEqual(model.custosReceiptsFilter, .applied)
        XCTAssertEqual(model.custosReceipts.count, 1)
        XCTAssertNotNil(model.custosReceiptsStatus, "a filter change must not erase valid status")
        XCTAssertNil(model.custosReceiptsStatusError)
        XCTAssertNil(model.custosReceiptsListError)
        XCTAssertFalse(model.custosReceiptsListBusy)

        let requestedStatuses = await fake.listStatuses
        XCTAssertEqual(requestedStatuses, [nil, "applied"])
        let statusCalls = await fake.statusCallCount
        XCTAssertEqual(statusCalls, 1, "the filter reloads the list only")
    }

    @MainActor
    func testWindowChangeReloadsTheListWithTheSelectedBoundedWindow() async {
        let fake = FakeCustosReceiptsRPC(
            status: Self.status(present: true, valid: true),
            receipts: (0 ..< 250).map { index in
                CustosActionReceiptView(intentID: "intent-\(index)", status: "requested")
            }
        )
        let model = AppModel(custosReceiptsRPC: fake)
        await model.loadCustosReceipts()

        await model.setCustosReceiptsWindow(.twoHundred)

        XCTAssertEqual(model.custosReceiptsWindow, .twoHundred)
        XCTAssertEqual(model.custosReceipts.count, 200)
        XCTAssertNotNil(model.custosReceiptsStatus)
        let limits = await fake.listLimits
        XCTAssertEqual(limits, [20, 200])
        let statusCalls = await fake.statusCallCount
        XCTAssertEqual(statusCalls, 1, "the window change reloads the list only")
    }

    @MainActor
    func testListOnlyFailureClearsRowsButKeepsValidStatus() async {
        let fake = FakeCustosReceiptsRPC(
            status: Self.status(present: true, valid: true),
            receipts: [CustosActionReceiptView(intentID: "intent-1", status: "applied")]
        )
        let model = AppModel(custosReceiptsRPC: fake)
        await model.loadCustosReceipts()
        XCTAssertFalse(model.custosReceipts.isEmpty)

        await fake.configureListError(
            .rpc(
                code: -32000,
                message: "receipt list failed",
                data: .object(["code": .string("CUSTOS_RECEIPT_LIST_FAILED")])
            )
        )
        await model.reloadCustosReceiptsList()

        XCTAssertNotNil(model.custosReceiptsStatus)
        XCTAssertNil(model.custosReceiptsStatusError)
        XCTAssertTrue(model.custosReceipts.isEmpty)
        XCTAssertEqual(model.custosReceiptsListError?.code, "CUSTOS_RECEIPT_LIST_FAILED")
        let statusCalls = await fake.statusCallCount
        XCTAssertEqual(statusCalls, 1)
    }

    @MainActor
    func testFullRefreshUsesTheSelectedFilterAndWindow() async {
        let fake = FakeCustosReceiptsRPC(
            status: Self.status(present: true, valid: true),
            receipts: [CustosActionReceiptView(intentID: "intent-1", status: "postcondition_failed")]
        )
        let model = AppModel(custosReceiptsRPC: fake)

        await model.setCustosReceiptsFilter(.postconditionFailed)
        XCTAssertTrue(
            model.custosReceipts.isEmpty,
            "the filter is kept even before the first status/list load completes"
        )
        await model.loadCustosReceipts()
        await model.setCustosReceiptsWindow(.fifty)
        await model.reloadCustosReceipts()

        let requestedStatuses = await fake.listStatuses
        XCTAssertEqual(
            requestedStatuses,
            ["postcondition_failed", "postcondition_failed", "postcondition_failed"]
        )
        let limits = await fake.listLimits
        XCTAssertEqual(limits, [20, 50, 50])
    }

    @MainActor
    func testMirrorMissingIsReportedWithoutClaimingValidity() async {
        let fake = FakeCustosReceiptsRPC(
            status: Self.status(present: false, valid: false),
            receipts: []
        )
        let model = AppModel(custosReceiptsRPC: fake)

        await model.loadCustosReceipts()

        XCTAssertEqual(model.custosReceiptsStatus?.stateLabel, "Not present")
        XCTAssertFalse(model.custosReceiptsStatus?.mirrorValid ?? true)
    }

    // MARK: Imported evidence bundles

    @MainActor
    func testLoadFetchesImportedBundlesWithTheBoundedLimitAndSortsNewestFirst() async {
        let imported = (0 ..< 25).map { index in
            CustosImportedReceiptBundleView(
                bundleSHA256: "hash-\(index)",
                importedAt: String(format: "2026-01-%02dT00:00:00Z", index + 1),
                exportedAtUnix: 1_764_000_000 + index,
                receipts: index,
                tombstones: 0
            )
        }
        let fake = FakeCustosReceiptsRPC(
            status: Self.status(present: true, valid: true),
            receipts: [CustosActionReceiptView(intentID: "intent-1", status: "applied")],
            importedBundles: imported
        )
        let model = AppModel(custosReceiptsRPC: fake)

        await model.loadCustosReceipts()

        XCTAssertEqual(model.custosImportedBundles.count, 20)
        XCTAssertEqual(
            model.custosImportedBundles.first?.bundleSHA256,
            "hash-24",
            "the section shows the newest 20 rows"
        )
        XCTAssertEqual(model.custosImportedBundles.last?.bundleSHA256, "hash-5")
        XCTAssertNil(model.custosImportedBundlesError)
        XCTAssertNotNil(model.custosReceiptsStatus)
        XCTAssertEqual(model.custosReceipts.count, 1)

        let importedLimits = await fake.importedLimits
        XCTAssertEqual(importedLimits, [20])
        let importedCalls = await fake.importedCallCount
        XCTAssertEqual(importedCalls, 1)
    }

    @MainActor
    func testImportedBundlesRefreshWithTheCardRefreshOnly() async {
        let fake = FakeCustosReceiptsRPC(
            status: Self.status(present: true, valid: true),
            receipts: [CustosActionReceiptView(intentID: "intent-1")],
            importedBundles: [Self.importedBundle(hash: "bundle-1")]
        )
        let model = AppModel(custosReceiptsRPC: fake)

        await model.loadCustosReceipts()
        await model.loadCustosReceipts()
        let firstCalls = await fake.importedCallCount
        XCTAssertEqual(firstCalls, 1, "an already-loaded card does not re-request bundles")

        await model.reloadCustosReceipts()
        let refreshedCalls = await fake.importedCallCount
        XCTAssertEqual(refreshedCalls, 2)
        let limits = await fake.importedLimits
        XCTAssertEqual(limits, [20, 20])
    }

    @MainActor
    func testImportedListFailureKeepsMirrorStatusAndReceiptRows() async {
        let fake = FakeCustosReceiptsRPC(
            status: Self.status(present: true, valid: true),
            receipts: [CustosActionReceiptView(intentID: "intent-1", status: "applied")],
            importedBundles: [Self.importedBundle(hash: "bundle-1")]
        )
        let model = AppModel(custosReceiptsRPC: fake)
        await model.loadCustosReceipts()
        XCTAssertFalse(model.custosImportedBundles.isEmpty)

        await fake.configureImportedError(
            .rpc(
                code: -32000,
                message: "imported bundle list failed",
                data: .object(["code": .string("CUSTOS_IMPORTED_BUNDLE_LIST_FAILED")])
            )
        )
        await model.reloadCustosReceipts()

        XCTAssertEqual(
            model.custosReceiptsStatus?.stateLabel,
            "Valid",
            "an imported-list failure must not erase the mirror status"
        )
        XCTAssertNil(model.custosReceiptsStatusError)
        XCTAssertEqual(
            model.custosReceipts.count,
            1,
            "an imported-list failure must not erase normal receipt rows"
        )
        XCTAssertNil(model.custosReceiptsListError)
        XCTAssertTrue(model.custosImportedBundles.isEmpty)
        XCTAssertEqual(
            model.custosImportedBundlesError?.code,
            "CUSTOS_IMPORTED_BUNDLE_LIST_FAILED"
        )
    }

    @MainActor
    func testMirrorFailureKeepsImportedBundlesVisible() async {
        let fake = FakeCustosReceiptsRPC(
            status: Self.status(present: true, valid: true),
            receipts: [CustosActionReceiptView(intentID: "intent-1")],
            importedBundles: [Self.importedBundle(hash: "bundle-1")]
        )
        let model = AppModel(custosReceiptsRPC: fake)
        await model.loadCustosReceipts()
        XCTAssertFalse(model.custosImportedBundles.isEmpty)

        await fake.configureStatusError(
            .rpc(
                code: -32000,
                message: "receipt mirror unavailable",
                data: .object(["code": .string("CUSTOS_RECEIPT_STATUS_FAILED")])
            )
        )
        await model.reloadCustosReceipts()

        XCTAssertNil(model.custosReceiptsStatus)
        XCTAssertTrue(model.custosReceipts.isEmpty)
        XCTAssertEqual(
            model.custosImportedBundles.count,
            1,
            "imported evidence is independent of the mirror status"
        )
        XCTAssertNil(model.custosImportedBundlesError)
        XCTAssertEqual(model.custosReceiptsStatusError?.code, "CUSTOS_RECEIPT_STATUS_FAILED")
    }

    @MainActor
    func testImportedListRetryRestoresRowsWithoutReloadingTheMirror() async {
        let fake = FakeCustosReceiptsRPC(
            status: Self.status(present: true, valid: true),
            receipts: [CustosActionReceiptView(intentID: "intent-1")],
            importedBundles: [Self.importedBundle(hash: "bundle-1")]
        )
        let model = AppModel(custosReceiptsRPC: fake)
        await model.loadCustosReceipts()

        await fake.configureImportedError(
            .rpc(
                code: -32000,
                message: "imported bundle list failed",
                data: .object(["code": .string("CUSTOS_IMPORTED_BUNDLE_LIST_FAILED")])
            )
        )
        await model.reloadCustosImportedBundles()
        XCTAssertNotNil(model.custosImportedBundlesError)
        XCTAssertTrue(model.custosImportedBundles.isEmpty)

        await fake.configureImportedError(nil)
        await model.reloadCustosImportedBundles()

        XCTAssertNil(model.custosImportedBundlesError)
        XCTAssertEqual(model.custosImportedBundles.map(\.bundleSHA256), ["bundle-1"])
        XCTAssertNotNil(model.custosReceiptsStatus)
        let statusCalls = await fake.statusCallCount
        XCTAssertEqual(statusCalls, 1, "retrying imported bundles does not reload the mirror")
        let importedCalls = await fake.importedCallCount
        XCTAssertEqual(importedCalls, 3)
    }

    private static func importedBundle(
        hash: String
    ) -> CustosImportedReceiptBundleView {
        CustosImportedReceiptBundleView(
            bundleSHA256: hash,
            importedAt: "2026-12-01T10:00:00Z",
            exportedAtUnix: 1_764_600_000,
            receipts: 4,
            tombstones: 1
        )
    }

    private static func status(
        present: Bool,
        valid: Bool
    ) -> CustosReceiptMirrorStatusView {
        CustosReceiptMirrorStatusView(
            mirrorPresent: present,
            mirrorValid: valid,
            manifestStale: false,
            records: 3,
            tombstones: 1,
            headHash: "0123456789abcdef",
            dbReceipts: 3,
            dbTombstones: 1,
            pendingTombstones: 0,
            drift: 0,
            issues: []
        )
    }
}

private actor FakeCustosReceiptsRPC: CustosReceiptsRPC {
    private var status: CustosReceiptMirrorStatusView
    private var receipts: [CustosActionReceiptView]
    private var importedBundles: [CustosImportedReceiptBundleView]
    private var statusError: CoreError?
    private var listError: CoreError?
    private var importedError: CoreError?

    private(set) var statusCallCount = 0
    private(set) var listCallCount = 0
    private(set) var listLimits: [Int] = []
    private(set) var listStatuses: [String?] = []
    private(set) var importedCallCount = 0
    private(set) var importedLimits: [Int] = []

    init(
        status: CustosReceiptMirrorStatusView,
        receipts: [CustosActionReceiptView],
        importedBundles: [CustosImportedReceiptBundleView] = []
    ) {
        self.status = status
        self.receipts = receipts
        self.importedBundles = importedBundles
    }

    func configureStatusError(_ error: CoreError?) {
        statusError = error
    }

    func configureListError(_ error: CoreError?) {
        listError = error
    }

    func configureImportedError(_ error: CoreError?) {
        importedError = error
    }

    func custosReceiptsStatus() async throws -> CustosReceiptMirrorStatusView {
        statusCallCount += 1
        if let statusError {
            throw statusError
        }
        return status
    }

    func custosReceiptsList(
        limit: Int,
        status: String?
    ) async throws -> [CustosActionReceiptView] {
        listCallCount += 1
        listLimits.append(limit)
        listStatuses.append(status)
        if let listError {
            throw listError
        }
        return receipts
    }

    func custosReceiptsImportedList(
        limit: Int
    ) async throws -> [CustosImportedReceiptBundleView] {
        importedCallCount += 1
        importedLimits.append(limit)
        if let importedError {
            throw importedError
        }
        return importedBundles
    }
}
