import Foundation

// Read-only `session.review` models.
//
// The packet is bounded evidence composed by the daemon from existing
// projections and read-only Git inspection. Every section is optional and
// carries its own status (`ok`, `partial`, `unavailable`, or `error`) so one
// unavailable source never fails the whole packet. The client never derives
// approval, Verifier, merge, or shipping authority from any field here.
//
// These models intentionally cover only the subset the review card renders.
// Unknown fields are ignored and absent sections decode as `unavailable`.

/// Section status values. A future daemon status decodes as its lowercased
/// string rather than failing the whole packet.
enum ReviewSectionStatus: Sendable {
    static let ok = "ok"
    static let partial = "partial"
    static let unavailable = "unavailable"
    static let error = "error"

    static func normalized(_ raw: String?) -> String {
        let value = (raw ?? "").trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        if value.isEmpty {
            return unavailable
        }
        return value
    }

    static func title(_ raw: String?) -> String {
        normalized(raw).uppercased()
    }

    /// Any status other than `ok` is shown as degraded. This does not imply
    /// failure; `partial` and `unavailable` are honest evidence gaps.
    static func isDegraded(_ raw: String?) -> Bool {
        normalized(raw) != ok
    }
}

struct SessionReviewResultView: Codable, Sendable, Equatable {
    var review: SessionReviewPacketView?
    var markdown: String?
}

struct SessionReviewPacketView: Codable, Sendable, Equatable {
    var schema: String?
    var generatedAt: String?
    var sessionID: String?
    var projectID: String?
    var authority: String?
    var notAuthorityFor: [String]?
    var snapshot: ReviewSnapshotSectionView?
    var summary: ReviewSummarySectionView?
    var diff: ReviewDiffSectionView?
    var tests: ReviewTestsSectionView?
    var verifier: ReviewVerifierSectionView?
    var merge: ReviewMergeSectionView?
    var effects: ReviewEffectsSectionView?
    var diagnosis: ReviewDiagnosisSectionView?
    var attention: ReviewAttentionSectionView?
    var contract: ReviewContractSectionView?
    var compatibility: ReviewCompatibilitySectionView?
    var budget: ReviewBudgetSectionView?
    var usage: ReviewUsageSectionView?
    var cache: ReviewCacheSectionView?
    var citations: ReviewCitationsSectionView?
    var warnings: ReviewWarningsSectionView?
    var tasks: ReviewTasksSectionView?

    enum CodingKeys: String, CodingKey {
        case schema
        case generatedAt = "generated_at"
        case sessionID = "session_id"
        case projectID = "project_id"
        case authority
        case notAuthorityFor = "not_authority_for"
        case snapshot, summary, diff, tests, verifier, merge, effects, diagnosis
        case attention, contract, compatibility, budget, usage, cache, citations, warnings
        case tasks
    }

    var schemaLabel: String {
        guard let schema, !schema.isEmpty else { return "unknown schema" }
        return schema
    }

    var sessionIDValue: String {
        sessionID ?? ""
    }

    /// The daemon always reports `read_only_evidence`. An absent or different
    /// value is surfaced as-is instead of being replaced with a local claim.
    var authorityLabel: String {
        guard let authority, !authority.isEmpty else { return "unknown" }
        return authority
    }

    var notAuthorityForLabels: [String] {
        notAuthorityFor ?? []
    }

    var resolvedSnapshot: ReviewSnapshotSectionView {
        snapshot ?? ReviewSnapshotSectionView()
    }

    var resolvedSummary: ReviewSummarySectionView {
        summary ?? ReviewSummarySectionView()
    }

    var resolvedWarnings: ReviewWarningsSectionView {
        warnings ?? ReviewWarningsSectionView()
    }

    /// An absent plan-task section is an honest evidence gap, not a decode
    /// failure: it resolves to an `unavailable` section with no rows.
    var resolvedTasks: ReviewTasksSectionView {
        tasks ?? ReviewTasksSectionView(status: ReviewSectionStatus.unavailable)
    }

    /// Strict selection guard. A packet for another session is never applied.
    func isForSession(_ targetSessionID: String) -> Bool {
        let target = targetSessionID.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !target.isEmpty else { return false }
        return sessionID == target
    }
}

struct ReviewSnapshotSectionView: Codable, Sendable, Equatable {
    var status: String?
    var error: String?
    var sessionStatus: String?
    var goal: String?
    var branch: String?
    var baseCommit: String?
    var worktreeHead: String?
    var actualBranch: String?
    var dirty: Bool?
    var worktreePresent: Bool?
    var imported: Bool?
    var promptLayout: Int?
    var planRevision: Int?
    var taskTotal: Int?
    var taskCompleted: Int?
    var taskFailed: Int?
    var taskBlocked: Int?
    var eventCount: Int?

    enum CodingKeys: String, CodingKey {
        case status, error, goal, branch, dirty, imported
        case sessionStatus = "session_status"
        case baseCommit = "base_commit"
        case worktreeHead = "worktree_head"
        case actualBranch = "actual_branch"
        case worktreePresent = "worktree_present"
        case promptLayout = "prompt_layout"
        case planRevision = "plan_revision"
        case taskTotal = "task_total"
        case taskCompleted = "task_completed"
        case taskFailed = "task_failed"
        case taskBlocked = "task_blocked"
        case eventCount = "event_count"
    }

    var statusText: String {
        ReviewSectionStatus.normalized(status)
    }
}

struct ReviewSummarySectionView: Codable, Sendable, Equatable {
    var status: String?
    var error: String?
    var readinessLevel: String?
    var headline: String?
    var latestCommit: String?
    var latestTest: String?
    var latestTestPassed: Bool?
    var verifierLabel: String?
    var mergeLabel: String?
    var changedPaths: [String]?
    var remainingWork: [String]?
    var blockers: [String]?
    var pendingApprovals: Int?
    var openGates: Int?
    var unresolvedEffects: Int?
    var verifierRejections: Int?
    var mergeConflicts: Int?
    var diagnosisReason: String?

    enum CodingKeys: String, CodingKey {
        case status, error, headline, blockers
        case readinessLevel = "readiness_level"
        case latestCommit = "latest_commit"
        case latestTest = "latest_test"
        case latestTestPassed = "latest_test_passed"
        case verifierLabel = "verifier_label"
        case mergeLabel = "merge_label"
        case changedPaths = "changed_paths"
        case remainingWork = "remaining_work"
        case pendingApprovals = "pending_approvals"
        case openGates = "open_gates"
        case unresolvedEffects = "unresolved_effects"
        case verifierRejections = "verifier_rejections"
        case mergeConflicts = "merge_conflicts"
        case diagnosisReason = "diagnosis_reason"
    }

    var statusText: String {
        ReviewSectionStatus.normalized(status)
    }
}

struct ReviewDiffSectionView: Codable, Sendable, Equatable {
    var status: String?
    var error: String?
    var branch: String?
    var baseCommit: String?
    var headCommit: String?
    var stat: String?
    var fileCount: Int?
    var filesTruncated: Bool?
    var untrackedCount: Int?
    var patchIncluded: Bool?
    var patchBytes: Int?
    var patchLimitBytes: Int?
    var patchTruncated: Bool?

    enum CodingKeys: String, CodingKey {
        case status, error, branch, stat
        case baseCommit = "base_commit"
        case headCommit = "head_commit"
        case fileCount = "file_count"
        case filesTruncated = "files_truncated"
        case untrackedCount = "untracked_count"
        case patchIncluded = "patch_included"
        case patchBytes = "patch_bytes"
        case patchLimitBytes = "patch_limit_bytes"
        case patchTruncated = "patch_truncated"
    }

    var statusText: String {
        ReviewSectionStatus.normalized(status)
    }
}

struct ReviewTestsSectionView: Codable, Sendable, Equatable {
    var status: String?
    var error: String?
    var count: Int?
    var truncated: Bool?
    var latestTest: String?
    var latestTestPassed: Bool?
    var latestCommit: String?
    var warnings: [String]?

    enum CodingKeys: String, CodingKey {
        case status, error, count, truncated, warnings
        case latestTest = "latest_test"
        case latestTestPassed = "latest_test_passed"
        case latestCommit = "latest_commit"
    }

    var statusText: String {
        ReviewSectionStatus.normalized(status)
    }
}

struct ReviewVerifierSectionView: Codable, Sendable, Equatable {
    var status: String?
    var error: String?
    var count: Int?
    var approvals: Int?
    var rejections: Int?
    var truncated: Bool?
    var scannedEvents: Int?
    var windowLimit: Int?
    var note: String?

    enum CodingKeys: String, CodingKey {
        case status, error, count, approvals, rejections, truncated, note
        case scannedEvents = "scanned_events"
        case windowLimit = "window_limit"
    }

    var statusText: String {
        ReviewSectionStatus.normalized(status)
    }
}

struct ReviewMergeSectionView: Codable, Sendable, Equatable {
    var status: String?
    var error: String?
    var count: Int?
    var total: Int?
    var truncated: Bool?
    var latestStatus: String?
    var latestDetail: String?
    var merged: Int?
    var conflicts: Int?
    var failed: Int?
    var pending: Int?

    enum CodingKeys: String, CodingKey {
        case status, error, count, total, truncated, merged, conflicts, failed, pending
        case latestStatus = "latest_status"
        case latestDetail = "latest_detail"
    }

    var statusText: String {
        ReviewSectionStatus.normalized(status)
    }
}

struct ReviewEffectsSectionView: Codable, Sendable, Equatable {
    var status: String?
    var error: String?
    var enabled: Bool?
    var blocked: Bool?
    var blockReason: String?
    var counts: SessionEffectCounts?
    var truncated: Bool?

    enum CodingKeys: String, CodingKey {
        case status, error, enabled, blocked, counts, truncated
        case blockReason = "block_reason"
    }

    var statusText: String {
        ReviewSectionStatus.normalized(status)
    }
}

struct ReviewDiagnosisSectionView: Codable, Sendable, Equatable {
    var status: String?
    var error: String?
    var diagnosisStatus: String?
    var findings: [JSONValue]?
    var otherFailures: Int?
    var truncated: Bool?
    var warnings: [String]?

    enum CodingKeys: String, CodingKey {
        case status, error, findings, truncated, warnings
        case diagnosisStatus = "diagnosis_status"
        case otherFailures = "other_failures"
    }

    var statusText: String {
        ReviewSectionStatus.normalized(status)
    }

    var findingCount: Int {
        findings?.count ?? 0
    }
}

struct ReviewAttentionSectionView: Codable, Sendable, Equatable {
    var status: String?
    var error: String?
    var pendingApprovals: Int?
    var totalApprovals: Int?
    var openGates: Int?
    var totalGates: Int?
    var approvalsTruncated: Bool?
    var gatesTruncated: Bool?

    enum CodingKeys: String, CodingKey {
        case status, error
        case pendingApprovals = "pending_approvals"
        case totalApprovals = "total_approvals"
        case openGates = "open_gates"
        case totalGates = "total_gates"
        case approvalsTruncated = "approvals_truncated"
        case gatesTruncated = "gates_truncated"
    }

    var statusText: String {
        ReviewSectionStatus.normalized(status)
    }
}

struct ReviewContractSectionView: Codable, Sendable, Equatable {
    var status: String?
    var error: String?
    var mode: String?
    var contractHash: String?
    var role: String?
    var taskID: String?
    var planRevision: Int?
    var allowedToolsCount: Int?
    var allowedPathsCount: Int?
    var forbiddenPathsCount: Int?
    var egress: String?
    var unrestrictedScope: Bool?
    var writesUsed: Int?
    var bytesUsed: Int?
    var commitsUsed: Int?
    var recentDecisions: [JSONValue]?
    var decisionsTruncated: Bool?

    enum CodingKeys: String, CodingKey {
        case status, error, mode, role, egress
        case contractHash = "contract_hash"
        case taskID = "task_id"
        case planRevision = "plan_revision"
        case allowedToolsCount = "allowed_tools_count"
        case allowedPathsCount = "allowed_paths_count"
        case forbiddenPathsCount = "forbidden_paths_count"
        case unrestrictedScope = "unrestricted_scope"
        case writesUsed = "writes_used"
        case bytesUsed = "bytes_used"
        case commitsUsed = "commits_used"
        case recentDecisions = "recent_decisions"
        case decisionsTruncated = "decisions_truncated"
    }

    var statusText: String {
        ReviewSectionStatus.normalized(status)
    }

    var decisionCount: Int {
        recentDecisions?.count ?? 0
    }
}

struct ReviewCompatibilitySectionView: Codable, Sendable, Equatable {
    var status: String?
    var error: String?
    var compatibilityStatus: String?
    var target: String?
    var planRevision: Int?
    var snapshotAgeSecs: Int?
    var migrationRequired: Bool?
    var changed: [JSONValue]?
    var warnings: [String]?
    var changesTruncated: Bool?

    enum CodingKeys: String, CodingKey {
        case status, error, target, changed, warnings
        case compatibilityStatus = "compatibility_status"
        case planRevision = "plan_revision"
        case snapshotAgeSecs = "snapshot_age_secs"
        case migrationRequired = "migration_required"
        case changesTruncated = "changes_truncated"
    }

    var statusText: String {
        ReviewSectionStatus.normalized(status)
    }

    var changeCount: Int {
        changed?.count ?? 0
    }
}

struct ReviewBudgetSectionView: Codable, Sendable, Equatable {
    var status: String?
    var error: String?
    var mode: String?
    var unlimited: Bool?
    var effectiveTokenBudget: Int?
    var effectiveCostBudgetUSD: Double?
    var effectiveTimeBudgetSecs: Int?
    var hardTokenCap: Int?
    var hardCostCapUSD: Double?
    var hardWallClockSecs: Int?
    var spentTokens: Int?
    var spentCostUSD: Double?
    var elapsedSecs: Int?
    var remainingTokens: Int?
    var remainingCostUSD: Double?
    var remainingSecs: Int?
    var runwayTurns: Int?
    var runwayCostUSD: Double?
    var runwaySecs: Int?
    var forecastSource: String?

    enum CodingKeys: String, CodingKey {
        case status, error, mode, unlimited
        case effectiveTokenBudget = "effective_token_budget"
        case effectiveCostBudgetUSD = "effective_cost_budget_usd"
        case effectiveTimeBudgetSecs = "effective_time_budget_secs"
        case hardTokenCap = "hard_token_cap"
        case hardCostCapUSD = "hard_cost_cap_usd"
        case hardWallClockSecs = "hard_wall_clock_secs"
        case spentTokens = "spent_tokens"
        case spentCostUSD = "spent_cost_usd"
        case elapsedSecs = "elapsed_secs"
        case remainingTokens = "remaining_tokens"
        case remainingCostUSD = "remaining_cost_usd"
        case remainingSecs = "remaining_secs"
        case runwayTurns = "runway_turns"
        case runwayCostUSD = "runway_cost_usd"
        case runwaySecs = "runway_secs"
        case forecastSource = "forecast_source"
    }

    var statusText: String {
        ReviewSectionStatus.normalized(status)
    }
}

struct ReviewUsageSectionView: Codable, Sendable, Equatable {
    var status: String?
    var error: String?
    var calls: Int?
    var inputTokens: Int?
    var outputTokens: Int?
    var cacheReadTokens: Int?
    var cacheWriteTokens: Int?
    var cacheHitRatio: Double?
    var costUSD: Double?
    var byRole: [JSONValue]?
    var rolesTruncated: Bool?

    enum CodingKeys: String, CodingKey {
        case status, error, calls
        case inputTokens = "input_tokens"
        case outputTokens = "output_tokens"
        case cacheReadTokens = "cache_read_tokens"
        case cacheWriteTokens = "cache_write_tokens"
        case cacheHitRatio = "cache_hit_ratio"
        case costUSD = "cost_usd"
        case byRole = "by_role"
        case rolesTruncated = "roles_truncated"
    }

    var statusText: String {
        ReviewSectionStatus.normalized(status)
    }

    var roleCount: Int {
        byRole?.count ?? 0
    }
}

struct ReviewCacheSectionView: Codable, Sendable, Equatable {
    var status: String?
    var error: String?
    var cacheEpoch: String?
    var cacheEpochSource: String?
    var inputTokens: Int?
    var outputTokens: Int?
    var cacheReadTokens: Int?
    var cacheWriteTokens: Int?
    var cacheHitRatio: Double?
    var providerCacheMisses: Int?
    var prefixChanges: Int?
    var compactionCacheResets: Int?
    var compactionLostCacheUSD: Double?

    enum CodingKeys: String, CodingKey {
        case status, error
        case cacheEpoch = "cache_epoch"
        case cacheEpochSource = "cache_epoch_source"
        case inputTokens = "input_tokens"
        case outputTokens = "output_tokens"
        case cacheReadTokens = "cache_read_tokens"
        case cacheWriteTokens = "cache_write_tokens"
        case cacheHitRatio = "cache_hit_ratio"
        case providerCacheMisses = "provider_cache_misses"
        case prefixChanges = "prefix_changes"
        case compactionCacheResets = "compaction_cache_resets"
        case compactionLostCacheUSD = "compaction_lost_cache_usd"
    }

    var statusText: String {
        ReviewSectionStatus.normalized(status)
    }
}

struct ReviewCitationsSectionView: Codable, Sendable, Equatable {
    var status: String?
    var error: String?
    var messagesWithCitations: Int?
    var messagesWithoutCitations: Int?
    var totalCitations: Int?
    var uniqueSources: Int?
    var danglingKeyCount: Int?
    var unusedCitationCount: Int?
    var messagesTruncated: Bool?

    enum CodingKeys: String, CodingKey {
        case status, error
        case messagesWithCitations = "messages_with_citations"
        case messagesWithoutCitations = "messages_without_citations"
        case totalCitations = "total_citations"
        case uniqueSources = "unique_sources"
        case danglingKeyCount = "dangling_key_count"
        case unusedCitationCount = "unused_citation_count"
        case messagesTruncated = "messages_truncated"
    }

    var statusText: String {
        ReviewSectionStatus.normalized(status)
    }
}

struct ReviewWarningsSectionView: Codable, Sendable, Equatable {
    var status: String?
    var warnings: [String]?
    var truncated: Bool?

    enum CodingKeys: String, CodingKey {
        case status, warnings, truncated
    }

    var statusText: String {
        ReviewSectionStatus.normalized(status)
    }
}

/// Display-side bounds for the plan-task section. The daemon already bounds
/// its payload; these limits keep legacy or hand-written rows compact and
/// stop a hostile title from dominating the card.
enum ReviewTaskText {
    static let maxTaskIDChars = 48
    static let maxTitleChars = 96
    static let maxDepartmentChars = 48
    static let maxStatusChars = 24
    static let maxHintChars = 72
    static let maxVisibleRows = 12

    static func bounded(_ value: String, limit: Int) -> String {
        let trimmed = value.trimmingCharacters(in: .whitespacesAndNewlines)
        guard limit > 0, trimmed.count > limit else { return trimmed }
        let end = trimmed.index(trimmed.startIndex, offsetBy: limit - 1)
        return String(trimmed[..<end]) + "…"
    }

    static func optionalText(_ value: String?, limit: Int) -> String? {
        guard let value else { return nil }
        let bounded = bounded(value, limit: limit)
        return bounded.isEmpty ? nil : bounded
    }
}

/// One read-only plan-task row from `review.tasks.entries`. Every field is
/// optional and default-tolerant; the row never implies retry, cancellation,
/// or edit authority.
struct ReviewTaskEntryView: Codable, Sendable, Equatable, Identifiable {
    var taskID: String?
    var title: String?
    var status: String?
    var department: String?
    var priority: Int?
    var attempts: Int?
    var dependencies: [String]?
    var writeScope: [String]?
    var acceptance: [String]?
    var lastError: String?

    enum CodingKeys: String, CodingKey {
        case title, status, department, priority, attempts, dependencies, acceptance
        case taskID = "task_id"
        case writeScope = "write_scope"
        case lastError = "last_error"
    }

    var id: String {
        taskIDText
    }

    var taskIDText: String {
        ReviewTaskText.optionalText(taskID, limit: ReviewTaskText.maxTaskIDChars) ?? "—"
    }

    var titleText: String {
        ReviewTaskText.optionalText(title, limit: ReviewTaskText.maxTitleChars) ?? "Untitled task"
    }

    /// Task status is a task lifecycle value, not a section status. Unknown
    /// values are kept rather than replaced with a local guess.
    var statusText: String {
        let raw = (status ?? "").trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        return raw.isEmpty ? "unknown" : ReviewTaskText.bounded(raw, limit: ReviewTaskText.maxStatusChars)
    }

    var departmentText: String {
        ReviewTaskText.optionalText(department, limit: ReviewTaskText.maxDepartmentChars) ?? "—"
    }

    var attemptsText: String {
        "\(attempts ?? 0) attempt\(attempts == 1 ? "" : "s")"
    }

    /// Counts only; the card never dumps the full scope or acceptance list.
    var writeScopeHint: String? {
        Self.hint(writeScope, singular: "path", plural: "paths")
    }

    var acceptanceHint: String? {
        Self.hint(acceptance, singular: "check", plural: "checks")
    }

    var dependencyHint: String? {
        Self.hint(dependencies, singular: "dependency", plural: "dependencies")
    }

    /// Compact one-line context: `2 paths · 3 checks · 1 dependency`.
    var contextHint: String? {
        let parts = [writeScopeHint, acceptanceHint, dependencyHint].compactMap(\.self)
        guard !parts.isEmpty else { return nil }
        return ReviewTaskText.bounded(
            parts.joined(separator: " · "),
            limit: ReviewTaskText.maxHintChars
        )
    }

    var lastErrorText: String? {
        ReviewTaskText.optionalText(lastError, limit: ReviewTaskText.maxTitleChars)
    }

    private static func hint(_ values: [String]?, singular: String, plural: String) -> String? {
        guard let values else { return nil }
        let count = values.count
        guard count > 0 else { return nil }
        return "\(count) \(count == 1 ? singular : plural)"
    }
}

/// The `review.tasks` section: a bounded list of plan-task rows plus its own
/// status, count, and truncation marker.
struct ReviewTasksSectionView: Codable, Sendable, Equatable {
    var status: String?
    var error: String?
    var entries: [ReviewTaskEntryView]?
    var count: Int?
    var total: Int?
    var truncated: Bool?

    enum CodingKeys: String, CodingKey {
        case status, error, entries, count, total, truncated
    }

    var statusText: String {
        ReviewSectionStatus.normalized(status)
    }

    var resolvedEntries: [ReviewTaskEntryView] {
        entries ?? []
    }

    var visibleEntries: [ReviewTaskEntryView] {
        Array(resolvedEntries.prefix(ReviewTaskText.maxVisibleRows))
    }

    var hiddenEntryCount: Int {
        max(0, resolvedEntries.count - ReviewTaskText.maxVisibleRows)
    }

    /// `count/total` when the daemon reports both, otherwise whichever exists.
    var countLabel: String? {
        switch (count, total) {
        case let (count?, total?):
            "\(count)/\(total)"
        case let (count?, nil):
            "\(count)"
        case let (nil, total?):
            "—/\(total)"
        case (nil, nil):
            nil
        }
    }

    var emptyMessage: String {
        if statusText == ReviewSectionStatus.unavailable {
            return "The daemon did not report a plan-task section."
        }
        if statusText == ReviewSectionStatus.error {
            return "The plan-task section failed; no task rows are available."
        }
        if statusText == ReviewSectionStatus.partial, resolvedEntries.isEmpty {
            return "No task rows returned; the plan-task evidence is partial."
        }
        return "No plan tasks reported."
    }
}
