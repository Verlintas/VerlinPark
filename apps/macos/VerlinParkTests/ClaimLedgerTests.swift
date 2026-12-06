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

    // MARK: - Claim source freshness

    func testDecodesClaimSourceFreshnessFields() throws {
        let result = try decode(
            """
            {
              "claims": [{
                "id": "clm-1",
                "key": "cache.ttl",
                "statement": "TTL is five minutes.",
                "source_freshness_class": "volatile",
                "source_age_days": 90,
                "source_stale": true
              }]
            }
            """
        )

        let claim = try XCTUnwrap(result.claims.first)
        XCTAssertEqual(claim.sourceFreshnessClass, "volatile")
        XCTAssertEqual(claim.sourceAgeDays, 90)
        XCTAssertEqual(claim.sourceStale, true)
        XCTAssertEqual(claim.sourceFreshnessKind, .volatile)
        XCTAssertTrue(claim.hasSourceFreshness)
        XCTAssertTrue(claim.isSourceStale)
        XCTAssertEqual(claim.sourceFreshnessLabel, "source volatile · 90d · STALE")
    }

    func testLegacyClaimSourceFreshnessDefaultsToAbsent() throws {
        let result = try decode(
            """
            {
              "claims": [{
                "id": "clm-1",
                "key": "legacy.key",
                "statement": "Legacy row."
              }]
            }
            """
        )

        let claim = try XCTUnwrap(result.claims.first)
        XCTAssertNil(claim.sourceFreshnessClass)
        XCTAssertNil(claim.sourceAgeDays)
        XCTAssertNil(claim.sourceStale)
        XCTAssertNil(claim.sourceFreshnessKind)
        XCTAssertFalse(claim.hasSourceFreshness)
        XCTAssertFalse(claim.isSourceStale)
        XCTAssertNil(claim.sourceAgeLabel)
        XCTAssertNil(claim.sourceStaleLabel)
        XCTAssertEqual(claim.sourceFreshnessLabel, "source —")
    }

    func testNegativeSourceAgeClampsAndUnknownClassIsTolerated() throws {
        let result = try decode(
            """
            {
              "claims": [{
                "id": "clm-1",
                "key": "provisional.key",
                "statement": "A provisional statement.",
                "source_freshness_class": "ephemeral",
                "source_age_days": -5,
                "source_stale": false
              }]
            }
            """
        )

        let claim = try XCTUnwrap(result.claims.first)
        XCTAssertEqual(claim.sourceFreshnessClass, "ephemeral")
        XCTAssertEqual(claim.sourceAgeDays, 0)
        XCTAssertEqual(claim.sourceStale, false)
        XCTAssertNil(claim.sourceFreshnessKind)
        XCTAssertEqual(claim.sourceFreshnessClassLabel, "ephemeral")
        XCTAssertEqual(claim.sourceFreshnessLabel, "source ephemeral · 0d · fresh")
        XCTAssertFalse(claim.isSourceStale)
    }

    func testSourceFreshnessLabelsCoverPartialAndAbsentFields() {
        let stable = ProjectClaim(
            sourceFreshnessClass: "stable",
            sourceAgeDays: 10,
            sourceStale: false
        )
        XCTAssertEqual(stable.sourceFreshnessKind, .stable)
        XCTAssertEqual(stable.sourceFreshnessLabel, "source stable · 10d · fresh")

        let classOnly = ProjectClaim(sourceFreshnessClass: "immutable")
        XCTAssertEqual(classOnly.sourceFreshnessLabel, "source immutable")

        let ageOnly = ProjectClaim(sourceAgeDays: 3)
        XCTAssertEqual(ageOnly.sourceFreshnessLabel, "source 3d")

        let staleOnly = ProjectClaim(sourceStale: true)
        XCTAssertEqual(staleOnly.sourceFreshnessLabel, "source STALE")

        let negative = ProjectClaim(sourceAgeDays: -2)
        XCTAssertEqual(negative.sourceAgeDays, 0, "the initializer clamps negative ages")
        XCTAssertEqual(negative.sourceFreshnessLabel, "source 0d")

        let absent = ProjectClaim()
        XCTAssertFalse(absent.hasSourceFreshness)
        XCTAssertEqual(absent.sourceFreshnessLabel, "source —")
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
        XCTAssertTrue(card.1.contains("sourceFreshnessLabel"))

        let sheet = try XCTUnwrap(sources.first { $0.0.hasSuffix("ProjectClaimDetailSheet.swift") })
        XCTAssertTrue(sheet.1.contains("runClaimDetailCheck"))
        XCTAssertTrue(sheet.1.contains("loadClaimDetailHistory"))
        XCTAssertTrue(sheet.1.contains("claim.check"))
        XCTAssertTrue(sheet.1.contains("Age only; not a truth check"))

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

    // MARK: - Same-key conflict audit

    func testDecodesFullClaimConflicts() throws {
        let result = try decodeConflicts(
            """
            {
              "project_id": "prj-1",
              "generated_at": "2026-12-07T10:00:00Z",
              "advisory_only": true,
              "total_claims": 5,
              "active_claims": 4,
              "counts": {
                "keys_with_multiple_active": 2,
                "duplicate_groups": 1,
                "competing_groups": 1
              },
              "conflicts": [
                {
                  "key": "cache.ttl",
                  "kind": "duplicate",
                  "claims": [
                    {
                      "id": "clm-1",
                      "statement": "  TTL is five minutes.  ",
                      "status": "active",
                      "stale": false,
                      "confidence": "high",
                      "updated_at": "2026-12-05T00:00:00Z",
                      "last_verified_at": "2026-12-05T00:00:00Z",
                      "source_url": "https://docs.example.com/ttl",
                      "source_stale": true
                    },
                    {
                      "id": "clm-2",
                      "statement": "TTL is five minutes.",
                      "status": "provisional",
                      "stale": true,
                      "confidence": "certain",
                      "updated_at": "2026-12-04T00:00:00Z"
                    }
                  ],
                  "newest_at": "2026-12-05T00:00:00Z",
                  "oldest_at": "2026-12-04T00:00:00Z"
                },
                {
                  "key": "cache.scope",
                  "kind": "competing",
                  "claims": [{
                    "id": "clm-3",
                    "statement": "Scope is per project.",
                    "status": "active",
                    "stale": false,
                    "confidence": "low",
                    "updated_at": "2026-12-03T00:00:00Z"
                  }],
                  "newest_at": "2026-12-03T00:00:00Z",
                  "oldest_at": "2026-12-03T00:00:00Z"
                }
              ],
              "truncated": true,
              "warnings": ["grouping is by operator key", "no claim was resolved"]
            }
            """
        )

        XCTAssertEqual(result.projectID, "prj-1")
        XCTAssertEqual(result.generatedAt, "2026-12-07T10:00:00Z")
        XCTAssertTrue(result.advisoryOnly)
        XCTAssertEqual(result.totalClaims, 5)
        XCTAssertEqual(result.activeClaims, 4)
        XCTAssertEqual(result.counts.keysWithMultipleActive, 2)
        XCTAssertEqual(result.counts.duplicateGroups, 1)
        XCTAssertEqual(result.counts.competingGroups, 1)
        XCTAssertTrue(result.truncated)
        XCTAssertEqual(result.warnings, ["grouping is by operator key", "no claim was resolved"])
        XCTAssertEqual(result.conflicts.count, 2)

        let duplicate = try XCTUnwrap(result.conflicts.first)
        XCTAssertEqual(duplicate.key, "cache.ttl")
        XCTAssertEqual(duplicate.kindKind, .duplicate)
        XCTAssertEqual(duplicate.kindLabel, "Duplicate")
        XCTAssertEqual(duplicate.claimCountLabel, "2 claims")
        XCTAssertEqual(duplicate.newestLabel, "2026-12-05T00:00:00Z")
        XCTAssertEqual(duplicate.displayClaims().count, 2)

        let active = try XCTUnwrap(duplicate.claims.first)
        XCTAssertEqual(active.id, "clm-1")
        XCTAssertEqual(active.statusKind, .active)
        XCTAssertEqual(active.statusLabel, "Active")
        XCTAssertEqual(active.confidenceLabel, "High")
        XCTAssertFalse(active.isStale)
        XCTAssertEqual(active.sourceURL, "https://docs.example.com/ttl")
        XCTAssertEqual(active.lastVerifiedAt, "2026-12-05T00:00:00Z")
        XCTAssertEqual(active.sourceStale, true)
        XCTAssertTrue(active.isSourceStale)
        XCTAssertEqual(active.shortStatement(), "TTL is five minutes.")

        let provisional = try XCTUnwrap(duplicate.claims.last)
        XCTAssertEqual(provisional.statusKind, .unknown)
        XCTAssertEqual(provisional.statusLabel, "Provisional")
        XCTAssertEqual(provisional.confidenceLabel, "Certain")
        XCTAssertTrue(provisional.isStale, "the stored stale flag still highlights the row")
        XCTAssertNil(provisional.sourceURL)
        XCTAssertNil(provisional.sourceStale)
        XCTAssertFalse(provisional.isSourceStale)

        let competing = try XCTUnwrap(result.conflicts.last)
        XCTAssertEqual(competing.kindKind, .competing)
        XCTAssertEqual(competing.kindLabel, "Competing")
        XCTAssertEqual(competing.claimCountLabel, "1 claim")
    }

    func testClaimConflictRowSourceStaleIsOptional() throws {
        let result = try decodeConflicts(
            """
            {
              "conflicts": [{
                "key": "cache.ttl",
                "kind": "competing",
                "claims": [
                  {
                    "id": "clm-1",
                    "statement": "TTL is five minutes.",
                    "status": "active",
                    "source_stale": true
                  },
                  {
                    "id": "clm-2",
                    "statement": "TTL is ten minutes.",
                    "status": "active"
                  }
                ]
              }]
            }
            """
        )

        let group = try XCTUnwrap(result.conflicts.first)
        let staleSource = try XCTUnwrap(group.claims.first)
        XCTAssertEqual(staleSource.sourceStale, true)
        XCTAssertTrue(staleSource.isSourceStale)

        let legacy = try XCTUnwrap(group.claims.last)
        XCTAssertNil(legacy.sourceStale)
        XCTAssertFalse(legacy.isSourceStale)
    }

    func testLegacyClaimConflictsDefaultsMissingFields() throws {
        let result = try decodeConflicts(#"{"project_id": "prj-legacy"}"#)

        XCTAssertEqual(result.projectID, "prj-legacy")
        XCTAssertEqual(result.generatedAt, "")
        XCTAssertTrue(result.advisoryOnly, "a missing advisory flag is treated as advisory")
        XCTAssertEqual(result.totalClaims, 0)
        XCTAssertEqual(result.activeClaims, 0)
        XCTAssertEqual(result.counts, .empty)
        XCTAssertTrue(result.conflicts.isEmpty)
        XCTAssertFalse(result.truncated)
        XCTAssertTrue(result.warnings.isEmpty)
        XCTAssertTrue(result.displayGroups().isEmpty)
    }

    func testNegativeConflictCountsClampAndNullClaimsDecodeEmpty() throws {
        let result = try decodeConflicts(
            """
            {
              "project_id": "prj-negative",
              "total_claims": -5,
              "active_claims": -2,
              "counts": {
                "keys_with_multiple_active": -3,
                "duplicate_groups": -4,
                "competing_groups": -5
              },
              "conflicts": [{
                "key": "",
                "kind": "",
                "claims": null,
                "newest_at": null
              }]
            }
            """
        )

        XCTAssertEqual(result.totalClaims, 0)
        XCTAssertEqual(result.activeClaims, 0)
        XCTAssertEqual(result.counts, .empty)
        XCTAssertEqual(result.counts.keysWithMultipleActive, 0)
        XCTAssertEqual(result.counts.duplicateGroups, 0)
        XCTAssertEqual(result.counts.competingGroups, 0)
        XCTAssertEqual(
            ClaimConflictCounts(keysWithMultipleActive: -1, duplicateGroups: -2).duplicateGroups,
            0
        )

        let group = try XCTUnwrap(result.conflicts.first)
        XCTAssertEqual(group.key, "")
        XCTAssertEqual(group.kind, "unknown")
        XCTAssertEqual(group.kindKind, .unknown)
        XCTAssertTrue(group.claims.isEmpty)
        XCTAssertEqual(group.claimCountLabel, "0 claims")
        XCTAssertEqual(group.newestLabel, "Unknown time")
    }

    func testConflictKindLabelsAndUnknownPreservation() throws {
        XCTAssertEqual(ClaimConflictKind.duplicate.label, "Duplicate")
        XCTAssertEqual(ClaimConflictKind.competing.label, "Competing")
        XCTAssertEqual(ClaimConflictKind.unknown.label, "Unknown group")
        XCTAssertEqual(ClaimConflictKind.kind(raw: " DUPLICATE "), .duplicate)
        XCTAssertEqual(ClaimConflictKind.kind(raw: "competing"), .competing)
        XCTAssertEqual(ClaimConflictKind.kind(raw: "adjacent"), .unknown)
        XCTAssertTrue(ClaimConflictKind.competing.detail.contains("differ"))

        let unknown = try decodeConflicts(
            """
            {"conflicts": [{"key": "odd.key", "kind": "adjacent"}]}
            """
        ).conflicts.first
        let group = try XCTUnwrap(unknown)
        XCTAssertEqual(group.kindKind, .unknown)
        XCTAssertEqual(group.kindLabel, "Adjacent")
        XCTAssertEqual(group.kindKind.detail, ClaimConflictKind.unknown.detail)
    }

    func testConflictDisplayCapsAndRequestLimits() {
        let rows = (1 ... 8).map { id in
            ProjectClaimConflictRow(id: "clm-\(id)", statement: "Statement \(id)")
        }
        let group = ProjectClaimConflictGroup(key: "many.key", kind: "competing", claims: rows)
        XCTAssertEqual(group.displayClaims().count, 5)
        XCTAssertEqual(group.displayClaims().first?.id, "clm-1")
        XCTAssertEqual(group.displayClaims(limit: 0).count, 0)
        XCTAssertEqual(group.claimCountLabel, "8 claims")

        let groups = (1 ... 25).map { index in
            ProjectClaimConflictGroup(key: "key-\(index)", kind: "duplicate")
        }
        let result = ProjectClaimConflictsResult(conflicts: groups)
        XCTAssertEqual(result.displayGroups().count, 20)
        XCTAssertEqual(result.displayGroups().last?.key, "key-20")
        XCTAssertEqual(result.displayGroups(limit: 0).count, 0)

        XCTAssertEqual(ClaimConflictsRequestLimit.clamp(0), 1)
        XCTAssertEqual(ClaimConflictsRequestLimit.clamp(1), 1)
        XCTAssertEqual(ClaimConflictsRequestLimit.clamp(20), 20)
        XCTAssertEqual(ClaimConflictsRequestLimit.clamp(200), 200)
        XCTAssertEqual(ClaimConflictsRequestLimit.clamp(201), 200)
        XCTAssertEqual(ClaimConflictsRequestLimit.cardGroupLimit, 20)
        XCTAssertEqual(ClaimConflictsRequestLimit.displayClaimLimit, 5)
        XCTAssertEqual(ClaimConflictsRequestLimit.daemonDefault, 100)
    }

    // MARK: - AppModel same-key conflicts

    @MainActor
    func testLoadClaimConflictsUsesCardLimitAndCachesWithoutForce() async {
        let result = makeConflicts(
            counts: ClaimConflictCounts(
                keysWithMultipleActive: 1,
                duplicateGroups: 1,
                competingGroups: 0
            ),
            conflicts: [
                ProjectClaimConflictGroup(
                    key: "cache.ttl",
                    kind: "duplicate",
                    claims: [ProjectClaimConflictRow(id: "clm-1", statement: "TTL.")],
                    newestAt: "2026-12-05T00:00:00Z"
                ),
            ],
            truncated: true
        )
        let fake = FakeClaimConflictRPC(results: ["project-1": result])
        let model = AppModel(claimConflictRPC: fake)
        model.selectedProjectID = "project-1"

        await model.loadClaimConflicts()

        XCTAssertEqual(model.claimConflicts?.counts.duplicateGroups, 1)
        XCTAssertEqual(model.claimConflicts?.conflicts.first?.key, "cache.ttl")
        XCTAssertTrue(model.claimConflictsLoaded)
        XCTAssertFalse(model.claimConflictsBusy)
        XCTAssertNil(model.claimConflictsError)
        XCTAssertEqual(model.claimConflictsProjectID, "project-1")
        XCTAssertTrue(model.claimConflictsTruncated)

        var calls = await fake.calls
        XCTAssertEqual(calls.count, 1)
        XCTAssertEqual(calls.last?.limit, ClaimConflictsRequestLimit.cardGroupLimit)

        await model.loadClaimConflicts()
        calls = await fake.calls
        XCTAssertEqual(calls.count, 1, "a loaded project reuses the conflict state")

        await model.loadClaimConflicts(force: true)
        calls = await fake.calls
        XCTAssertEqual(calls.count, 2)
        XCTAssertEqual(calls.last?.limit, 20)
    }

    @MainActor
    func testConflictFailureKeepsTheClaimList() async {
        let ledgerResult = ProjectClaimListResult(
            projectID: "project-1",
            claims: [ProjectClaim(id: "clm-1", key: "cache.ttl", statement: "TTL is five minutes.")],
            counts: ClaimLedgerCounts(total: 1, active: 1, unverified: 1)
        )
        let ledgerFake = FakeClaimLedgerRPC(results: ["project-1": ledgerResult])
        let conflictFake = FakeClaimConflictRPC(results: ["project-1": makeConflicts()])
        let model = AppModel(claimLedgerRPC: ledgerFake, claimConflictRPC: conflictFake)
        model.selectedProjectID = "project-1"
        await model.loadClaimLedger()
        await model.loadClaimConflicts()
        XCTAssertNotNil(model.claimConflicts)

        await conflictFake.configure(
            error: .rpc(
                code: -32000,
                message: "same-key grouping unavailable",
                data: .object(["code": .string("CLAIM_CONFLICTS_FAILED")])
            )
        )
        await model.loadClaimConflicts(force: true)

        XCTAssertEqual(model.claimLedgerEntries.map(\.id), ["clm-1"])
        XCTAssertEqual(model.claimLedgerCounts.total, 1)
        XCTAssertNil(model.claimLedgerError)
        XCTAssertTrue(model.claimLedgerLoaded)

        XCTAssertNil(model.claimConflicts)
        XCTAssertTrue(model.claimConflictsLoaded)
        XCTAssertFalse(model.claimConflictsBusy)
        XCTAssertEqual(model.claimConflictsError?.code, "CLAIM_CONFLICTS_FAILED")
        XCTAssertEqual(model.claimConflictsError?.message, "same-key grouping unavailable")
        XCTAssertFalse(model.claimConflictsError?.methodUnavailable == true)
    }

    @MainActor
    func testLedgerFailureKeepsTheConflictResult() async {
        let ledgerFake = FakeClaimLedgerRPC(results: ["project-1": ProjectClaimListResult()])
        let conflictFake = FakeClaimConflictRPC(
            results: ["project-1": makeConflicts(conflicts: [
                ProjectClaimConflictGroup(key: "cache.ttl", kind: "competing"),
            ])]
        )
        let model = AppModel(claimLedgerRPC: ledgerFake, claimConflictRPC: conflictFake)
        model.selectedProjectID = "project-1"
        await model.loadClaimLedger()
        await model.loadClaimConflicts()

        await ledgerFake.configure(
            error: .rpc(
                code: -32000,
                message: "claim ledger unavailable",
                data: .object(["code": .string("CLAIM_LIST_FAILED")])
            )
        )
        await model.loadClaimLedger(force: true)

        XCTAssertEqual(model.claimLedgerError?.code, "CLAIM_LIST_FAILED")
        XCTAssertEqual(model.claimConflicts?.conflicts.first?.key, "cache.ttl")
        XCTAssertNil(model.claimConflictsError)
        XCTAssertTrue(model.claimConflictsLoaded)
    }

    @MainActor
    func testProjectSwitchFencesInFlightClaimConflicts() async {
        let fake = FakeClaimConflictRPC(
            results: ["project-1": makeConflicts()],
            delay: .milliseconds(40)
        )
        let model = AppModel(claimConflictRPC: fake)
        model.selectedProjectID = "project-1"

        let load = Task { await model.loadClaimConflicts(force: true) }
        var started = false
        for _ in 0 ..< 100 {
            let calls = await fake.calls.count
            if calls > 0 {
                started = true
                break
            }
            try? await Task.sleep(for: .milliseconds(5))
        }
        XCTAssertTrue(started, "the conflict request should be in flight before the project changes")

        model.selectProject("project-2")
        await load.value

        XCTAssertNil(model.claimConflicts, "a response for the old project must be dropped")
        XCTAssertNil(model.claimConflictsError)
        XCTAssertNil(model.claimConflictsProjectID)
        XCTAssertFalse(model.claimConflictsLoaded)
        XCTAssertFalse(model.claimConflictsBusy)
        XCTAssertFalse(model.claimConflictsTruncated)
    }

    // MARK: - Same-key conflict read-only guard

    func testClaimConflictSurfacesHaveNoMutationRPCs() throws {
        let root = URL(fileURLWithPath: #filePath)
            .deletingLastPathComponent()
            .deletingLastPathComponent()
        let paths = [
            "VerlinPark/Features/ProjectClaimLedgerCard.swift",
            "VerlinPark/Core/ClaimLedgerModels.swift",
            "VerlinPark/Core/CoreClient.swift",
        ]
        let sources = try paths.map { path in
            let source = try String(
                contentsOf: root.appendingPathComponent(path),
                encoding: .utf8
            )
            let code = source
                .split(separator: "\n", omittingEmptySubsequences: false)
                .filter { !$0.trimmingCharacters(in: .whitespaces).hasPrefix("//") }
                .joined(separator: "\n")
            return (path, code)
        }

        let card = try XCTUnwrap(
            sources.first { $0.0.hasSuffix("ProjectClaimLedgerCard.swift") }
        )
        XCTAssertTrue(card.1.contains("SAME-KEY GROUPS"))
        XCTAssertTrue(card.1.contains("loadClaimConflicts"))
        XCTAssertTrue(card.1.contains("claim.conflicts"))

        let models = try XCTUnwrap(
            sources.first { $0.0.hasSuffix("ClaimLedgerModels.swift") }
        )
        XCTAssertTrue(models.1.contains("protocol ClaimConflictRPC"))
        XCTAssertTrue(models.1.contains("ClaimConflictsRequestLimit"))

        let client = try XCTUnwrap(sources.first { $0.0.hasSuffix("CoreClient.swift") })
        XCTAssertTrue(client.1.contains("\"claim.conflicts\""))
        XCTAssertTrue(client.1.contains("ClaimConflictsRequestLimit.clamp"))

        let forbiddenRPCs = [
            "\"claim.create\"",
            "\"claim.verify\"",
            "\"claim.supersede\"",
            "\"claim.archive\"",
            "\"claim.resolve\"",
        ]
        let forbiddenControlTokens = [
            "ClaimCreate",
            "claimCreate",
            "verifyClaim",
            "supersedeClaim",
            "archiveClaim",
            "resolveClaim",
            "claimResolution",
            "ClaimConflictResolution",
            "resolveConflict",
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

    private func decodeConflicts(_ json: String) throws -> ProjectClaimConflictsResult {
        try decoder.decode(ProjectClaimConflictsResult.self, from: Data(json.utf8))
    }
}

private func makeConflicts(
    counts: ClaimConflictCounts = .empty,
    conflicts: [ProjectClaimConflictGroup] = [],
    truncated: Bool = false
) -> ProjectClaimConflictsResult {
    ProjectClaimConflictsResult(
        projectID: "project-1",
        generatedAt: "2026-12-07T10:00:00Z",
        advisoryOnly: true,
        totalClaims: 3,
        activeClaims: 2,
        counts: counts,
        conflicts: conflicts,
        truncated: truncated,
        warnings: ["grouping uses the operator-provided key"]
    )
}

private actor FakeClaimConflictRPC: ClaimConflictRPC {
    struct Call: Equatable, Sendable {
        let projectID: String
        let limit: Int
    }

    private var results: [String: ProjectClaimConflictsResult]
    private var error: CoreError?
    private let delay: Duration?
    private(set) var calls: [Call] = []

    init(
        results: [String: ProjectClaimConflictsResult] = [:],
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

    func claimConflicts(
        projectID: String,
        limit: Int
    ) async throws -> ProjectClaimConflictsResult {
        calls.append(Call(projectID: projectID, limit: limit))
        if let delay {
            try await Task.sleep(for: delay)
        }
        if let error {
            throw error
        }
        guard let result = results[projectID] else {
            throw CoreError.rpc(
                code: -32602,
                message: "missing fake claim conflicts for \(projectID)",
                data: nil
            )
        }
        return result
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
