import Foundation

/// A read-only snapshot assembled from the usage, context, and optional cache
/// RPCs. It contains only values the daemon reported (or values derived from
/// those numbers); the view layer never invents usage.
struct EfficiencySnapshot: Equatable, Sendable {
    enum Scope: Equatable, Sendable {
        case session
        case project
    }

    let scope: Scope
    let cacheHitRatio: Double?
    let inputTokens: Int?
    let cacheReadTokens: Int?
    let cacheWriteTokens: Int?
    let uncachedInputTokens: Int?
    let cacheReadRatio: Double?
    let cacheWriteRatio: Double?
    let estimatedSavingsUSD: Double?
    let cacheCalls: Int?
    let lastMissReason: String?
    let lastCacheTTL: String?
    let lastBreakpoints: Int?
    let lastFirstTokenMS: Int?
    let recentCacheCalls: [SessionCacheCall]
    let outputTokens: Int?
    let totalCostUsd: Double?
    let sessionCount: Int?
    let taskCount: Int?
    let contextEstimatedTokens: Int?
    let contextWindow: Int?
    let contextThresholdTokens: Int?
    let contextHardLimitTokens: Int?
    let contextMessages: Int?
    let compactionCount: Int?
    let checkpointCount: Int?
    let latestCheckpointID: String?
    let compactionLatencyMs: Int?
    let compactionTokensBefore: Int?
    let compactionTokensAfter: Int?
    let compactionBackgroundReuse: Bool?
    let compactionFallbackToSync: Bool?
    let toolOutputEntries: Int?
    let toolOutputBytes: Int?
    let toolOutputActiveEntries: Int?
    let toolOutputEnabled: Bool?
    let toolOutputSpillThresholdBytes: Int?
    let toolOutputPreviewBytes: Int?
    let toolOutputRetentionSecs: Int?
    let toolOutputMaxEntries: Int?
    let preambleTokensEstimate: Int?
    let promptPrefixHash: String?
    let governor: GovernorSessionStatus?
    let ratioIsFromDaemon: Bool
    // L5 cache-panel telemetry. All values are daemon-reported or derived from
    // daemon-reported token counts; the view never invents a ratio.
    let cacheMissTokens: Int?
    let theoreticalMaxHitRatio: Double?
    let cacheEpoch: String?
    let cacheEpochSource: String?
    let appendOnlyCalls: Int?
    let appendOnlyBreaks: Int?
    let lastAppendOnly: Bool?
    let hitRatioP50: Double?
    let hitRatioP95: Double?
    let theoreticalMaxP50: Double?
    let theoreticalMaxP95: Double?
    let costUSD: Double?
    let cacheEpochTimeline: [SessionCacheEpochBucket]
    let perRole: [SessionCacheRoleBucket]
    let topMissReasons: [SessionCacheCountBucket]
    let crossSessionReuseSessions: Int?
    let crossSessionHitTokens: Int?
    let crossSessionCallsObserved: Int?
    let compactionLostCacheUSD: Double?
    let toolBundle: String?

    var contextUsageFraction: Double? {
        guard let contextEstimatedTokens, let contextWindow, contextWindow > 0 else {
            return nil
        }
        return min(1, max(0, Double(contextEstimatedTokens) / Double(contextWindow)))
    }

    /// Uncached prompt tokens. Prefer the daemon's explicit value and otherwise
    /// normalize total input by the cache-read subset (never negative).
    var resolvedCacheMissTokens: Int? {
        if let cacheMissTokens {
            return max(0, cacheMissTokens)
        }
        guard let inputTokens else { return nil }
        return max(0, inputTokens - max(0, cacheReadTokens ?? 0))
    }

    /// How many percentage points of append-only headroom the provider did not
    /// serve. A positive value is not automatically a fault: the new tail must
    /// miss. The audit explains the difference.
    var cacheHeadroomGap: Double? {
        guard let theoreticalMaxHitRatio, let cacheHitRatio else { return nil }
        return max(0, theoreticalMaxHitRatio - cacheHitRatio)
    }

    var appendOnlyKnownCalls: Int? {
        guard let appendOnlyCalls, let appendOnlyBreaks else { return nil }
        return appendOnlyCalls + appendOnlyBreaks
    }

    var costPerSession: Double? {
        EfficiencyMetrics.average(total: totalCostUsd, count: sessionCount)
    }

    var costPerTask: Double? {
        EfficiencyMetrics.average(total: totalCostUsd, count: taskCount)
    }
}

/// One prompt section key and its character count. Used by the read-only
/// prompt/schema profile; the caller bounds the list.
struct PromptSectionCharRow: Equatable, Sendable, Identifiable {
    var id: String {
        key
    }

    let key: String
    let chars: Int
}

/// Pure efficiency math and formatting shared by the dashboard card, the Stage
/// context popover, and tests.
enum EfficiencyMetrics {
    /// Below this share the dashboard surfaces the ratio in the warning color.
    static let lowCacheHitRatio = 0.5

    // MARK: - Ratios

    static func clampRatio(_ value: Double) -> Double? {
        guard value.isFinite else { return nil }
        return min(1, max(0, value))
    }

    static func cacheHitRatio(_ totals: UsageTotals) -> Double? {
        if let reported = totals.cacheHitRatio {
            return clampRatio(reported)
        }
        return cacheHitRatio(
            cacheReadTokens: totals.cacheReadTokens,
            cacheWriteTokens: totals.cacheWriteTokens,
            uncachedInputTokens: uncachedInputTokens(totals)
        )
    }

    static func cacheHitRatio(_ status: SessionCacheStatus) -> Double? {
        if let reported = status.cacheHitRatio {
            return clampRatio(reported)
        }
        return cacheHitRatio(
            cacheReadTokens: status.cacheReadTokens,
            cacheWriteTokens: status.cacheWriteTokens,
            uncachedInputTokens: status.resolvedUncachedInputTokens
        )
    }

    /// `cache_read / (uncached_input + cache_read + cache_write)`.
    ///
    /// `UsageTotals.inputTokens` includes cache reads/writes (ADR-0138), so the
    /// caller must pass the normalized uncached remainder. A zero denominator
    /// means there is no ratio to report.
    static func cacheHitRatio(
        cacheReadTokens: Int?,
        cacheWriteTokens: Int?,
        uncachedInputTokens: Int?
    ) -> Double? {
        let read = max(0, cacheReadTokens ?? 0)
        let write = max(0, cacheWriteTokens ?? 0)
        let uncached = max(0, uncachedInputTokens ?? 0)
        let denominator = uncached + read + write
        guard denominator > 0 else { return nil }
        return clampRatio(Double(read) / Double(denominator))
    }

    static func uncachedInputTokens(_ totals: UsageTotals) -> Int {
        let cacheTotal = max(0, totals.cacheReadTokens ?? 0)
            + max(0, totals.cacheWriteTokens ?? 0)
        return max(0, totals.inputTokens - cacheTotal)
    }

    static func isLowCacheHitRatio(_ ratio: Double?) -> Bool {
        guard let ratio else { return false }
        return ratio < lowCacheHitRatio
    }

    /// Stable operator-facing labels for the daemon's derived miss reasons.
    /// Unknown values stay visible instead of being mapped to a false cause.
    static func missReasonLabel(_ reason: String) -> String {
        switch reason {
        case "first_call": "first call"
        case "tail_delta": "new tail"
        case "prefix_changed": "prefix changed"
        case "tools_changed": "tools changed"
        case "project_changed": "project changed"
        case "ttl_or_provider_miss": "TTL or provider miss"
        case "provider_cache_miss": "provider miss"
        case "compaction_reset": "compaction reset"
        case "unknown": "unknown"
        default: reason
        }
    }

    // MARK: - Snapshot assembly

    static func makeSnapshot(
        projectUsage: ProjectUsageResult?,
        usage: UsageLedgerResult?,
        context: SessionContextStatus?,
        cache: SessionCacheStatus?,
        toolOutputs: ToolOutputStatus?,
        governor: GovernorSessionStatus? = nil,
        eventTypes: [String],
        latestPrefixHash: String?
    ) -> EfficiencySnapshot? {
        guard projectUsage != nil || usage != nil || context != nil || cache != nil
            || toolOutputs != nil || governor != nil
        else {
            return nil
        }

        let totals = usage?.totals ?? projectUsage?.totals
        let scope: EfficiencySnapshot.Scope = usage != nil ? .session : .project

        let reportedRatio = cache?.cacheHitRatio ?? totals?.cacheHitRatio
        let ratio: Double?
        let ratioIsFromDaemon: Bool
        if let reportedRatio, let clamped = clampRatio(reportedRatio) {
            ratio = clamped
            ratioIsFromDaemon = true
        } else if let cache,
                  cache.cacheReadTokens != nil || cache.cacheWriteTokens != nil,
                  cache.resolvedUncachedInputTokens != nil
        {
            ratio = cacheHitRatio(cache)
            ratioIsFromDaemon = false
        } else if let totals {
            ratio = cacheHitRatio(totals)
            ratioIsFromDaemon = false
        } else {
            ratio = nil
            ratioIsFromDaemon = false
        }

        let contextUsage = context?.usage
        let cacheReadTokens = cache?.cacheReadTokens ?? totals?.cacheReadTokens
        let cacheWriteTokens = cache?.cacheWriteTokens ?? totals?.cacheWriteTokens
        let uncachedInputTokens: Int? = if let cache, cache.resolvedUncachedInputTokens != nil {
            cache.resolvedUncachedInputTokens
        } else if let totals {
            EfficiencyMetrics.uncachedInputTokens(totals)
        } else {
            nil
        }

        return EfficiencySnapshot(
            scope: scope,
            cacheHitRatio: ratio,
            inputTokens: cache?.inputTokens ?? totals?.inputTokens,
            cacheReadTokens: cacheReadTokens,
            cacheWriteTokens: cacheWriteTokens,
            uncachedInputTokens: uncachedInputTokens,
            cacheReadRatio: cache?.cacheReadRatio,
            cacheWriteRatio: cache?.cacheWriteRatio,
            estimatedSavingsUSD: cache?.estimatedSavingsUSD,
            cacheCalls: cache?.cacheCalls,
            lastMissReason: cache?.lastMissReason,
            lastCacheTTL: cache?.lastCacheTTL,
            lastBreakpoints: cache?.lastBreakpoints,
            lastFirstTokenMS: cache?.lastFirstTokenMS,
            recentCacheCalls: cache?.recentCalls ?? [],
            outputTokens: totals?.outputTokens,
            totalCostUsd: totals?.costUsd,
            sessionCount: usage != nil ? 1 : projectUsage?.sessions.count,
            taskCount: totals?.byTask.count,
            contextEstimatedTokens: contextUsage?.estimatedTokens,
            contextWindow: contextUsage?.contextWindow,
            contextThresholdTokens: contextUsage?.thresholdTokens,
            contextHardLimitTokens: contextUsage?.hardLimitTokens,
            contextMessages: contextUsage?.messages,
            compactionCount: context?.compactionCount ?? compactionCount(
                eventTypes: eventTypes,
                hasLastCompaction: context?.lastCompaction != nil
            ),
            checkpointCount: context?.checkpointCount,
            latestCheckpointID: context?.latestCheckpointID,
            compactionLatencyMs: context?.lastCompaction?.latencyMs
                ?? context?.lastCompactionLatencyMs,
            compactionTokensBefore: context?.lastCompaction?.estimatedTokensBefore
                ?? context?.lastCompactionTokensBefore,
            compactionTokensAfter: context?.lastCompaction?.estimatedTokensAfter
                ?? context?.lastCompactionTokensAfter,
            compactionBackgroundReuse: context?.lastCompaction?.backgroundReuse
                ?? context?.compactionBackgroundReuse,
            compactionFallbackToSync: context?.lastCompaction?.fallbackToSync
                ?? context?.compactionFallbackToSync,
            toolOutputEntries: toolOutputs?.entries,
            toolOutputBytes: toolOutputs?.totalBytes,
            toolOutputActiveEntries: toolOutputs?.activeEntries,
            toolOutputEnabled: toolOutputs?.policy.enabled,
            toolOutputSpillThresholdBytes: toolOutputs?.policy.spillThresholdBytes,
            toolOutputPreviewBytes: toolOutputs?.policy.previewBytes,
            toolOutputRetentionSecs: toolOutputs?.policy.retentionSecs,
            toolOutputMaxEntries: toolOutputs?.policy.maxEntries,
            preambleTokensEstimate: cache?.preambleTokensEstimate
                ?? contextUsage?.preambleTokensEstimate,
            promptPrefixHash: cache?.promptPrefixHash ?? latestPrefixHash,
            governor: governor,
            ratioIsFromDaemon: ratioIsFromDaemon,
            cacheMissTokens: cache?.cacheMissTokens,
            theoreticalMaxHitRatio: cache?.theoreticalMaxHitRatio,
            cacheEpoch: cache?.cacheEpoch,
            cacheEpochSource: cache?.cacheEpochSource,
            appendOnlyCalls: cache?.appendOnlyCalls,
            appendOnlyBreaks: cache?.appendOnlyBreaks,
            lastAppendOnly: cache?.lastAppendOnly,
            hitRatioP50: cache?.hitRatioP50,
            hitRatioP95: cache?.hitRatioP95,
            theoreticalMaxP50: cache?.theoreticalMaxP50,
            theoreticalMaxP95: cache?.theoreticalMaxP95,
            costUSD: cache?.costUSD ?? totals?.costUsd,
            cacheEpochTimeline: cache?.cacheEpochTimeline ?? [],
            perRole: cache?.perRole ?? [],
            topMissReasons: cache?.topMissReasons ?? [],
            crossSessionReuseSessions: cache?.crossSessionReuseSessions,
            crossSessionHitTokens: cache?.crossSessionHitTokens,
            crossSessionCallsObserved: cache?.crossSessionCallsObserved,
            compactionLostCacheUSD: cache?.compactionLostCacheUSD,
            toolBundle: cache?.recentCalls.first?.toolBundle
        )
    }

    // MARK: - Prompt/schema profile

    /// Section keys the daemon hashes as volatile in prompt layout v2/v3.
    /// `tail/*` keys are also volatile; the legacy v2 key is `volatile`.
    private static let volatilePromptSectionKeys: Set<String> = [
        "volatile",
        "session/context",
        "session/contract",
        "run/task",
        "agent/memory",
        "tail/memory",
    ]

    /// Top prompt section keys by character count. Ties are ordered by key so
    /// the read-only profile does not shuffle between refreshes.
    static func topPromptSections(
        _ role: SessionCachePlanRole,
        limit: Int = 5
    ) -> [PromptSectionCharRow] {
        topPromptSections(role.sectionChars, limit: limit)
    }

    static func topPromptSections(
        _ chars: [String: Int]?,
        limit: Int = 5
    ) -> [PromptSectionCharRow] {
        guard let chars, !chars.isEmpty, limit > 0 else { return [] }
        return chars
            .map { PromptSectionCharRow(key: $0.key, chars: max(0, $0.value)) }
            .sorted { lhs, rhs in
                if lhs.chars != rhs.chars {
                    return lhs.chars > rhs.chars
                }
                return lhs.key < rhs.key
            }
            .prefix(limit)
            .map(\.self)
    }

    /// A compact one-line section profile, bounded to five keys plus a count of
    /// the omitted rows.
    static func promptSectionLine(
        _ role: SessionCachePlanRole,
        limit: Int = 5
    ) -> String {
        let rows = topPromptSections(role, limit: limit)
        guard !rows.isEmpty else { return "no section char telemetry" }
        let line = rows
            .map { "\($0.key) \(charLabel($0.chars))" }
            .joined(separator: " · ")
        let total = role.sectionChars?.count ?? rows.count
        guard total > rows.count else { return line }
        return "\(line) · +\(total - rows.count) more"
    }

    /// Derived non-stable share of the reported section characters. It uses
    /// only daemon fields: the legacy `volatile` key, the v3 volatile hash
    /// inputs, and `tail/*` keys. It is a section-share heuristic, not a token
    /// count or a provider measurement.
    static func volatileSectionShare(_ role: SessionCachePlanRole) -> Double? {
        volatileSectionShare(role.sectionChars)
    }

    static func volatileSectionShare(_ chars: [String: Int]?) -> Double? {
        guard let chars, !chars.isEmpty else { return nil }
        var total = 0
        var volatile = 0
        for (key, raw) in chars {
            let value = max(0, raw)
            total += value
            if volatilePromptSectionKeys.contains(key) || key.hasPrefix("tail/") {
                volatile += value
            }
        }
        guard total > 0, volatile > 0 else { return nil }
        return clampRatio(Double(volatile) / Double(total))
    }

    /// Tool-bundle name, built-in/MCP counts, and target fit when the daemon
    /// reported them. Missing fields stay unreported rather than guessed.
    static func toolBundleSummary(_ role: SessionCachePlanRole) -> String {
        var parts: [String] = []
        if let bundle = role.toolBundle?.trimmingCharacters(in: .whitespacesAndNewlines),
           !bundle.isEmpty
        {
            parts.append(bundle)
        }
        let toolCount = role.toolBundleToolCount
        if let toolCount {
            parts.append("\(toolCount) built-in")
        } else if role.toolCount > 0 {
            parts.append("\(role.toolCount) tool\(role.toolCount == 1 ? "" : "s")")
        }
        if let mcp = role.toolBundleMCPCount {
            parts.append("\(mcp) MCP")
        }
        if let limit = role.toolBundleTargetLimit {
            if let within = role.toolBundleWithinTarget {
                parts.append(within ? "within target \(limit)" : "over target \(limit)")
            } else {
                parts.append("target \(limit)")
            }
        }
        if role.toolBundleFallback == true {
            parts.append("fallback")
        }
        return parts.isEmpty ? "not reported" : parts.joined(separator: " · ")
    }

    static func promptLayoutLabel(_ layout: Int?) -> String {
        guard let layout, layout > 0 else { return "layout —" }
        return "layout v\(layout)"
    }

    static func charLabel(_ value: Int?) -> String {
        guard let value else { return "—" }
        return "\(tokenLabel(max(0, value))) chars"
    }

    // MARK: - Formatting

    static func percent(_ ratio: Double?, digits: Int = 1) -> String {
        guard let ratio = ratio.flatMap(clampRatio) else { return "—" }
        return String(format: "%.\(max(0, digits))f%%", ratio * 100)
    }

    static func tokenLabel(_ value: Int?) -> String {
        guard let value else { return "—" }
        let count = max(0, value)
        if count >= 1_000_000_000 {
            return String(format: "%.2fB", Double(count) / 1_000_000_000)
        }
        if count >= 1_000_000 {
            return String(format: "%.1fM", Double(count) / 1_000_000)
        }
        if count >= 1000 {
            return String(format: "%.1fK", Double(count) / 1000)
        }
        return "\(count)"
    }

    static func usd(_ value: Double?, digits: Int = 4) -> String {
        guard let value, value.isFinite else { return "—" }
        return String(format: "$%.\(max(0, digits))f", value)
    }

    static func average(total: Double?, count: Int?) -> Double? {
        guard let total, total.isFinite, let count, count > 0 else { return nil }
        return total / Double(count)
    }

    static func compactionCount(
        eventTypes: [String],
        hasLastCompaction: Bool
    ) -> Int? {
        let observed = eventTypes.count(where: { $0 == "context.compacted" })
        if observed > 0 {
            return observed
        }
        return hasLastCompaction ? 1 : nil
    }

    static func shortHash(_ hash: String?, length: Int = 10) -> String? {
        guard let hash, !hash.isEmpty else { return nil }
        return String(hash.prefix(max(1, length)))
    }
}
