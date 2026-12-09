@testable import VerlinPark
import XCTest

final class ReviewPacketTests: XCTestCase {
    // MARK: - Full packet

    func testReviewPacketDecodesAuthoritySectionsAndCounts() throws {
        let data = try XCTUnwrap(Self.fullPacketJSON.data(using: .utf8))
        let result = try JSONDecoder().decode(SessionReviewResultView.self, from: data)
        let packet = try XCTUnwrap(result.review)

        XCTAssertEqual(packet.schemaLabel, "verlinpark.session_review/v1")
        XCTAssertEqual(packet.sessionIDValue, "ses-1")
        XCTAssertEqual(packet.authorityLabel, "read_only_evidence")
        XCTAssertEqual(
            packet.notAuthorityForLabels,
            ["approval", "verifier_verdict", "merge", "shipping"]
        )
        XCTAssertEqual(result.markdown, "# Review\n\nread-only evidence\n")

        let snapshot = packet.resolvedSnapshot
        XCTAssertEqual(snapshot.statusText, "ok")
        XCTAssertEqual(snapshot.sessionStatus, "idle")
        XCTAssertEqual(snapshot.branch, "verlinpark/ses-1")
        XCTAssertEqual(snapshot.baseCommit, "aaaa1111")
        XCTAssertEqual(snapshot.worktreeHead, "bbbb2222")
        XCTAssertEqual(snapshot.planRevision, 3)
        XCTAssertEqual(snapshot.taskTotal, 2)
        XCTAssertEqual(snapshot.taskCompleted, 1)
        XCTAssertEqual(snapshot.taskBlocked, 1)
        XCTAssertEqual(snapshot.eventCount, 42)
        XCTAssertEqual(snapshot.dirty, false)
        XCTAssertEqual(snapshot.worktreePresent, true)

        let summary = packet.resolvedSummary
        XCTAssertEqual(summary.statusText, "partial")
        XCTAssertEqual(summary.readinessLevel, "committed")
        XCTAssertEqual(summary.pendingApprovals, 1)
        XCTAssertEqual(summary.changedPaths, ["src/a.rs"])

        XCTAssertEqual(packet.diff?.statusText, "ok")
        XCTAssertEqual(packet.diff?.fileCount, 1)
        XCTAssertEqual(packet.diff?.patchIncluded, false)
        XCTAssertEqual(packet.tests?.count, 2)
        XCTAssertEqual(packet.tests?.latestTestPassed, true)
        XCTAssertEqual(packet.verifier?.approvals, 1)
        XCTAssertEqual(packet.verifier?.rejections, 0)
        XCTAssertEqual(packet.merge?.merged, 1)
        XCTAssertEqual(packet.merge?.conflicts, 0)
        XCTAssertEqual(packet.effects?.counts?.total, 3)
        XCTAssertEqual(packet.effects?.counts?.unknown, 0)
        XCTAssertEqual(packet.effects?.blocked, false)
        XCTAssertEqual(packet.diagnosis?.statusText, "unavailable")
        XCTAssertEqual(packet.attention?.pendingApprovals, 1)
        XCTAssertEqual(packet.contract?.mode, "enforce")
        XCTAssertEqual(packet.contract?.allowedToolsCount, 5)
        XCTAssertEqual(packet.contract?.writesUsed, 2)
        XCTAssertEqual(packet.contract?.decisionCount, 1)
        XCTAssertEqual(packet.compatibility?.compatibilityStatus, "compatible")
        XCTAssertEqual(packet.compatibility?.migrationRequired, false)
        XCTAssertEqual(packet.budget?.remainingTokens, 1000)
        XCTAssertEqual(packet.usage?.calls, 3)
        XCTAssertEqual(packet.usage?.cacheHitRatio, 0.5)
        XCTAssertEqual(packet.cache?.statusText, "partial")
        XCTAssertEqual(packet.cache?.prefixChanges, 2)
        XCTAssertEqual(packet.citations?.totalCitations, 2)
        XCTAssertEqual(packet.resolvedWarnings.warnings, ["diff patch omitted"])
    }

    // MARK: - Absence and authority

    func testReviewPacketDefaultsAbsentSectionsAndDropsForbiddenAuthorityFields() throws {
        let data = try XCTUnwrap(
            """
            {
              "review": {
                "session_id": "ses-9",
                "project_id": "prj-9",
                "approved": true,
                "mergeable": true,
                "shippable": true,
                "authorized": true
              },
              "markdown": ""
            }
            """.data(using: .utf8)
        )
        let result = try JSONDecoder().decode(SessionReviewResultView.self, from: data)
        let packet = try XCTUnwrap(result.review)

        XCTAssertEqual(packet.sessionIDValue, "ses-9")
        XCTAssertEqual(packet.authorityLabel, "unknown")
        XCTAssertEqual(packet.notAuthorityForLabels, [])
        XCTAssertEqual(packet.resolvedSnapshot.statusText, "unavailable")
        XCTAssertEqual(packet.resolvedSummary.statusText, "unavailable")
        XCTAssertNil(packet.diff)
        XCTAssertNil(packet.diff?.fileCount)
        XCTAssertEqual(packet.resolvedWarnings.statusText, "unavailable")
        XCTAssertEqual(packet.resolvedWarnings.warnings ?? [], [])

        let encoded = try JSONEncoder().encode(packet)
        let object = try XCTUnwrap(
            JSONSerialization.jsonObject(with: encoded) as? [String: Any]
        )
        for forbidden in ["approved", "mergeable", "shippable", "authorized"] {
            XCTAssertNil(object[forbidden], "top-level \(forbidden) must never be modeled")
        }
    }

    func testReviewSectionStatusRendersPartialUnavailableAndError() throws {
        let data = try XCTUnwrap(
            """
            {
              "review": {
                "session_id": "ses-2",
                "diff": {"status": "unavailable", "error": "imported archive"},
                "tests": {"status": "error", "error": "store read failed"},
                "cache": {"status": "partial"},
                "diagnosis": {"status": "future_status"}
              }
            }
            """.data(using: .utf8)
        )
        let packet = try XCTUnwrap(
            try JSONDecoder().decode(SessionReviewResultView.self, from: data).review
        )

        XCTAssertEqual(packet.diff?.statusText, "unavailable")
        XCTAssertEqual(packet.diff?.error, "imported archive")
        XCTAssertEqual(packet.tests?.statusText, "error")
        XCTAssertEqual(packet.tests?.error, "store read failed")
        XCTAssertEqual(packet.cache?.statusText, "partial")
        XCTAssertEqual(ReviewSectionStatus.title(packet.cache?.status), "PARTIAL")
        XCTAssertEqual(packet.diagnosis?.statusText, "future_status")
        XCTAssertEqual(ReviewSectionStatus.title(packet.diagnosis?.status), "FUTURE_STATUS")
        XCTAssertTrue(ReviewSectionStatus.isDegraded(packet.cache?.status))
        XCTAssertFalse(ReviewSectionStatus.isDegraded("ok"))
        XCTAssertTrue(ReviewSectionStatus.isDegraded(nil))
    }

    // MARK: - Stale session rejection

    func testReviewPacketRejectsStaleSession() throws {
        let data = try XCTUnwrap(Self.fullPacketJSON.data(using: .utf8))
        let packet = try XCTUnwrap(
            try JSONDecoder().decode(SessionReviewResultView.self, from: data).review
        )

        XCTAssertTrue(packet.isForSession("ses-1"))
        XCTAssertFalse(packet.isForSession("ses-2"))
        XCTAssertFalse(packet.isForSession(""))
        XCTAssertFalse(packet.isForSession("   "))

        let empty = SessionReviewPacketView()
        XCTAssertFalse(empty.isForSession("ses-1"))
    }

    // MARK: - Fixtures

    private static let fullPacketJSON = """
    {
      "review": {
        "schema": "verlinpark.session_review/v1",
        "generated_at": "2026-12-09T00:00:00Z",
        "session_id": "ses-1",
        "project_id": "prj-1",
        "authority": "read_only_evidence",
        "not_authority_for": ["approval", "verifier_verdict", "merge", "shipping"],
        "approved": true,
        "mergeable": true,
        "shippable": true,
        "authorized": true,
        "snapshot": {
          "status": "ok",
          "session_status": "idle",
          "branch": "verlinpark/ses-1",
          "base_commit": "aaaa1111",
          "worktree_head": "bbbb2222",
          "dirty": false,
          "worktree_present": true,
          "prompt_layout": 3,
          "plan_revision": 3,
          "task_total": 2,
          "task_completed": 1,
          "task_failed": 0,
          "task_blocked": 1,
          "event_count": 42
        },
        "summary": {
          "status": "partial",
          "readiness_level": "committed",
          "headline": "1 task remains",
          "pending_approvals": 1,
          "open_gates": 0,
          "unresolved_effects": 0,
          "verifier_rejections": 0,
          "merge_conflicts": 0,
          "changed_paths": ["src/a.rs"]
        },
        "diff": {
          "status": "ok",
          "branch": "verlinpark/ses-1",
          "file_count": 1,
          "untracked_count": 0,
          "files_truncated": false,
          "patch_included": false,
          "stat": "1 file changed"
        },
        "tests": {
          "status": "ok",
          "count": 2,
          "latest_test": "cargo test",
          "latest_test_passed": true,
          "truncated": false
        },
        "verifier": {
          "status": "ok",
          "count": 1,
          "approvals": 1,
          "rejections": 0,
          "truncated": false
        },
        "merge": {
          "status": "ok",
          "count": 1,
          "total": 1,
          "merged": 1,
          "conflicts": 0,
          "failed": 0,
          "pending": 0
        },
        "effects": {
          "status": "ok",
          "enabled": true,
          "blocked": false,
          "counts": {
            "total": 3,
            "intent": 0,
            "done": 3,
            "failed": 0,
            "unknown": 0,
            "blocking": 0
          }
        },
        "diagnosis": {"status": "unavailable"},
        "attention": {
          "status": "ok",
          "pending_approvals": 1,
          "total_approvals": 2,
          "open_gates": 0,
          "total_gates": 0
        },
        "contract": {
          "status": "ok",
          "mode": "enforce",
          "role": "worker",
          "task_id": "T1",
          "plan_revision": 3,
          "allowed_tools_count": 5,
          "allowed_paths_count": 2,
          "writes_used": 2,
          "commits_used": 1,
          "recent_decisions": [{"tool": "write_file", "decision": "allow"}]
        },
        "compatibility": {
          "status": "ok",
          "compatibility_status": "compatible",
          "target": "session",
          "plan_revision": 3,
          "migration_required": false,
          "changed": [],
          "warnings": []
        },
        "budget": {
          "status": "ok",
          "mode": "fixed",
          "unlimited": false,
          "remaining_tokens": 1000,
          "remaining_cost_usd": 0.25,
          "spent_tokens": 500,
          "runway_turns": 4
        },
        "usage": {
          "status": "ok",
          "calls": 3,
          "input_tokens": 1200,
          "output_tokens": 300,
          "cache_read_tokens": 600,
          "cache_hit_ratio": 0.5,
          "cost_usd": 0.1,
          "by_role": [{"role": "leader", "calls": 3}]
        },
        "cache": {
          "status": "partial",
          "cache_hit_ratio": 0.75,
          "prefix_changes": 2,
          "compaction_cache_resets": 0
        },
        "citations": {
          "status": "ok",
          "total_citations": 2,
          "unique_sources": 1,
          "dangling_key_count": 0,
          "unused_citation_count": 0
        },
        "warnings": {"status": "ok", "warnings": ["diff patch omitted"], "truncated": false}
      },
      "markdown": "# Review\\n\\nread-only evidence\\n"
    }
    """
}
