import Foundation
@testable import VerlinPark
import XCTest

final class ClaimDetailTests: XCTestCase {
    private let decoder = JSONDecoder()

    // MARK: - Check decoding

    func testDecodesFullClaimCheck() throws {
        let result = try decodeCheck(
            """
            {
              "claim_id": "claim-1",
              "source_id": "src-1",
              "checked": true,
              "found": true,
              "quote_chars": 21,
              "scanned_chars": 1234,
              "chunks_scanned": 2,
              "total_chunks": 10,
              "first_chunk_no": 4,
              "truncated": false,
              "reason": "exact_match",
              "warnings": ["exact per-chunk substring check", "presence is not truth"]
            }
            """
        )

        XCTAssertEqual(result.claimID, "claim-1")
        XCTAssertEqual(result.sourceID, "src-1")
        XCTAssertTrue(result.checked)
        XCTAssertEqual(result.found, true)
        XCTAssertEqual(result.quoteChars, 21)
        XCTAssertEqual(result.scannedChars, 1234)
        XCTAssertEqual(result.chunksScanned, 2)
        XCTAssertEqual(result.totalChunks, 10)
        XCTAssertEqual(result.firstChunkNo, 4)
        XCTAssertFalse(result.truncated)
        XCTAssertEqual(result.reason, "exact_match")
        XCTAssertEqual(result.reasonKind, .exactMatch)
        XCTAssertEqual(result.reasonLabel, "Exact match")
        XCTAssertEqual(result.outcomeLabel, "Found")
        XCTAssertEqual(result.scanLabel, "1234 chars · 2/10 chunks")
        XCTAssertEqual(result.firstChunkLabel, "Chunk 4")
        XCTAssertEqual(result.warnings.count, 2)
    }

    func testLegacyClaimCheckDefaultsAndNullFound() throws {
        let result = try decodeCheck(#"{"claim_id": "claim-legacy"}"#)

        XCTAssertEqual(result.claimID, "claim-legacy")
        XCTAssertNil(result.sourceID)
        XCTAssertFalse(result.checked)
        XCTAssertNil(result.found)
        XCTAssertEqual(result.quoteChars, 0)
        XCTAssertEqual(result.scannedChars, 0)
        XCTAssertEqual(result.chunksScanned, 0)
        XCTAssertEqual(result.totalChunks, 0)
        XCTAssertNil(result.firstChunkNo)
        XCTAssertFalse(result.truncated)
        XCTAssertEqual(result.reason, "")
        XCTAssertEqual(result.reasonKind, .unknown)
        XCTAssertEqual(result.reasonLabel, "Unknown reason")
        XCTAssertEqual(result.outcomeLabel, "Not checked")
        XCTAssertEqual(result.firstChunkLabel, "No matching chunk")
        XCTAssertTrue(result.warnings.isEmpty)
    }

    func testNegativeCheckCountersClampAndNullFoundIsUndetermined() throws {
        let result = try decodeCheck(
            """
            {
              "claim_id": "claim-1",
              "checked": true,
              "found": null,
              "quote_chars": -5,
              "scanned_chars": -10,
              "chunks_scanned": -2,
              "total_chunks": -3,
              "first_chunk_no": -2,
              "truncated": true,
              "reason": "truncated",
              "warnings": []
            }
            """
        )

        XCTAssertNil(result.found)
        XCTAssertEqual(result.quoteChars, 0)
        XCTAssertEqual(result.scannedChars, 0)
        XCTAssertEqual(result.chunksScanned, 0)
        XCTAssertEqual(result.totalChunks, 0)
        XCTAssertNil(result.firstChunkNo)
        XCTAssertTrue(result.truncated)
        XCTAssertEqual(result.reasonKind, .truncated)
        XCTAssertEqual(result.reasonLabel, "Scan truncated")
        XCTAssertEqual(result.outcomeLabel, "Undetermined")
        XCTAssertTrue(result.outcomeDetail.contains("truncated"))
        XCTAssertFalse(result.outcomeLabel == "Not found")
    }

    func testCheckReasonLabelsAndUnknownPreservation() {
        XCTAssertEqual(ClaimQuoteCheckReason.exactMatch.label, "Exact match")
        XCTAssertEqual(ClaimQuoteCheckReason.exactMatchNotFound.label, "Quote not found")
        XCTAssertEqual(ClaimQuoteCheckReason.noQuote.label, "No quote")
        XCTAssertEqual(ClaimQuoteCheckReason.noSourceID.label, "No local source")
        XCTAssertEqual(ClaimQuoteCheckReason.sourceMissing.label, "Source missing")
        XCTAssertEqual(ClaimQuoteCheckReason.sourceHasNoChunks.label, "Source has no chunks")
        XCTAssertEqual(ClaimQuoteCheckReason.truncated.label, "Scan truncated")
        XCTAssertEqual(ClaimQuoteCheckReason.unknown.label, "Unknown reason")
        XCTAssertEqual(ClaimQuoteCheckReason.kind(raw: "EXACT_MATCH"), .exactMatch)
        XCTAssertEqual(ClaimQuoteCheckReason.kind(raw: "source_missing"), .sourceMissing)

        let unknown = ProjectClaimCheckResult(
            checked: true,
            found: false,
            reason: "some_new_reason"
        )
        XCTAssertEqual(unknown.reasonKind, .unknown)
        XCTAssertEqual(unknown.reasonLabel, "Some New Reason")
        XCTAssertEqual(unknown.outcomeLabel, "Not found")
    }

    // MARK: - History decoding

    func testDecodesFullClaimHistory() throws {
        let result = try decodeHistory(
            """
            {
              "claim_id": "claim-1",
              "project_id": "project-1",
              "events": [
                {
                  "id": 9,
                  "claim_id": "claim-1",
                  "project_id": "project-1",
                  "kind": "verified",
                  "payload": {"valid_until": "2027-01-01", "note": "operator check"},
                  "created_at": "2026-12-07T10:00:00Z"
                },
                {
                  "id": 3,
                  "claim_id": "claim-1",
                  "project_id": "project-1",
                  "kind": "created",
                  "payload": {
                    "key": "cache.ttl",
                    "source_id": "src-1",
                    "confidence": "high",
                    "quote_sha256": "abc123"
                  },
                  "created_at": "2026-12-06T10:00:00Z"
                }
              ],
              "truncated": true
            }
            """
        )

        XCTAssertEqual(result.claimID, "claim-1")
        XCTAssertEqual(result.projectID, "project-1")
        XCTAssertEqual(result.events.count, 2)
        XCTAssertTrue(result.truncated)

        let verified = try XCTUnwrap(result.events.first)
        XCTAssertEqual(verified.id, 9)
        XCTAssertEqual(verified.kind, "verified")
        XCTAssertEqual(verified.kindKind, .verified)
        XCTAssertEqual(verified.kindLabel, "Verified")
        XCTAssertEqual(verified.timeLabel, "2026-12-07T10:00:00Z")
        XCTAssertTrue(verified.metadataSummary().contains("note=operator check"))
        XCTAssertTrue(verified.metadataSummary().contains("valid_until=2027-01-01"))

        let created = try XCTUnwrap(result.events.last)
        XCTAssertEqual(created.kindKind, .created)
        XCTAssertEqual(created.kindLabel, "Created")
        XCTAssertTrue(created.metadataSummary().contains("key=cache.ttl"))
        XCTAssertTrue(created.metadataSummary().contains("quote_sha256=abc123"))
        XCTAssertEqual(result.newestFirst().map(\.id), [9, 3])
    }

    func testLegacyClaimHistoryDefaults() throws {
        let result = try decodeHistory(
            """
            {
              "claim_id": "claim-1",
              "events": [
                {"id": -4, "kind": "created", "created_at": "2026-12-06T10:00:00Z"}
              ]
            }
            """
        )

        XCTAssertEqual(result.claimID, "claim-1")
        XCTAssertEqual(result.projectID, "")
        XCTAssertFalse(result.truncated)
        let event = try XCTUnwrap(result.events.first)
        XCTAssertEqual(event.id, 0, "negative ids clamp to zero")
        XCTAssertEqual(event.claimID, "")
        XCTAssertEqual(event.projectID, "")
        XCTAssertEqual(event.kind, "created")
        XCTAssertEqual(event.payload, .object([:]))
        XCTAssertEqual(event.metadataSummary(), "no metadata")
        XCTAssertEqual(event.timeLabel, "2026-12-06T10:00:00Z")
    }

    func testLegacyClaimHistoryWithoutEventsIsEmpty() throws {
        let result = try decodeHistory(#"{"claim_id": "claim-1"}"#)

        XCTAssertEqual(result.claimID, "claim-1")
        XCTAssertEqual(result.projectID, "")
        XCTAssertTrue(result.events.isEmpty)
        XCTAssertFalse(result.truncated)
        XCTAssertTrue(result.newestFirst().isEmpty)
    }

    func testHistoryKindLabelsAndUnknownPreservation() throws {
        XCTAssertEqual(ClaimHistoryEventKind.created.label, "Created")
        XCTAssertEqual(ClaimHistoryEventKind.verified.label, "Verified")
        XCTAssertEqual(ClaimHistoryEventKind.superseded.label, "Superseded")
        XCTAssertEqual(ClaimHistoryEventKind.supersedes.label, "Supersedes")
        XCTAssertEqual(ClaimHistoryEventKind.archived.label, "Archived")
        XCTAssertEqual(ClaimHistoryEventKind.unknown.label, "Unknown event")
        XCTAssertEqual(ClaimHistoryEventKind.kind(raw: "CREATED"), .created)

        let event = try decodeHistory(
            """
            {"events": [{"id": 1, "kind": "reopened", "payload": {"note": "x"}}]}
            """
        ).events.first
        let unknown = try XCTUnwrap(event)
        XCTAssertEqual(unknown.kindKind, .unknown)
        XCTAssertEqual(unknown.kindLabel, "Reopened")
        XCTAssertEqual(unknown.timeLabel, "Unknown time")
        XCTAssertTrue(unknown.kindKind.detail.contains("does not recognize"))
    }

    func testHistoryNewestFirstAndRequestLimitClamp() {
        let events = (1 ... 60).map { id in
            ProjectClaimHistoryEvent(id: id, kind: "created", createdAt: "2026-12-01T00:00:00Z")
        }
        let result = ProjectClaimHistoryResult(events: events)

        XCTAssertEqual(result.newestFirst().count, 50)
        XCTAssertEqual(result.newestFirst().first?.id, 60)
        XCTAssertEqual(result.newestFirst().last?.id, 11)
        XCTAssertEqual(result.newestFirst(limit: 0).count, 1)
        XCTAssertEqual(result.newestFirst(limit: 500).count, 60)

        XCTAssertEqual(ClaimHistoryRequestLimit.clamp(0), 1)
        XCTAssertEqual(ClaimHistoryRequestLimit.clamp(1), 1)
        XCTAssertEqual(ClaimHistoryRequestLimit.clamp(50), 50)
        XCTAssertEqual(ClaimHistoryRequestLimit.clamp(200), 200)
        XCTAssertEqual(ClaimHistoryRequestLimit.clamp(201), 200)
        XCTAssertEqual(ClaimHistoryRequestLimit.detailLimit, 50)
    }

    // MARK: - AppModel detail loading

    @MainActor
    func testOpeningDetailStartsNoReadUntilHistoryOrCheck() async {
        let claim = makeClaim()
        let fake = FakeClaimDetailRPC(
            listResults: ["project-1": makeList(claims: [claim])],
            checkResults: ["claim-1": makeCheck(claimID: "claim-1")],
            historyResults: ["claim-1": makeHistory(claimID: "claim-1")]
        )
        let model = makeModel(fake)
        await model.loadClaimLedger()
        let before = await fake.calls
        XCTAssertEqual(before.count, 1)

        model.openClaimDetail(claim)

        XCTAssertEqual(model.selectedClaimID, "claim-1")
        XCTAssertEqual(model.claimDetailSelection?.claim.id, "claim-1")
        XCTAssertNil(model.claimDetailCheck)
        XCTAssertNil(model.claimDetailHistory)
        XCTAssertFalse(model.claimDetailCheckLoaded)
        XCTAssertFalse(model.claimDetailHistoryLoaded)
        let after = await fake.calls
        XCTAssertEqual(after.count, 1, "opening the sheet is state-only; views decide when to read")
    }

    @MainActor
    func testLoadsHistoryAndCheckExplicitly() async {
        let claim = makeClaim()
        let fake = FakeClaimDetailRPC(
            listResults: ["project-1": makeList(claims: [claim])],
            checkResults: [
                "claim-1": makeCheck(
                    claimID: "claim-1",
                    found: true,
                    firstChunkNo: 3,
                    reason: "exact_match"
                ),
            ],
            historyResults: [
                "claim-1": makeHistory(
                    claimID: "claim-1",
                    events: [
                        ProjectClaimHistoryEvent(id: 1, kind: "created", createdAt: "t1"),
                        ProjectClaimHistoryEvent(id: 2, kind: "verified", createdAt: "t2"),
                    ],
                    truncated: true
                ),
            ]
        )
        let model = makeModel(fake)
        await model.loadClaimLedger()
        model.openClaimDetail(claim)

        await model.loadClaimDetailHistory()
        XCTAssertTrue(model.claimDetailHistoryLoaded)
        XCTAssertFalse(model.claimDetailHistoryBusy)
        XCTAssertEqual(model.claimDetailHistory?.events.map(\.id), [2, 1])
        XCTAssertEqual(model.claimDetailHistory?.truncated, true)
        XCTAssertNil(model.claimDetailHistoryError)

        let calls = await fake.calls
        XCTAssertEqual(calls.filter { $0 == .history(claimID: "claim-1", limit: 50) }.count, 1)

        await model.runClaimDetailCheck()
        XCTAssertTrue(model.claimDetailCheckLoaded)
        XCTAssertFalse(model.claimDetailCheckBusy)
        XCTAssertEqual(model.claimDetailCheck?.found, true)
        XCTAssertEqual(model.claimDetailCheck?.outcomeLabel, "Found")
        XCTAssertNil(model.claimDetailCheckError)
        XCTAssertEqual(model.claimDetailCheck?.firstChunkNo, 3)
    }

    @MainActor
    func testRepeatedHistoryLoadWithoutForceUsesLoadedState() async {
        let claim = makeClaim()
        let fake = FakeClaimDetailRPC(
            listResults: ["project-1": makeList(claims: [claim])],
            historyResults: ["claim-1": makeHistory(claimID: "claim-1")]
        )
        let model = makeModel(fake)
        await model.loadClaimLedger()
        model.openClaimDetail(claim)

        await model.loadClaimDetailHistory()
        await model.loadClaimDetailHistory()
        var calls = await fake.calls
        XCTAssertEqual(calls.filter { $0 == .history(claimID: "claim-1", limit: 50) }.count, 1)

        await model.loadClaimDetailHistory(force: true)
        calls = await fake.calls
        XCTAssertEqual(calls.filter { $0 == .history(claimID: "claim-1", limit: 50) }.count, 2)
    }

    @MainActor
    func testCheckFailureKeepsTheClaimList() async {
        let claims = [makeClaim(id: "claim-1"), makeClaim(id: "claim-2", key: "other.key")]
        let fake = FakeClaimDetailRPC(
            listResults: [
                "project-1": makeList(
                    claims: claims,
                    counts: ClaimLedgerCounts(total: 2, active: 2, unverified: 1)
                ),
            ]
        )
        let model = makeModel(fake)
        await model.loadClaimLedger()
        model.openClaimDetail(claims[0])
        await fake.setCheckError(
            .rpc(
                code: -32000,
                message: "quote check failed",
                data: .object(["code": .string("CLAIM_CHECK_FAILED")])
            )
        )

        await model.runClaimDetailCheck()

        XCTAssertEqual(model.claimLedgerEntries.map(\.id), ["claim-1", "claim-2"])
        XCTAssertEqual(model.claimLedgerCounts.total, 2)
        XCTAssertEqual(model.claimLedgerCounts.active, 2)
        XCTAssertNil(model.claimLedgerError)
        XCTAssertTrue(model.claimLedgerLoaded)
        XCTAssertEqual(model.selectedProjectID, "project-1")

        XCTAssertNil(model.claimDetailCheck)
        XCTAssertTrue(model.claimDetailCheckLoaded)
        XCTAssertFalse(model.claimDetailCheckBusy)
        XCTAssertEqual(model.claimDetailCheckError?.code, "CLAIM_CHECK_FAILED")
        XCTAssertEqual(model.claimDetailCheckError?.message, "quote check failed")
        XCTAssertFalse(model.claimDetailCheckError?.methodUnavailable == true)
    }

    @MainActor
    func testHistoryFailureKeepsTheClaimList() async {
        let claim = makeClaim()
        let fake = FakeClaimDetailRPC(
            listResults: [
                "project-1": makeList(
                    claims: [claim],
                    counts: ClaimLedgerCounts(total: 1, active: 1, unverified: 1)
                ),
            ]
        )
        let model = makeModel(fake)
        await model.loadClaimLedger()
        model.openClaimDetail(claim)
        await fake.setHistoryError(
            .rpc(
                code: -32000,
                message: "history failed",
                data: .object(["code": .string("CLAIM_HISTORY_FAILED")])
            )
        )

        await model.loadClaimDetailHistory()

        XCTAssertEqual(model.claimLedgerEntries.map(\.id), ["claim-1"])
        XCTAssertEqual(model.claimLedgerCounts.total, 1)
        XCTAssertNil(model.claimLedgerError)
        XCTAssertTrue(model.claimLedgerLoaded)

        XCTAssertNil(model.claimDetailHistory)
        XCTAssertTrue(model.claimDetailHistoryLoaded)
        XCTAssertFalse(model.claimDetailHistoryBusy)
        XCTAssertEqual(model.claimDetailHistoryError?.code, "CLAIM_HISTORY_FAILED")
        XCTAssertFalse(model.claimDetailHistoryError?.methodUnavailable == true)
    }

    @MainActor
    func testMethodNotFoundDegradesToUnavailable() async {
        let claim = makeClaim()
        let fake = FakeClaimDetailRPC(
            listResults: ["project-1": makeList(claims: [claim])],
            checkError: .rpc(code: -32601, message: "method not found", data: nil),
            historyError: .rpc(code: -32601, message: "method not found", data: nil)
        )
        let model = makeModel(fake)
        await model.loadClaimLedger()
        model.openClaimDetail(claim)

        await model.loadClaimDetailHistory()
        await model.runClaimDetailCheck()

        XCTAssertTrue(model.claimDetailHistoryError?.methodUnavailable == true)
        XCTAssertTrue(model.claimDetailCheckError?.methodUnavailable == true)
        XCTAssertNil(model.claimDetailHistory)
        XCTAssertNil(model.claimDetailCheck)
        XCTAssertEqual(model.claimLedgerEntries.map(\.id), ["claim-1"])
        XCTAssertNil(model.claimLedgerError)
        XCTAssertTrue(model.claimLedgerLoaded)
    }

    @MainActor
    func testHistoryBoundedTo50NewestFirst() async {
        let claim = makeClaim()
        let events = (1 ... 60).map { id in
            ProjectClaimHistoryEvent(id: id, kind: "created", createdAt: "t\(id)")
        }
        let fake = FakeClaimDetailRPC(
            listResults: ["project-1": makeList(claims: [claim])],
            historyResults: [
                "claim-1": makeHistory(claimID: "claim-1", events: events, truncated: true),
            ]
        )
        let model = makeModel(fake)
        await model.loadClaimLedger()
        model.openClaimDetail(claim)

        await model.loadClaimDetailHistory()

        XCTAssertEqual(model.claimDetailHistory?.events.count, 50)
        XCTAssertEqual(model.claimDetailHistory?.events.first?.id, 60)
        XCTAssertEqual(model.claimDetailHistory?.events.last?.id, 11)
        XCTAssertEqual(model.claimDetailHistory?.truncated, true)
    }

    @MainActor
    func testProjectSwitchFencesInFlightHistory() async {
        let claim = makeClaim()
        let fake = FakeClaimDetailRPC(
            listResults: ["project-1": makeList(claims: [claim])],
            historyResults: ["claim-1": makeHistory(claimID: "claim-1")],
            historyDelay: .milliseconds(40)
        )
        let model = makeModel(fake)
        await model.loadClaimLedger()
        model.openClaimDetail(claim)

        let load = Task { await model.loadClaimDetailHistory() }
        let started = await waitForCalls(fake, count: 2)
        XCTAssertTrue(started, "the history request should be in flight")

        model.selectProject("project-2")
        await load.value

        XCTAssertNil(model.selectedClaimID)
        XCTAssertNil(model.claimDetailSelection)
        XCTAssertNil(model.claimDetailHistory)
        XCTAssertNil(model.claimDetailHistoryError)
        XCTAssertFalse(model.claimDetailHistoryLoaded)
        XCTAssertFalse(model.claimDetailHistoryBusy)
        XCTAssertNil(model.claimDetailProjectID)
    }

    @MainActor
    func testDirectProjectAssignmentClearsDetail() async {
        let claim = makeClaim()
        let fake = FakeClaimDetailRPC(
            listResults: ["project-1": makeList(claims: [claim])],
            historyResults: ["claim-1": makeHistory(claimID: "claim-1")]
        )
        let model = makeModel(fake)
        await model.loadClaimLedger()
        model.openClaimDetail(claim)
        await model.loadClaimDetailHistory()
        XCTAssertNotNil(model.claimDetailHistory)

        model.selectedProjectID = "project-2"

        XCTAssertNil(model.selectedClaimID)
        XCTAssertNil(model.claimDetailSelection)
        XCTAssertNil(model.claimDetailProjectID)
        XCTAssertNil(model.claimDetailHistory)
        XCTAssertFalse(model.claimDetailHistoryLoaded)
    }

    @MainActor
    func testClaimSwitchFencesInFlightCheck() async {
        let first = makeClaim(id: "claim-1", key: "first.key")
        let second = makeClaim(id: "claim-2", key: "second.key")
        let fake = FakeClaimDetailRPC(
            listResults: ["project-1": makeList(claims: [first, second])],
            checkResults: [
                "claim-1": makeCheck(claimID: "claim-1", found: true, reason: "exact_match"),
                "claim-2": makeCheck(claimID: "claim-2", found: false, reason: "exact_match_not_found"),
            ],
            checkDelay: .milliseconds(40)
        )
        let model = makeModel(fake)
        await model.loadClaimLedger()
        model.openClaimDetail(first)

        let check = Task { await model.runClaimDetailCheck() }
        let started = await waitForCalls(fake, count: 2)
        XCTAssertTrue(started, "the quote check should be in flight")

        model.openClaimDetail(second)
        await check.value

        XCTAssertEqual(model.selectedClaimID, "claim-2")
        XCTAssertEqual(model.claimDetailSelection?.claim.id, "claim-2")
        XCTAssertNil(model.claimDetailCheck, "the first claim's result must be dropped")
        XCTAssertNil(model.claimDetailCheckError)
        XCTAssertFalse(model.claimDetailCheckLoaded)
        XCTAssertFalse(model.claimDetailCheckBusy)

        await model.runClaimDetailCheck()
        XCTAssertEqual(model.claimDetailCheck?.claimID, "claim-2")
        XCTAssertEqual(model.claimDetailCheck?.found, false)
    }

    @MainActor
    func testOpenDetailRejectsAnotherProjectsClaim() async {
        let foreign = makeClaim(projectID: "project-2")
        let fake = FakeClaimDetailRPC()
        let model = makeModel(fake)

        model.openClaimDetail(foreign)

        XCTAssertNil(model.selectedClaimID)
        XCTAssertNil(model.claimDetailSelection)
        XCTAssertNil(model.claimDetailProjectID)
        let calls = await fake.calls
        XCTAssertTrue(calls.isEmpty)
    }

    @MainActor
    func testCloseClearsDetailButKeepsTheClaimList() async {
        let claim = makeClaim()
        let fake = FakeClaimDetailRPC(
            listResults: ["project-1": makeList(claims: [claim])],
            checkResults: ["claim-1": makeCheck(claimID: "claim-1")],
            historyResults: ["claim-1": makeHistory(claimID: "claim-1")]
        )
        let model = makeModel(fake)
        await model.loadClaimLedger()
        model.openClaimDetail(claim)
        await model.loadClaimDetailHistory()
        await model.runClaimDetailCheck()
        XCTAssertNotNil(model.claimDetailHistory)
        XCTAssertNotNil(model.claimDetailCheck)

        model.closeClaimDetail()

        XCTAssertNil(model.selectedClaimID)
        XCTAssertNil(model.claimDetailSelection)
        XCTAssertNil(model.claimDetailProjectID)
        XCTAssertNil(model.claimDetailCheck)
        XCTAssertNil(model.claimDetailHistory)
        XCTAssertFalse(model.claimDetailCheckLoaded)
        XCTAssertFalse(model.claimDetailHistoryLoaded)
        XCTAssertEqual(model.claimLedgerEntries.map(\.id), ["claim-1"])
        XCTAssertNil(model.claimLedgerError)
    }

    // MARK: - Fixtures

    private func decodeCheck(_ json: String) throws -> ProjectClaimCheckResult {
        try decoder.decode(ProjectClaimCheckResult.self, from: Data(json.utf8))
    }

    private func decodeHistory(_ json: String) throws -> ProjectClaimHistoryResult {
        try decoder.decode(ProjectClaimHistoryResult.self, from: Data(json.utf8))
    }

    @MainActor
    private func makeModel(_ fake: FakeClaimDetailRPC) -> AppModel {
        let model = AppModel(claimLedgerRPC: fake, claimDetailRPC: fake)
        model.selectedProjectID = "project-1"
        return model
    }

    @MainActor
    private func waitForCalls(_ fake: FakeClaimDetailRPC, count: Int) async -> Bool {
        for _ in 0 ..< 100 {
            if await fake.calls.count >= count {
                return true
            }
            try? await Task.sleep(for: .milliseconds(5))
        }
        return false
    }
}

private func makeClaim(
    id: String = "claim-1",
    projectID: String = "project-1",
    key: String = "cache.ttl"
) -> ProjectClaim {
    ProjectClaim(
        id: id,
        projectID: projectID,
        key: key,
        statement: "Prompt cache TTL defaults to five minutes.",
        sourceID: "src-1",
        sourceURL: "https://docs.example.com/cache/ttl",
        quote: "caching defaults",
        quoteSHA256: "abc123",
        confidence: "high",
        status: "active",
        retrievedAt: "2026-12-01T00:00:00Z",
        createdBy: "operator",
        createdAt: "2026-12-01T00:00:00Z",
        updatedAt: "2026-12-05T00:00:00Z"
    )
}

private func makeList(
    claims: [ProjectClaim],
    counts: ClaimLedgerCounts? = nil
) -> ProjectClaimListResult {
    ProjectClaimListResult(
        projectID: "project-1",
        generatedAt: "2026-12-07T10:00:00Z",
        claims: claims,
        counts: counts ?? ClaimLedgerCounts(total: claims.count, active: claims.count),
        truncated: false,
        warnings: []
    )
}

private func makeCheck(
    claimID: String,
    found: Bool? = nil,
    firstChunkNo: Int? = nil,
    reason: String = ""
) -> ProjectClaimCheckResult {
    ProjectClaimCheckResult(
        claimID: claimID,
        sourceID: "src-1",
        checked: true,
        found: found,
        quoteChars: 16,
        scannedChars: 512,
        chunksScanned: 2,
        totalChunks: 4,
        firstChunkNo: firstChunkNo,
        truncated: false,
        reason: reason,
        warnings: []
    )
}

private func makeHistory(
    claimID: String,
    events: [ProjectClaimHistoryEvent] = [],
    truncated: Bool = false
) -> ProjectClaimHistoryResult {
    ProjectClaimHistoryResult(
        claimID: claimID,
        projectID: "project-1",
        events: events,
        truncated: truncated
    )
}

private actor FakeClaimDetailRPC: ClaimLedgerRPC, ClaimDetailRPC {
    enum Call: Equatable, Sendable {
        case list(projectID: String, status: String?, limit: Int)
        case check(claimID: String)
        case history(claimID: String, limit: Int)
    }

    private var listResults: [String: ProjectClaimListResult]
    private var checkResults: [String: ProjectClaimCheckResult]
    private var historyResults: [String: ProjectClaimHistoryResult]
    private var listError: CoreError?
    private var checkError: CoreError?
    private var historyError: CoreError?
    private let listDelay: Duration?
    private let checkDelay: Duration?
    private let historyDelay: Duration?
    private(set) var calls: [Call] = []

    init(
        listResults: [String: ProjectClaimListResult] = [:],
        checkResults: [String: ProjectClaimCheckResult] = [:],
        historyResults: [String: ProjectClaimHistoryResult] = [:],
        listError: CoreError? = nil,
        checkError: CoreError? = nil,
        historyError: CoreError? = nil,
        listDelay: Duration? = nil,
        checkDelay: Duration? = nil,
        historyDelay: Duration? = nil
    ) {
        self.listResults = listResults
        self.checkResults = checkResults
        self.historyResults = historyResults
        self.listError = listError
        self.checkError = checkError
        self.historyError = historyError
        self.listDelay = listDelay
        self.checkDelay = checkDelay
        self.historyDelay = historyDelay
    }

    func setCheckError(_ error: CoreError?) {
        checkError = error
    }

    func setHistoryError(_ error: CoreError?) {
        historyError = error
    }

    func claims(
        projectID: String,
        status: String?,
        keyPrefix _: String?,
        limit: Int
    ) async throws -> ProjectClaimListResult {
        calls.append(.list(projectID: projectID, status: status, limit: limit))
        if let listDelay {
            try await Task.sleep(for: listDelay)
        }
        if let listError {
            throw listError
        }
        guard let result = listResults[projectID] else {
            throw CoreError.rpc(
                code: -32602,
                message: "missing fake claim list for \(projectID)",
                data: nil
            )
        }
        return result
    }

    func claimCheck(claimID: String) async throws -> ProjectClaimCheckResult {
        calls.append(.check(claimID: claimID))
        if let checkDelay {
            try await Task.sleep(for: checkDelay)
        }
        if let checkError {
            throw checkError
        }
        guard let result = checkResults[claimID] else {
            throw CoreError.rpc(
                code: -32602,
                message: "missing fake claim check for \(claimID)",
                data: nil
            )
        }
        return result
    }

    func claimHistory(claimID: String, limit: Int) async throws -> ProjectClaimHistoryResult {
        calls.append(.history(claimID: claimID, limit: limit))
        if let historyDelay {
            try await Task.sleep(for: historyDelay)
        }
        if let historyError {
            throw historyError
        }
        guard let result = historyResults[claimID] else {
            throw CoreError.rpc(
                code: -32602,
                message: "missing fake claim history for \(claimID)",
                data: nil
            )
        }
        return result
    }
}
