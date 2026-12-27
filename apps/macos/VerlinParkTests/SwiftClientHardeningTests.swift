@testable import VerlinPark
import XCTest

final class SwiftClientHardeningTests: XCTestCase {
    func testSupportedLanguagesExposeImmediateLocaleAndShortLabels() {
        XCTAssertEqual(AppLanguage.english.locale.identifier, "en")
        XCTAssertEqual(AppLanguage.simplifiedChinese.locale.identifier, "zh-Hans")
        XCTAssertEqual(AppLanguage.english.shortLabel, "EN")
        XCTAssertEqual(AppLanguage.simplifiedChinese.shortLabel, "中")
        XCTAssertEqual(AppLanguage.allCases.map(\.rawValue), ["en", "zh-Hans"])
    }

    func testLocalizationResourcesContainPresenceAndDashboardKeys() {
        for key in [
            "ENABLE", "PAUSE 15M", "ENROLL FACE", "CUSTOS status",
            "Presence state", "Project selector", "Session selector",
        ] {
            XCTAssertEqual(L10n.t(key, language: .english), key)
            XCTAssertNotEqual(L10n.t(key, language: .simplifiedChinese), key)
        }
        XCTAssertEqual(L10n.format("%lld ENROLLED", language: .simplifiedChinese, 2), "已录入 2 个")
    }

    func testLocalizationResourcesContainCustosReceiptAndPolicySurfaceKeys() {
        let keys = [
            "CUSTOS receipts", "CUSTOS receipt", "CUSTOS admission",
            "Local evidence mirror", "Read-only receipt evidence",
            "Refresh CUSTOS receipt status", "Refresh CUSTOS status",
            "Receipt status filter", "Receipt window size",
            "Receipt mirror unavailable", "Receipt list unavailable",
            "Imported bundle list unavailable", "PROJECT POLICY",
            "READ-ONLY GATE MATRIX", "High-value project",
            "Save CUSTOS policy", "Unsaved changes", "No policy changes",
        ]
        for key in keys {
            XCTAssertEqual(L10n.t(key, language: .english), key)
            XCTAssertNotEqual(L10n.t(key, language: .simplifiedChinese), key, key)
        }
    }

    @MainActor
    func testDaemonEnvironmentKeepsOnlyExplicitRuntimeAndProviderSettings() {
        let filtered = DaemonController.daemonEnvironment(from: [
            "HOME": "/Users/test", "PATH": "/usr/bin",
            "VERLINPARK_DATA_DIR": "~/data", "VERLINPARK_MAX_TURNS": "25",
            "DEEPSEEK_API_KEY": "configured-provider-key",
            "UNRELATED_SECRET": "must-not-be-inherited",
            "AWS_SECRET_ACCESS_KEY": "also-excluded",
        ])
        XCTAssertEqual(filtered["HOME"], "/Users/test")
        XCTAssertEqual(filtered["VERLINPARK_MAX_TURNS"], "25")
        XCTAssertEqual(filtered["DEEPSEEK_API_KEY"], "configured-provider-key")
        XCTAssertNil(filtered["UNRELATED_SECRET"])
        XCTAssertNil(filtered["AWS_SECRET_ACCESS_KEY"])
    }

    private func event(
        session: String,
        seq: UInt64,
        type: String = "test",
        payload: JSONValue = .null
    ) -> Event {
        Event(
            sessionId: session,
            seq: seq,
            type: type,
            payload: payload,
            createdAt: "2026-12-16T00:00:00Z"
        )
    }

    // MARK: - SW-2 session transcript isolation

    @MainActor
    func testSelectSessionClearsEventsAndDetachesTerminalStateSynchronously() {
        let model = AppModel()
        model.selectedProjectID = "prj-1"
        model.selectedSessionID = "ses-a"
        model.events = [event(session: "ses-a", seq: 1)]
        model.terminalID = "term-a"
        model.terminalData = Data("old".utf8)
        model.terminalSessionID = "ses-a"
        model.consoleID = "console-a"
        model.consoleOutput = "old"

        model.selectSession("ses-b")

        XCTAssertEqual(model.selectedSessionID, "ses-b")
        XCTAssertTrue(model.events.isEmpty)
        XCTAssertNil(model.terminalID)
        XCTAssertTrue(model.terminalData.isEmpty)
        XCTAssertNil(model.terminalSessionID)
        XCTAssertNil(model.consoleID)
        XCTAssertTrue(model.consoleOutput.isEmpty)
    }

    @MainActor
    func testMergeEventsScopesToSessionAndKeysBySessionAndSeq() {
        let a1 = event(session: "ses-a", seq: 1)
        let a2 = event(session: "ses-a", seq: 2)
        let b1 = event(session: "ses-b", seq: 1)
        let b2 = event(session: "ses-b", seq: 2)
        // Per-session sequences collide across sessions; the selected session
        // must never lose its events to an old session's retained events.
        let merged = AppModel.mergeEvents([a1, a2], [b1, b2], sessionID: "ses-b")
        XCTAssertEqual(merged.map(\.sessionId), ["ses-b", "ses-b"])
        XCTAssertEqual(merged.map(\.seq), [1, 2])
        let combined = AppModel.mergeEvents([a1], [b1], sessionID: nil)
        XCTAssertEqual(combined.count, 2)
        XCTAssertEqual(Set(combined.map(\.id)), Set([a1.id, b1.id]))
    }

    @MainActor
    func testRefreshPlanTaskStatusesOnlyUsesSelectedSessionEvents() {
        let model = AppModel()
        model.selectedSessionID = "ses-b"
        model.events = [
            event(
                session: "ses-a",
                seq: 1,
                type: "plan_task.started",
                payload: .object(["task_id": .string("task-a")])
            ),
            event(
                session: "ses-b",
                seq: 1,
                type: "plan_task.started",
                payload: .object(["task_id": .string("task-b")])
            ),
        ]
        model.refreshPlanTaskStatuses()
        XCTAssertEqual(model.planTaskStatuses["task-b"], "running")
        XCTAssertNil(model.planTaskStatuses["task-a"])
    }

    // MARK: - SW-4 approval notice redaction

    @MainActor
    func testApprovalNoticeDetailNeverPersistsCommandsQueriesOrFullURLs() {
        let command = "curl -H \"Authorization: Bearer supersecret-token\" https://api.example.test/v1"
        let commandDetail = AppModel.approvalNoticeDetail(
            tool: "shell",
            agent: "Worker",
            risk: "host_state",
            input: .object(["command": .string(command)])
        )
        XCTAssertFalse(commandDetail.contains("supersecret-token"))
        XCTAssertFalse(commandDetail.contains("Bearer"))
        XCTAssertFalse(commandDetail.contains("curl"))
        XCTAssertTrue(commandDetail.contains("shell"))
        XCTAssertTrue(commandDetail.contains("host state"))

        let url = "https://example.test/callback?token=querysecret"
        let urlDetail = AppModel.approvalNoticeDetail(
            tool: "fetch_url",
            agent: "Leader",
            risk: "external",
            input: .object(["url": .string(url)])
        )
        XCTAssertFalse(urlDetail.contains("querysecret"))
        XCTAssertFalse(urlDetail.contains("callback"))
        XCTAssertTrue(urlDetail.contains("example.test"))

        let queryDetail = AppModel.approvalNoticeDetail(
            tool: "data_query",
            agent: "Leader",
            risk: "external",
            input: .object(["query": .string("SELECT * FROM secrets WHERE password = 'querysecret'")])
        )
        XCTAssertFalse(queryDetail.contains("querysecret"))
        XCTAssertFalse(queryDetail.contains("SELECT"))

        let pathDetail = AppModel.approvalNoticeDetail(
            tool: "write_file",
            agent: "Worker",
            risk: "workspace_write",
            input: .object(["path": .string("/Users/alice/private-project/Sources/App.swift")])
        )
        XCTAssertTrue(pathDetail.contains("App.swift"))
        XCTAssertFalse(pathDetail.contains("alice"))
        XCTAssertFalse(pathDetail.contains("/Users/"))
    }

    // MARK: - SW-13 pending notification actions

    func testPendingNotificationDecisionsRoundTripAndClear() throws {
        let suite = "verlinpark.tests.notifier.\(UUID().uuidString)"
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }
        SystemNotifier.recordPendingDecision(approvalID: "apr-2", approved: false, defaults: defaults)
        SystemNotifier.recordPendingDecision(approvalID: "apr-1", approved: true, defaults: defaults)
        let decisions = SystemNotifier.takePendingDecisions(defaults: defaults)
        XCTAssertEqual(decisions.map(\.approvalID), ["apr-1", "apr-2"])
        XCTAssertEqual(decisions.map(\.approved), [true, false])
        XCTAssertTrue(SystemNotifier.takePendingDecisions(defaults: defaults).isEmpty)

        SystemNotifier.recordPendingOpenSession("ses-1", defaults: defaults)
        XCTAssertEqual(SystemNotifier.takePendingOpenSession(defaults: defaults), "ses-1")
        XCTAssertNil(SystemNotifier.takePendingOpenSession(defaults: defaults))
    }

    // MARK: - SW-17 socket timeout conversion

    func testSocketTimeoutValuePreservesFractionalMicroseconds() {
        let quarter = CustosUnixSocketClient.timeoutValue(0.25)
        XCTAssertEqual(quarter.tv_sec, 0)
        XCTAssertEqual(quarter.tv_usec, 250_000)
        let fractional = CustosUnixSocketClient.timeoutValue(1.9)
        XCTAssertEqual(fractional.tv_sec, 1)
        XCTAssertEqual(fractional.tv_usec, 900_000)
        let tiny = CustosUnixSocketClient.timeoutValue(0.0001)
        XCTAssertEqual(tiny.tv_sec, 0)
        XCTAssertGreaterThan(tiny.tv_usec, 0, "a zero timeval on Darwin means block forever")
        let whole = CustosUnixSocketClient.timeoutValue(5)
        XCTAssertEqual(whole.tv_sec, 5)
        XCTAssertGreaterThanOrEqual(whole.tv_usec, 1)
        XCTAssertLessThan(whole.tv_usec, 1_000_000)
    }

    // MARK: - Models / projection safety

    func testProgramMilestoneCountsEmptyDecodesAndHasZeroCounts() {
        XCTAssertEqual(ProgramMilestoneCounts.empty, ProgramMilestoneCounts())
        XCTAssertEqual(ProgramMilestoneCounts.empty.pending, 0)
        XCTAssertEqual(ProgramMilestoneCounts.empty.completed, 0)
    }

    func testAgentInfoDecodesOptionalMaxTurns() throws {
        let json = Data(
            """
            {
              "configured": true,
              "provider": "openai-compatible",
              "model": "test",
              "base_url": "http://127.0.0.1:1/v1",
              "role_models": {"leader": {}, "manager": {}, "worker": {}, "verifier": {}, "labour": {}},
              "context_window": 128000,
              "max_turns": 12,
              "approval_mode": "smart"
            }
            """.utf8
        )
        let info = try JSONDecoder().decode(AgentInfo.self, from: json)
        XCTAssertEqual(info.contextWindow, 128_000)
        XCTAssertEqual(info.maxTurns, 12)

        let legacy = Data(
            """
            {
              "configured": false,
              "role_models": {"leader": {}, "manager": {}, "worker": {}, "verifier": {}, "labour": {}}
            }
            """.utf8
        )
        let decoded = try JSONDecoder().decode(AgentInfo.self, from: legacy)
        XCTAssertNil(decoded.maxTurns)
    }
}
