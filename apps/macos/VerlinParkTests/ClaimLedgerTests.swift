import Foundation
@testable import VerlinPark
import XCTest

final class ClaimLedgerTests: XCTestCase {
    private let decoder = JSONDecoder()

    // MARK: - Decoding

    func testDecodesFullClaimList() throws {
        let result = try decode(
            """
            {
              "project_id": "prj-1",
              "generated_at": "2026-12-07T10:00:00Z",
              "claims": [{
                "id": "clm-1",
                "project_id": "prj-1",
                "key": "deepseek.cache_ttl",
                "statement": "  Prompt cache TTL defaults to five minutes.  ",
                "source_id": "src-1",
                "source_url": "https://docs.example.com/cache/ttl",
                "quote": "caching defaults",
                "quote_sha256": "abc123",
                "confidence": "high",
                "status": "active",
                "published_at": "2026-11-01T00:00:00Z",
                "retrieved_at": "2026-12-01T00:00:00Z",
                "last_verified_at": "2026-12-05T00:00:00Z",
                "valid_until": "2027-01-01T00:00:00Z",
                "supersedes": ["clm-0"],
                "superseded_by": null,
                "created_by": "operator",
                "created_at": "2026-12-01T00:00:00Z",
                "updated_at": "2026-12-05T00:00:00Z",
                "stale": false
              }],
              "counts": {
                "total": 7,
                "active": 2,
                "stale": 1,
                "superseded": 1,
                "archived": 1,
                "unverified": 2,
                "expiring_soon": 1
              },
              "truncated": true,
              "warnings": ["claims are explicit", "list truncated"]
            }
            """
        )

        XCTAssertEqual(result.projectID, "prj-1")
        XCTAssertEqual(result.generatedAt, "2026-12-07T10:00:00Z")
        XCTAssertEqual(result.counts.total, 7)
        XCTAssertEqual(result.counts.active, 2)
        XCTAssertEqual(result.counts.stale, 1)
        XCTAssertEqual(result.counts.superseded, 1)
        XCTAssertEqual(result.counts.archived, 1)
        XCTAssertEqual(result.counts.unverified, 2)
        XCTAssertEqual(result.counts.expiringSoon, 1)
        XCTAssertTrue(result.truncated)
        XCTAssertEqual(result.warnings, ["claims are explicit", "list truncated"])

        let claim = try XCTUnwrap(result.claims.first)
        XCTAssertEqual(claim.id, "clm-1")
        XCTAssertEqual(claim.projectID, "prj-1")
        XCTAssertEqual(claim.key, "deepseek.cache_ttl")
        XCTAssertEqual(claim.sourceID, "src-1")
        XCTAssertEqual(claim.sourceHost, "docs.example.com")
        XCTAssertEqual(claim.sourceLabel, "docs.example.com")
        XCTAssertEqual(claim.quoteSHA256, "abc123")
        XCTAssertEqual(claim.confidenceLabel, "High")
        XCTAssertEqual(claim.statusLabel, "Active")
        XCTAssertFalse(claim.isStale)
        XCTAssertEqual(claim.freshnessLabel, "Current")
        XCTAssertEqual(claim.validUntilLabel, "2027-01-01")
        XCTAssertEqual(claim.supersedes, ["clm-0"])
        XCTAssertNil(claim.supersededBy)
        XCTAssertEqual(
            claim.shortStatement(),
            "Prompt cache TTL defaults to five minutes."
        )
    }

    func testLegacyClaimListDefaultsMissingFields() throws {
        let result = try decode(
            """
            {
              "project_id": "prj-legacy",
              "claims": [{"id": "clm-1", "key": "legacy.key", "statement": "Legacy row."}]
            }
            """
        )

        XCTAssertEqual(result.projectID, "prj-legacy")
        XCTAssertEqual(result.generatedAt, "")
        XCTAssertEqual(result.counts, .empty)
        XCTAssertFalse(result.truncated)
        XCTAssertTrue(result.warnings.isEmpty)

        let claim = try XCTUnwrap(result.claims.first)
        XCTAssertEqual(claim.status, "unknown")
        XCTAssertEqual(claim.confidence, "unknown")
        XCTAssertFalse(claim.stale)
        XCTAssertFalse(claim.isStale)
        XCTAssertEqual(claim.statusKind, .unknown)
        XCTAssertEqual(claim.statusLabel, "Unknown")
        XCTAssertEqual(claim.confidenceLabel, "Unknown")
        XCTAssertTrue(claim.supersedes.isEmpty)
        XCTAssertNil(claim.sourceURL)
        XCTAssertEqual(claim.sourceLabel, "No source")
        XCTAssertEqual(claim.validUntilLabel, "No expiry")
    }

    func testMissingClaimsAndCountsDecodeAsEmpty() throws {
        let result = try decode(#"{"project_id": "prj-empty"}"#)

        XCTAssertTrue(result.claims.isEmpty)
        XCTAssertEqual(result.counts, .empty)
        XCTAssertFalse(result.truncated)
        XCTAssertTrue(result.warnings.isEmpty)
    }

    func testNegativeCountsClampToZero() throws {
        let result = try decode(
            """
            {
              "counts": {
                "total": -10,
                "active": -1,
                "stale": -2,
                "superseded": -3,
                "archived": -4,
                "unverified": -5,
                "expiring_soon": -6
              }
            }
            """
        )

        XCTAssertEqual(result.counts, .empty)
        XCTAssertEqual(result.counts.total, 0)
        XCTAssertEqual(result.counts.active, 0)
        XCTAssertEqual(result.counts.stale, 0)
        XCTAssertEqual(result.counts.superseded, 0)
        XCTAssertEqual(result.counts.archived, 0)
        XCTAssertEqual(result.counts.unverified, 0)
        XCTAssertEqual(result.counts.expiringSoon, 0)
        XCTAssertEqual(ClaimLedgerCounts(total: -4, active: -1).total, 0)
    }

    func testUnknownStatusAndConfidenceAreToleratedNotCoerced() throws {
        let result = try decode(
            """
            {
              "claims": [{
                "id": "clm-1",
                "key": "provisional.key",
                "statement": "A provisional statement.",
                "status": "provisional",
                "confidence": "certain",
                "stale": true
              }]
            }
            """
        )

        let claim = try XCTUnwrap(result.claims.first)
        XCTAssertEqual(claim.status, "provisional")
        XCTAssertEqual(claim.confidence, "certain")
        XCTAssertEqual(claim.statusKind, .unknown)
        XCTAssertEqual(claim.statusLabel, "Provisional")
        XCTAssertEqual(claim.confidenceLabel, "Certain")
        XCTAssertTrue(claim.isStale, "the stored stale flag still highlights the row")
        XCTAssertEqual(claim.freshnessLabel, "Stale")
    }

    func testStatusFilterWireValues() {
        XCTAssertNil(ClaimLedgerStatusFilter.all.wireValue)
        XCTAssertEqual(ClaimLedgerStatusFilter.active.wireValue, "active")
        XCTAssertEqual(ClaimLedgerStatusFilter.stale.wireValue, "stale")
        XCTAssertEqual(ClaimLedgerStatusFilter.superseded.wireValue, "superseded")
        XCTAssertEqual(ClaimLedgerStatusFilter.archived.wireValue, "archived")
    }

    func testWindowAndRequestClamps() {
        XCTAssertEqual(ClaimLedgerWindow.twenty.limit, 20)
        XCTAssertEqual(ClaimLedgerWindow.fifty.limit, 50)
        XCTAssertEqual(ClaimLedgerWindow.hundred.limit, 100)
        XCTAssertEqual(ClaimLedgerWindow.twoHundred.limit, 200)
        XCTAssertEqual(ClaimLedgerWindow.clamp(0), 20)
        XCTAssertEqual(ClaimLedgerWindow.clamp(20), 20)
        XCTAssertEqual(ClaimLedgerWindow.clamp(50), 50)
        XCTAssertEqual(ClaimLedgerWindow.clamp(500), 200)

        XCTAssertEqual(ClaimLedgerRequestLimit.clamp(0), 1)
        XCTAssertEqual(ClaimLedgerRequestLimit.clamp(1), 1)
        XCTAssertEqual(ClaimLedgerRequestLimit.clamp(20), 20)
        XCTAssertEqual(ClaimLedgerRequestLimit.clamp(500), 500)
        XCTAssertEqual(ClaimLedgerRequestLimit.clamp(501), 500)
    }

    // MARK: - AppModel loading

    @MainActor
    func testLoadAppliesStatusFilterAndWindow() async {
        let claim = ProjectClaim(
            id: "clm-1",
            projectID: "project-1",
            key: "cache.ttl",
            statement: "TTL is five minutes.",
            sourceID: "src-1",
            sourceURL: "https://docs.example.com/ttl",
            confidence: "low",
            status: "stale",
            lastVerifiedAt: nil,
            validUntil: "2026-01-01T00:00:00Z",
            stale: true
        )
        let result = ProjectClaimListResult(
            projectID: "project-1",
            generatedAt: "2026-12-07T10:00:00Z",
            claims: [claim],
            counts: ClaimLedgerCounts(
                total: 4,
                active: 1,
                stale: 1,
                superseded: 1,
                archived: 1,
                unverified: 2,
                expiringSoon: 1
            ),
            truncated: true,
            warnings: ["explicit statements only"]
        )
        let fake = FakeClaimLedgerRPC(results: ["project-1": result])
        let model = AppModel(claimLedgerRPC: fake)
        model.selectedProjectID = "project-1"

        await model.loadClaimLedger()

        XCTAssertEqual(model.claimLedgerEntries.count, 1)
        XCTAssertEqual(model.claimLedgerEntries.first?.key, "cache.ttl")
        XCTAssertEqual(model.claimLedgerCounts.total, 4)
        XCTAssertEqual(model.claimLedgerCounts.unverified, 2)
        XCTAssertEqual(model.claimLedgerGeneratedAt, "2026-12-07T10:00:00Z")
        XCTAssertEqual(model.claimLedgerWarnings, ["explicit statements only"])
        XCTAssertTrue(model.claimLedgerTruncated)
        XCTAssertNil(model.claimLedgerError)
        XCTAssertTrue(model.claimLedgerLoaded)
        XCTAssertFalse(model.claimLedgerBusy)
        XCTAssertEqual(model.claimLedgerProjectID, "project-1")

        var calls = await fake.calls
        XCTAssertEqual(calls.count, 1)
        XCTAssertNil(calls.last?.status)
        XCTAssertEqual(calls.last?.limit, 20)

        await model.setClaimLedgerFilter(.stale)
        XCTAssertEqual(model.claimLedgerFilter, .stale)
        calls = await fake.calls
        XCTAssertEqual(calls.count, 2)
        XCTAssertEqual(calls.last?.status, "stale")
        XCTAssertEqual(calls.last?.limit, 20)

        await model.setClaimLedgerWindow(.fifty)
        XCTAssertEqual(model.claimLedgerWindow, .fifty)
        calls = await fake.calls
        XCTAssertEqual(calls.count, 3)
        XCTAssertEqual(calls.last?.status, "stale")
        XCTAssertEqual(calls.last?.limit, 50)
    }

    @MainActor
    func testRepeatedLoadWithoutForceUsesTheLoadedProjectState() async {
        let result = ProjectClaimListResult(
            projectID: "project-1",
            claims: [ProjectClaim(id: "clm-1", key: "k", statement: "s")]
        )
        let fake = FakeClaimLedgerRPC(results: ["project-1": result])
        let model = AppModel(claimLedgerRPC: fake)
        model.selectedProjectID = "project-1"

        await model.loadClaimLedger()
        await model.loadClaimLedger()
        var calls = await fake.calls
        XCTAssertEqual(calls.count, 1)

        await model.loadClaimLedger(force: true)
        calls = await fake.calls
        XCTAssertEqual(calls.count, 2)
    }

    @MainActor
    func testFailureKeepsIndependentFilterWindowAndError() async {
        let result = ProjectClaimListResult(
            projectID: "project-1",
            claims: [ProjectClaim(id: "clm-1", key: "k", statement: "s")]
        )
        let fake = FakeClaimLedgerRPC(results: ["project-1": result])
        let model = AppModel(claimLedgerRPC: fake)
        model.selectedProjectID = "project-1"
        await model.loadClaimLedger()
        await model.setClaimLedgerFilter(.stale)
        await model.setClaimLedgerWindow(.fifty)
        XCTAssertFalse(model.claimLedgerEntries.isEmpty)

        await fake.configure(
            error: .rpc(
                code: -32000,
                message: "claim ledger unavailable",
                data: .object(["code": .string("CLAIM_LIST_FAILED")])
            )
        )
        await model.loadClaimLedger(force: true)

        XCTAssertNil(model.claimLedgerEntries.first)
        XCTAssertEqual(model.claimLedgerCounts, .empty)
        XCTAssertNil(model.claimLedgerGeneratedAt)
        XCTAssertTrue(model.claimLedgerWarnings.isEmpty)
        XCTAssertFalse(model.claimLedgerTruncated)
        XCTAssertEqual(model.claimLedgerFilter, .stale, "the filter survives a read failure")
        XCTAssertEqual(model.claimLedgerWindow, .fifty, "the window survives a read failure")
        XCTAssertEqual(model.selectedProjectID, "project-1", "the selected project is unchanged")
        XCTAssertEqual(model.claimLedgerError?.code, "CLAIM_LIST_FAILED")
        XCTAssertEqual(model.claimLedgerError?.message, "claim ledger unavailable")
        XCTAssertFalse(model.claimLedgerError?.methodUnavailable == true)
        XCTAssertTrue(model.claimLedgerLoaded)
        XCTAssertFalse(model.claimLedgerBusy)
    }

    @MainActor
    func testMethodNotFoundIsReportedAsOlderDaemonState() async {
        let fake = FakeClaimLedgerRPC(
            error: .rpc(code: -32601, message: "method not found", data: nil)
        )
        let model = AppModel(claimLedgerRPC: fake)
        model.selectedProjectID = "project-1"

        await model.loadClaimLedger()

        XCTAssertTrue(model.claimLedgerError?.methodUnavailable == true)
        XCTAssertTrue(model.claimLedgerEntries.isEmpty)
        XCTAssertEqual(model.claimLedgerCounts, .empty)
        XCTAssertTrue(model.claimLedgerLoaded)
    }

    @MainActor
    func testProjectSwitchFencesTheInFlightClaimResponse() async {
        let result = ProjectClaimListResult(
            projectID: "project-1",
            claims: [ProjectClaim(id: "clm-old", key: "old", statement: "Old project claim")]
        )
        let fake = FakeClaimLedgerRPC(
            results: ["project-1": result],
            delay: .milliseconds(40)
        )
        let model = AppModel(claimLedgerRPC: fake)
        model.selectedProjectID = "project-1"

        let load = Task { await model.loadClaimLedger(force: true) }
        var started = false
        for _ in 0 ..< 100 {
            let calls = await fake.calls.count
            if calls > 0 {
                started = true
                break
            }
            try? await Task.sleep(for: .milliseconds(5))
        }
        XCTAssertTrue(started, "the claim request should be in flight before the project changes")

        model.selectProject("project-2")
        await load.value

        XCTAssertTrue(
            model.claimLedgerEntries.isEmpty,
            "a response for the old project must be dropped"
        )
        XCTAssertNil(model.claimLedgerError)
        XCTAssertNil(model.claimLedgerProjectID)
        XCTAssertFalse(model.claimLedgerLoaded)
        XCTAssertFalse(model.claimLedgerBusy)
    }

    // MARK: - Read-only surface guard

    func testClaimSurfacesHaveNoMutationRPCs() throws {
        let root = URL(fileURLWithPath: #filePath)
            .deletingLastPathComponent()
            .deletingLastPathComponent()
        let sources = try [
            "VerlinPark/Features/ProjectClaimLedgerCard.swift",
            "VerlinPark/Features/ProjectClaimDetailSheet.swift",
            "VerlinPark/Core/ClaimLedgerModels.swift",
            "VerlinPark/Core/CoreClient.swift",
        ].map { path in
            let source = try String(
                contentsOf: root.appendingPathComponent(path),
                encoding: .utf8
            )
            // Comment lines name the forbidden CLI paths while documenting the
            // read-only boundary; executable/UI string references are what the
            // guard must catch.
            let code = source
                .split(separator: "\n", omittingEmptySubsequences: false)
                .filter { !$0.trimmingCharacters(in: .whitespaces).hasPrefix("//") }
                .joined(separator: "\n")
            return (path, code)
        }

        let card = try XCTUnwrap(sources.first { $0.0.hasSuffix("ProjectClaimLedgerCard.swift") })
        XCTAssertTrue(card.1.contains("openClaimDetail"))
        XCTAssertTrue(card.1.contains("Read-only evidence, not authority"))

        let sheet = try XCTUnwrap(sources.first { $0.0.hasSuffix("ProjectClaimDetailSheet.swift") })
        XCTAssertTrue(sheet.1.contains("runClaimDetailCheck"))
        XCTAssertTrue(sheet.1.contains("loadClaimDetailHistory"))
        XCTAssertTrue(sheet.1.contains("claim.check"))

        let forbiddenRPCs = [
            "\"claim.create\"",
            "\"claim.verify\"",
            "\"claim.supersede\"",
            "\"claim.archive\"",
        ]
        let forbiddenControlTokens = [
            "ClaimCreate",
            "claimCreate",
            "verifyClaim",
            "supersedeClaim",
            "archiveClaim",
        ]
        for (path, source) in sources {
            for rpc in forbiddenRPCs {
                XCTAssertFalse(
                    source.contains(rpc),
                    "\(path) is read-only and must not call \(rpc)"
                )
            }
            for token in forbiddenControlTokens {
                XCTAssertFalse(
                    source.contains(token),
                    "\(path) is read-only and must not expose \(token)"
                )
            }
        }
    }

    // MARK: - Fixtures

    private func decode(_ json: String) throws -> ProjectClaimListResult {
        try decoder.decode(ProjectClaimListResult.self, from: Data(json.utf8))
    }
}

private actor FakeClaimLedgerRPC: ClaimLedgerRPC {
    struct Call: Equatable, Sendable {
        let projectID: String
        let status: String?
        let keyPrefix: String?
        let limit: Int
    }

    private var results: [String: ProjectClaimListResult]
    private var error: CoreError?
    private let delay: Duration?
    private(set) var calls: [Call] = []

    init(
        results: [String: ProjectClaimListResult] = [:],
        error: CoreError? = nil,
        delay: Duration? = nil
    ) {
        self.results = results
        self.error = error
        self.delay = delay
    }

    func configure(error: CoreError?) {
        self.error = error
    }

    func claims(
        projectID: String,
        status: String?,
        keyPrefix: String?,
        limit: Int
    ) async throws -> ProjectClaimListResult {
        calls.append(
            Call(
                projectID: projectID,
                status: status,
                keyPrefix: keyPrefix,
                limit: limit
            )
        )
        if let delay {
            try await Task.sleep(for: delay)
        }
        if let error {
            throw error
        }
        guard let result = results[projectID] else {
            throw CoreError.rpc(
                code: -32602,
                message: "missing fake claim result for \(projectID)",
                data: nil
            )
        }
        return result
    }
}
