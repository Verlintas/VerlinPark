import Foundation
@testable import VerlinPark
import XCTest

final class CustosSetupModelTests: XCTestCase {
    @MainActor
    func testLoadSeedsDraftFromDaemonStatus() async {
        let policy = ProjectCustosPolicyView(highValue: false, largePlanThreshold: 40)
        let fake = FakeCustosSetupRPC(status: Self.status(policy: policy))
        let model = AppModel(custosSetupRPC: fake)
        model.selectedProjectID = "project-1"

        await model.loadCustosStatus()

        XCTAssertEqual(model.custosStatusProjectID, "project-1")
        XCTAssertEqual(model.custosStatus?.tierDisplayLabel, "OBSERVER")
        XCTAssertEqual(model.custosStatus?.policy, policy)
        XCTAssertEqual(model.custosDraft.largePlanThresholdText, "40")
        XCTAssertFalse(model.custosDraft.hasChanges)
        XCTAssertNil(model.custosStatusError)
        XCTAssertNil(model.custosSaveError)
        let calls = await fake.statusCalls
        XCTAssertEqual(calls, ["project-1"])
    }

    @MainActor
    func testSaveSendsBoundedPolicyAndRefreshesGateMatrix() async {
        let fake = FakeCustosSetupRPC(status: Self.status(policy: ProjectCustosPolicyView()))
        let model = AppModel(custosSetupRPC: fake)
        model.selectedProjectID = "project-1"
        await model.loadCustosStatus()

        model.custosDraft.highValue = true
        model.custosDraft.largePlanThresholdText = " 12 "
        model.custosDraft.observerUnattendedAck = true

        let saved = await model.saveCustosPolicy()

        XCTAssertTrue(saved)
        let payloads = await fake.saveCalls
        XCTAssertEqual(payloads.count, 1)
        let payload = payloads[0]
        XCTAssertTrue(payload.highValue)
        XCTAssertEqual(payload.largePlanThreshold, 12)
        XCTAssertTrue(payload.observerUnattendedAck)
        XCTAssertNotNil(payload.observerAckAt)
        XCTAssertTrue(payload.observerAckAt?.hasSuffix("Z") == true)

        let statusCalls = await fake.statusCalls
        XCTAssertEqual(statusCalls, ["project-1", "project-1"])
        XCTAssertEqual(model.custosStatus?.policy?.largePlanThreshold, 12)
        XCTAssertEqual(model.custosStatus?.policy?.highValue, true)
        XCTAssertNil(model.custosSaveError)
        XCTAssertNil(model.custosStatusMessage)
        XCTAssertTrue(model.custosSaveNotice?.contains("Gate matrix refreshed") == true)
        XCTAssertFalse(model.custosDraft.hasChanges)
    }

    @MainActor
    func testInvalidThresholdNeverCallsDaemonAndShowsTypedError() async {
        let fake = FakeCustosSetupRPC(status: Self.status(policy: ProjectCustosPolicyView()))
        let model = AppModel(custosSetupRPC: fake)
        model.selectedProjectID = "project-1"
        await model.loadCustosStatus()

        model.custosDraft.largePlanThresholdText = "1001"
        let saved = await model.saveCustosPolicy()

        XCTAssertFalse(saved)
        XCTAssertEqual(model.custosSaveError?.code, "CUSTOS_THRESHOLD_INVALID")
        XCTAssertNil(model.custosSaveNotice)
        XCTAssertNotNil(model.custosStatus)
        let calls = await fake.saveCalls
        XCTAssertTrue(calls.isEmpty)
        let statusCalls = await fake.statusCalls
        XCTAssertEqual(statusCalls, ["project-1"], "validation fails before any refresh")
    }

    @MainActor
    func testSaveRPCErrorKeepsDraftAndShowsDaemonCode() async {
        let fake = FakeCustosSetupRPC(status: Self.status(policy: ProjectCustosPolicyView()))
        await fake.configure(
            saveError: .rpc(
                code: -32000,
                message: "large_plan_threshold must be between 1 and 1000",
                data: .object([
                    "code": .string("INVALID_ARGUMENT"),
                    "hint": .string("use a value in range"),
                ])
            )
        )
        let model = AppModel(custosSetupRPC: fake)
        model.selectedProjectID = "project-1"
        await model.loadCustosStatus()

        model.custosDraft.highValue = true
        let saved = await model.saveCustosPolicy()

        XCTAssertFalse(saved)
        XCTAssertEqual(model.custosSaveError?.code, "INVALID_ARGUMENT")
        XCTAssertEqual(model.custosSaveError?.hint, "use a value in range")
        XCTAssertNil(model.custosSaveNotice)
        XCTAssertTrue(model.custosDraft.highValue)
        XCTAssertNotNil(model.custosStatus)
        let saveCalls = await fake.saveCalls
        XCTAssertEqual(saveCalls.count, 1)
        let statusCalls = await fake.statusCalls
        XCTAssertEqual(statusCalls, ["project-1"], "a failed save does not refresh or claim success")
    }

    @MainActor
    func testStatusLoadErrorClearsTierInsteadOfShowingStaleData() async {
        let fake = FakeCustosSetupRPC(status: Self.status(policy: ProjectCustosPolicyView()))
        await fake.configure(
            statusError: .rpc(
                code: -32000,
                message: "project not found",
                data: .object(["code": .string("NOT_FOUND")])
            )
        )
        let model = AppModel(custosSetupRPC: fake)
        model.selectedProjectID = "project-1"

        await model.loadCustosStatus()

        XCTAssertNil(model.custosStatus)
        XCTAssertEqual(model.custosStatusError?.code, "NOT_FOUND")
        XCTAssertTrue(model.custosStatusMessage?.contains("NOT_FOUND") == true)
        XCTAssertNil(model.custosDraft.loadedPolicy)
    }

    @MainActor
    func testStatusForAnotherProjectIsRejected() async {
        let fake = FakeCustosSetupRPC(
            status: Self.status(policy: ProjectCustosPolicyView(), projectID: "project-other")
        )
        let model = AppModel(custosSetupRPC: fake)
        model.selectedProjectID = "project-1"

        await model.loadCustosStatus()

        XCTAssertNil(model.custosStatus)
        XCTAssertEqual(model.custosStatusError?.code, "INVALID_CUSTOS_RESPONSE")
        XCTAssertTrue(model.custosStatusMessage?.contains("different project") == true)
    }

    @MainActor
    func testPolicyForAnotherProjectIsNotApplied() async {
        let fake = FakeCustosSetupRPC(status: Self.status(policy: ProjectCustosPolicyView()))
        await fake.configure(
            saveResult: ProjectCustosPolicyResultView(
                projectID: "project-other",
                policy: ProjectCustosPolicyView(highValue: true),
                updatedAt: "2026-11-29T13:00:00Z"
            )
        )
        let model = AppModel(custosSetupRPC: fake)
        model.selectedProjectID = "project-1"
        await model.loadCustosStatus()
        model.custosDraft.highValue = true

        let saved = await model.saveCustosPolicy()

        XCTAssertFalse(saved)
        XCTAssertEqual(model.custosSaveError?.code, "INVALID_CUSTOS_RESPONSE")
        XCTAssertEqual(model.custosStatus?.policy?.highValue, false)
        XCTAssertTrue(model.custosDraft.highValue)
    }

    @MainActor
    func testSaveSucceedsButRefreshFailureIsReportedHonestly() async {
        let fake = FakeCustosSetupRPC(status: Self.status(policy: ProjectCustosPolicyView()))
        let model = AppModel(custosSetupRPC: fake)
        model.selectedProjectID = "project-1"
        await model.loadCustosStatus()

        await fake.configure(
            statusError: .rpc(
                code: -32000,
                message: "status projection unavailable",
                data: .object(["code": .string("CUSTOS_STATUS_FAILED")])
            )
        )
        model.custosDraft.highValue = true

        let saved = await model.saveCustosPolicy()

        XCTAssertTrue(saved, "the daemon accepted the policy")
        XCTAssertNil(model.custosSaveError)
        XCTAssertTrue(model.custosSaveNotice?.contains("Policy saved") == true)
        XCTAssertNil(model.custosStatus, "no stale tier is shown after a failed refresh")
        XCTAssertEqual(model.custosStatusError?.code, "CUSTOS_STATUS_FAILED")
        XCTAssertTrue(
            model.custosStatusMessage?.contains("Policy saved, but status refresh failed") == true
        )
    }

    @MainActor
    func testAcknowledgementOffClearsTimestampAndRecordsNewTimestamp() async throws {
        let acknowledged = ProjectCustosPolicyView(
            highValue: false,
            largePlanThreshold: 25,
            observerUnattendedAck: true,
            observerAckAt: "2026-11-01T09:00:00Z"
        )
        let fake = FakeCustosSetupRPC(status: Self.status(policy: acknowledged))
        let model = AppModel(custosSetupRPC: fake)
        model.selectedProjectID = "project-1"
        await model.loadCustosStatus()

        model.custosDraft.observerUnattendedAck = false
        XCTAssertTrue(model.custosDraft.acknowledgementWillClear)
        let saved = await model.saveCustosPolicy()
        XCTAssertTrue(saved)
        let calls = await fake.saveCalls
        let cleared = try XCTUnwrap(calls.last)
        XCTAssertFalse(cleared.observerUnattendedAck)
        XCTAssertNil(cleared.observerAckAt)
    }

    @MainActor
    func testExistingAcknowledgementTimestampIsPreservedForUnrelatedEdit() async throws {
        let acknowledged = ProjectCustosPolicyView(
            highValue: false,
            largePlanThreshold: 25,
            observerUnattendedAck: true,
            observerAckAt: "2026-11-01T09:00:00Z"
        )
        let fake = FakeCustosSetupRPC(status: Self.status(policy: acknowledged))
        let model = AppModel(custosSetupRPC: fake)
        model.selectedProjectID = "project-1"
        await model.loadCustosStatus()

        model.custosDraft.highValue = true
        let saved = await model.saveCustosPolicy()

        XCTAssertTrue(saved)
        let calls = await fake.saveCalls
        let payload = try XCTUnwrap(calls.last)
        XCTAssertTrue(payload.highValue)
        XCTAssertTrue(payload.observerUnattendedAck)
        XCTAssertEqual(payload.observerAckAt, "2026-11-01T09:00:00Z")
    }

    @MainActor
    func testNoChangesDoesNotCallDaemon() async {
        let fake = FakeCustosSetupRPC(status: Self.status(policy: ProjectCustosPolicyView()))
        let model = AppModel(custosSetupRPC: fake)
        model.selectedProjectID = "project-1"
        await model.loadCustosStatus()

        let saved = await model.saveCustosPolicy()

        XCTAssertTrue(saved)
        XCTAssertTrue(model.custosSaveNotice?.contains("No CUSTOS policy changes") == true)
        let calls = await fake.saveCalls
        XCTAssertTrue(calls.isEmpty)
    }

    @MainActor
    func testSelectionChangeClearsCustosState() async {
        let fake = FakeCustosSetupRPC(status: Self.status(policy: ProjectCustosPolicyView()))
        let model = AppModel(custosSetupRPC: fake)
        model.selectedProjectID = "project-1"
        await model.loadCustosStatus()
        XCTAssertNotNil(model.custosStatus)

        model.selectProject("project-2")

        XCTAssertNil(model.custosStatus)
        XCTAssertNil(model.custosStatusProjectID)
        XCTAssertNil(model.custosStatusError)
        XCTAssertNil(model.custosDraft.loadedPolicy)
    }

    private static func status(
        policy: ProjectCustosPolicyView,
        projectID: String = "project-1"
    ) -> ProjectCustosStatusView {
        ProjectCustosStatusView(
            projectID: projectID,
            tier: .observer,
            tierLabel: "observer",
            policy: policy,
            policyUpdatedAt: nil,
            markerPath: "/Library/Application Support/VerlinParkCustos/public/advanced.json",
            markerRequireRootOwner: true,
            markerPresent: false,
            markerValid: false,
            gates: [
                CustosGateRowView(
                    reason: "unattended",
                    applies: true,
                    decision: .requireObserverAcknowledgement,
                    code: "CUSTOS_OBSERVER_ACK_REQUIRED",
                    message: "Unattended work needs an acknowledgement or Advanced."
                ),
                CustosGateRowView(
                    reason: "high_value_project",
                    applies: false,
                    decision: .allow,
                    code: nil,
                    message: "Does not apply."
                ),
            ]
        )
    }
}

private actor FakeCustosSetupRPC: CustosSetupRPC {
    private var status: ProjectCustosStatusView
    private var statusError: CoreError?
    private var saveError: CoreError?
    private var saveResult: ProjectCustosPolicyResultView?

    private(set) var statusCalls: [String] = []
    private(set) var saveCalls: [ProjectCustosPolicyView] = []
    private(set) var saveProjectIDs: [String] = []

    init(status: ProjectCustosStatusView) {
        self.status = status
    }

    func configure(statusError: CoreError?) {
        self.statusError = statusError
    }

    func configure(saveError: CoreError?) {
        self.saveError = saveError
    }

    func configure(saveResult: ProjectCustosPolicyResultView?) {
        self.saveResult = saveResult
    }

    func projectCustosStatus(projectID: String) async throws -> ProjectCustosStatusView {
        statusCalls.append(projectID)
        if let statusError {
            throw statusError
        }
        return status
    }

    func projectCustosPolicy(projectID: String) async throws -> ProjectCustosPolicyResultView {
        ProjectCustosPolicyResultView(
            projectID: projectID,
            policy: status.policy ?? ProjectCustosPolicyView(),
            updatedAt: status.policyUpdatedAt
        )
    }

    func setProjectCustosPolicy(
        projectID: String,
        policy: ProjectCustosPolicyView
    ) async throws -> ProjectCustosPolicyResultView {
        saveCalls.append(policy)
        saveProjectIDs.append(projectID)
        if let saveError {
            throw saveError
        }
        let result = saveResult
            ?? ProjectCustosPolicyResultView(
                projectID: projectID,
                policy: policy,
                updatedAt: "2026-11-29T13:00:00Z"
            )
        if result.projectID == status.projectID {
            status = status.replacingPolicy(result.policy, updatedAt: result.updatedAt)
        }
        return result
    }
}
