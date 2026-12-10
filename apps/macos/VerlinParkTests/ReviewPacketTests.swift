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

    // MARK: - Plan tasks

    func testReviewTasksSectionDecodesFullRows() throws {
        let data = try XCTUnwrap(Self.tasksPacketJSON.data(using: .utf8))
        let packet = try XCTUnwrap(
            try JSONDecoder().decode(SessionReviewResultView.self, from: data).review
        )
        let tasks = packet.resolvedTasks

        XCTAssertEqual(tasks.statusText, "ok")
        XCTAssertNil(tasks.error)
        XCTAssertEqual(tasks.count, 2)
        XCTAssertEqual(tasks.total, 2)
        XCTAssertEqual(tasks.countLabel, "2/2")
        XCTAssertEqual(tasks.truncated, false)
        XCTAssertEqual(tasks.resolvedEntries.count, 2)
        XCTAssertEqual(tasks.visibleEntries.count, 2)
        XCTAssertEqual(tasks.hiddenEntryCount, 0)

        let first = try XCTUnwrap(tasks.resolvedEntries.first)
        XCTAssertEqual(first.id, "T1")
        XCTAssertEqual(first.taskID, "T1")
        XCTAssertEqual(first.title, "Add review card")
        XCTAssertEqual(first.titleText, "Add review card")
        XCTAssertEqual(first.status, "completed")
        XCTAssertEqual(first.statusText, "completed")
        XCTAssertEqual(first.department, "engineering")
        XCTAssertEqual(first.departmentText, "engineering")
        XCTAssertEqual(first.priority, 0)
        XCTAssertEqual(first.attempts, 2)
        XCTAssertEqual(first.attemptsText, "2 attempts")
        XCTAssertEqual(first.dependencies, ["T0"])
        XCTAssertEqual(first.dependencyHint, "1 dependency")
        XCTAssertEqual(first.writeScope, ["src/a.rs", "src/b.rs"])
        XCTAssertEqual(first.writeScopeHint, "2 paths")
        XCTAssertEqual(first.acceptance, ["tests pass", "no warnings", "docs updated"])
        XCTAssertEqual(first.acceptanceHint, "3 checks")
        XCTAssertEqual(first.contextHint, "2 paths · 3 checks · 1 dependency")
        XCTAssertNil(first.lastErrorText)

        let second = try XCTUnwrap(tasks.resolvedEntries.last)
        XCTAssertEqual(second.statusText, "failed")
        XCTAssertEqual(second.attemptsText, "1 attempt")
        XCTAssertEqual(second.lastErrorText, "test suite failed")
        XCTAssertEqual(second.contextHint, "1 path")
    }

    func testReviewTasksSectionAbsentDecodesAsUnavailable() throws {
        let data = try XCTUnwrap(
            """
            {
              "review": {
                "session_id": "ses-4",
                "summary": {"status": "ok"},
                "tasks": {}
              }
            }
            """.data(using: .utf8)
        )
        let packet = try XCTUnwrap(
            try JSONDecoder().decode(SessionReviewResultView.self, from: data).review
        )

        XCTAssertNotNil(packet.tasks)
        let tasks = packet.resolvedTasks
        XCTAssertEqual(tasks.statusText, "unavailable")
        XCTAssertEqual(tasks.resolvedEntries, [])
        XCTAssertEqual(tasks.visibleEntries, [])
        XCTAssertNil(tasks.countLabel)
        XCTAssertEqual(tasks.emptyMessage, "The daemon did not report a plan-task section.")

        let missing = try XCTUnwrap(
            try JSONDecoder().decode(
                SessionReviewResultView.self,
                from: XCTUnwrap(
                    """
                    {"review": {"session_id": "ses-5"}}
                    """.data(using: .utf8)
                )
            ).review
        )
        XCTAssertNil(missing.tasks)
        XCTAssertEqual(missing.resolvedTasks.statusText, "unavailable")
        XCTAssertEqual(missing.resolvedTasks.resolvedEntries, [])
    }

    func testReviewTasksSectionRendersPartialAndErrorStatus() throws {
        let data = try XCTUnwrap(
            """
            {
              "review": {
                "session_id": "ses-6",
                "tasks": {
                  "status": "partial",
                  "entries": [{"task_id": "T1", "status": "running", "department": "research"}],
                  "count": 1,
                  "total": 3,
                  "truncated": true
                }
              }
            }
            """.data(using: .utf8)
        )
        let partial = try XCTUnwrap(
            try JSONDecoder().decode(SessionReviewResultView.self, from: data).review
        ).resolvedTasks

        XCTAssertEqual(partial.statusText, "partial")
        XCTAssertTrue(ReviewSectionStatus.isDegraded(partial.status))
        XCTAssertEqual(partial.countLabel, "1/3")
        XCTAssertEqual(partial.truncated, true)
        XCTAssertEqual(partial.resolvedEntries.count, 1)
        XCTAssertEqual(partial.emptyMessage, "No plan tasks reported.")

        let errorData = try XCTUnwrap(
            """
            {
              "review": {
                "session_id": "ses-7",
                "tasks": {"status": "error", "error": "projection read failed", "entries": []}
              }
            }
            """.data(using: .utf8)
        )
        let error = try XCTUnwrap(
            try JSONDecoder().decode(SessionReviewResultView.self, from: errorData).review
        ).resolvedTasks

        XCTAssertEqual(error.statusText, "error")
        XCTAssertEqual(error.error, "projection read failed")
        XCTAssertNil(error.countLabel)
        XCTAssertEqual(error.emptyMessage, "The plan-task section failed; no task rows are available.")

        let partialEmpty = try XCTUnwrap(
            """
            {"review": {"session_id": "ses-8", "tasks": {"status": "partial", "entries": []}}}
            """.data(using: .utf8)
        )
        let emptyPartial = try XCTUnwrap(
            try JSONDecoder().decode(SessionReviewResultView.self, from: partialEmpty).review
        ).resolvedTasks
        XCTAssertEqual(emptyPartial.emptyMessage, "No task rows returned; the plan-task evidence is partial.")
    }

    func testReviewTasksSectionBoundsVisibleRowsAndCountLabels() throws {
        let entries = (1 ... 15)
            .map { #"{"task_id": "T\#($0)", "title": "Task \#($0)", "status": "pending"}"# }
            .joined(separator: ",")
        let data = try XCTUnwrap(
            """
            {"review": {"session_id": "ses-10", "tasks": {
              "status": "ok",
              "entries": [\(entries)],
              "count": 15,
              "total": 40,
              "truncated": true
            }}}
            """.data(using: .utf8)
        )
        let tasks = try XCTUnwrap(
            try JSONDecoder().decode(SessionReviewResultView.self, from: data).review
        ).resolvedTasks

        XCTAssertEqual(tasks.resolvedEntries.count, 15)
        XCTAssertEqual(tasks.visibleEntries.count, ReviewTaskText.maxVisibleRows)
        XCTAssertEqual(tasks.visibleEntries.last?.taskID, "T12")
        XCTAssertEqual(tasks.hiddenEntryCount, 3)
        XCTAssertEqual(tasks.countLabel, "15/40")

        let countOnly = ReviewTasksSectionView(status: "ok", count: 4)
        XCTAssertEqual(countOnly.countLabel, "4")
        let totalOnly = ReviewTasksSectionView(status: "ok", total: 9)
        XCTAssertEqual(totalOnly.countLabel, "—/9")
        let neither = ReviewTasksSectionView(status: "ok")
        XCTAssertNil(neither.countLabel)
    }

    func testReviewTaskEntryBoundsLongDisplayStrings() throws {
        let longTitle = String(repeating: "A", count: 400)
        let longDepartment = String(repeating: "B", count: 200)
        let longTaskID = String(repeating: "C", count: 120)
        let longError = String(repeating: "D", count: 300)
        let data = try XCTUnwrap(
            """
            {"review": {"session_id": "ses-11", "tasks": {"status": "ok", "entries": [{
              "task_id": "\(longTaskID)",
              "title": "\(longTitle)",
              "status": "BLOCKED",
              "department": "\(longDepartment)",
              "write_scope": ["a", "b", "c", "d"],
              "acceptance": ["a"],
              "last_error": "\(longError)"
            }]}}}
            """.data(using: .utf8)
        )
        let entry = try XCTUnwrap(
            try JSONDecoder().decode(SessionReviewResultView.self, from: data)
                .review?.resolvedTasks.resolvedEntries.first
        )

        XCTAssertEqual(entry.taskIDText.count, ReviewTaskText.maxTaskIDChars)
        XCTAssertTrue(entry.taskIDText.hasSuffix("…"))
        XCTAssertEqual(entry.titleText.count, ReviewTaskText.maxTitleChars)
        XCTAssertTrue(entry.titleText.hasSuffix("…"))
        XCTAssertEqual(entry.departmentText.count, ReviewTaskText.maxDepartmentChars)
        XCTAssertTrue(entry.departmentText.hasSuffix("…"))
        XCTAssertEqual(entry.statusText, "blocked")
        XCTAssertEqual(entry.lastErrorText?.count, ReviewTaskText.maxTitleChars)
        XCTAssertEqual(entry.writeScopeHint, "4 paths")
        XCTAssertEqual(entry.acceptanceHint, "1 check")
        XCTAssertLessThanOrEqual(
            try XCTUnwrap(entry.contextHint).count,
            ReviewTaskText.maxHintChars
        )

        XCTAssertEqual(ReviewTaskText.bounded("short", limit: 10), "short")
        XCTAssertEqual(ReviewTaskText.bounded("  padded  ", limit: 10), "padded")
        XCTAssertEqual(ReviewTaskText.bounded("abcdefghij", limit: 5).count, 5)
        XCTAssertNil(ReviewTaskText.optionalText("   ", limit: 5))

        let blank = ReviewTaskEntryView()
        XCTAssertEqual(blank.taskIDText, "—")
        XCTAssertEqual(blank.titleText, "Untitled task")
        XCTAssertEqual(blank.statusText, "unknown")
        XCTAssertEqual(blank.departmentText, "—")
        XCTAssertEqual(blank.attemptsText, "0 attempts")
        XCTAssertNil(blank.contextHint)
        XCTAssertNil(blank.lastErrorText)
    }

    // MARK: - Fixtures

    private static let tasksPacketJSON = """
    {
      "review": {
        "schema": "verlinpark.session_review/v1",
        "session_id": "ses-3",
        "tasks": {
          "status": "ok",
          "error": null,
          "entries": [
            {
              "task_id": "T1",
              "title": "Add review card",
              "status": "completed",
              "department": "engineering",
              "priority": 0,
              "attempts": 2,
              "dependencies": ["T0"],
              "write_scope": ["src/a.rs", "src/b.rs"],
              "acceptance": ["tests pass", "no warnings", "docs updated"],
              "last_error": null
            },
            {
              "task_id": "T2",
              "title": "Fix flaky test",
              "status": "failed",
              "department": "engineering",
              "priority": 1,
              "attempts": 1,
              "dependencies": [],
              "write_scope": ["tests/b.rs"],
              "acceptance": [],
              "last_error": "test suite failed"
            }
          ],
          "count": 2,
          "total": 2,
          "truncated": false
        }
      }
    }
    """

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
