import AppKit
import SwiftUI

/// Read-only review packet card for Manage Dash → Usage & Budget.
///
/// The packet is composed by the daemon from existing projections and
/// read-only Git inspection. This card renders that evidence and nothing else:
/// it has no approve, merge, retry, cancel, or shipping control, and it never
/// infers a section result locally. It loads only while the card is visible or
/// when the operator presses Refresh; there is no background polling.
struct ReviewPacketCard: View {
    @Environment(AppModel.self) private var model
    @State private var showingMarkdown = false

    private var packet: SessionReviewPacketView? {
        model.selectedReviewPacket
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            header
            authorityBanner
            if let error = model.reviewError {
                errorRow(error)
            }
            content
            footer
        }
        .padding(14)
        .background(
            VPTheme.surface,
            in: RoundedRectangle(cornerRadius: 14, style: .continuous)
        )
        .overlay {
            RoundedRectangle(cornerRadius: 14, style: .continuous)
                .strokeBorder(VPTheme.hairline, lineWidth: 1)
        }
        .vpHoverLift(scale: 1.003, lift: 1)
        .vpAppear(index: 0)
        .task(id: model.selectedSessionID) {
            guard model.selectedSessionID != nil else { return }
            await model.loadReviewPacket()
        }
        .sheet(isPresented: $showingMarkdown) {
            ReviewPacketMarkdownSheet(
                markdown: model.reviewMarkdown ?? "",
                sessionLabel: model.selectedSession?.goal ?? packet?.sessionIDValue ?? ""
            )
        }
    }

    private var header: some View {
        HStack(alignment: .top, spacing: 9) {
            Image(systemName: "doc.text.magnifyingglass")
                .font(.system(size: 12, weight: .semibold))
                .foregroundStyle(VPTheme.accent)
                .frame(width: 18)
            VStack(alignment: .leading, spacing: 2) {
                SectionLabel(title: "Review packet")
                Text(model.selectedSession?.goal ?? "No session selected")
                    .font(VPTheme.font(13, weight: .semibold, rounded: true))
                    .lineLimit(1)
                Text("Bounded evidence from existing projections · sections degrade independently")
                    .font(VPTheme.mono(8))
                    .foregroundStyle(VPTheme.textTertiary)
                    .lineLimit(1)
            }
            Spacer(minLength: 4)
            if model.reviewBusy {
                ProgressView().controlSize(.mini)
            }
            Button {
                showingMarkdown = true
            } label: {
                Label("Markdown", systemImage: "text.alignleft")
            }
            .buttonStyle(.bordered)
            .controlSize(.small)
            .disabled(packet == nil)
            Button {
                Task { await model.refreshReviewPacket() }
            } label: {
                Label("Refresh", systemImage: "arrow.clockwise")
            }
            .buttonStyle(.bordered)
            .controlSize(.small)
            .disabled(model.reviewBusy || model.selectedSessionID == nil)
        }
    }

    /// Unmissable authority banner. The packet describes evidence; it is not a
    /// decision record of any kind.
    private var authorityBanner: some View {
        HStack(alignment: .top, spacing: 8) {
            Image(systemName: "shield.lefthalf.filled")
                .font(.system(size: 11, weight: .semibold))
                .foregroundStyle(VPTheme.accent)
            VStack(alignment: .leading, spacing: 3) {
                Text(
                    "Read-only evidence — not approval, Verifier verdict, merge, or shipping authority"
                )
                .font(VPTheme.mono(9, weight: .semibold))
                .foregroundStyle(VPTheme.accentSoft)
                .fixedSize(horizontal: false, vertical: true)
                if let packet {
                    Text(
                        "authority: \(packet.authorityLabel) · never authorizes: "
                            + (packet.notAuthorityForLabels.isEmpty
                                ? "not reported"
                                : packet.notAuthorityForLabels.joined(separator: ", "))
                    )
                    .font(VPTheme.mono(7))
                    .foregroundStyle(VPTheme.textSecondary)
                    .fixedSize(horizontal: false, vertical: true)
                }
            }
            Spacer(minLength: 0)
        }
        .padding(9)
        .background(
            VPTheme.accent.opacity(0.12),
            in: RoundedRectangle(cornerRadius: 10, style: .continuous)
        )
        .overlay {
            RoundedRectangle(cornerRadius: 10, style: .continuous)
                .strokeBorder(VPTheme.accent.opacity(0.38), lineWidth: 1)
        }
    }

    @ViewBuilder
    private var content: some View {
        if model.selectedSessionID == nil {
            emptyState("Select a session to compose a read-only review packet.")
        } else if let packet {
            snapshotSection(packet)
            summarySection(packet)
            tasksSection(packet)
            sectionRows(packet)
            warningsSection(packet)
        } else if model.reviewBusy {
            HStack(spacing: 6) {
                ProgressView().controlSize(.mini)
                Text("Composing the daemon review packet…")
                    .font(VPTheme.mono(8))
                    .foregroundStyle(VPTheme.textSecondary)
            }
        } else {
            emptyState(
                "No review packet is loaded. Refresh to ask the daemon; no evidence is inferred locally."
            )
        }
    }

    private func snapshotSection(_ packet: SessionReviewPacketView) -> some View {
        let snapshot = packet.resolvedSnapshot
        return VStack(alignment: .leading, spacing: 7) {
            HStack(spacing: 7) {
                sectionTitle("SNAPSHOT")
                statusBadge(snapshot.status)
                if let sessionStatus = snapshot.sessionStatus, !sessionStatus.isEmpty {
                    VPStatusChip(status: sessionStatus)
                }
                if snapshot.dirty == true {
                    badge("DIRTY WORKTREE", tint: VPTheme.warning)
                }
                if snapshot.imported == true {
                    badge("IMPORTED", tint: VPTheme.textTertiary)
                }
                if snapshot.worktreePresent == false {
                    badge("NO WORKTREE", tint: VPTheme.warning)
                }
                Spacer(minLength: 0)
            }
            HStack(alignment: .top, spacing: 10) {
                metric(
                    "Branch",
                    snapshot.branch ?? snapshot.actualBranch ?? "—",
                    "session branch"
                )
                metric(
                    "Base",
                    EfficiencyMetrics.shortHash(snapshot.baseCommit) ?? "—",
                    "base commit"
                )
                metric(
                    "Head",
                    EfficiencyMetrics.shortHash(snapshot.worktreeHead) ?? "—",
                    "worktree head"
                )
                metric("Plan", planLabel(snapshot), "task progress")
            }
            HStack(alignment: .top, spacing: 10) {
                metric("Events", compactInt(snapshot.eventCount), "recorded events")
                metric("Layout", snapshot.promptLayout.map { "v\($0)" } ?? "—", "prompt layout")
                metric(
                    "Project",
                    EfficiencyMetrics.shortHash(packet.projectID) ?? "—",
                    "owning project"
                )
                Spacer(minLength: 0)
            }
            if let error = snapshot.error, !error.isEmpty {
                sectionError(error)
            }
        }
        .padding(9)
        .background(
            VPTheme.surfaceRaised.opacity(0.35),
            in: RoundedRectangle(cornerRadius: 10, style: .continuous)
        )
    }

    private func summarySection(_ packet: SessionReviewPacketView) -> some View {
        let summary = packet.resolvedSummary
        return VStack(alignment: .leading, spacing: 5) {
            HStack(spacing: 7) {
                sectionTitle("SUMMARY")
                statusBadge(summary.status)
                if let readiness = summary.readinessLevel, !readiness.isEmpty {
                    badge(readiness.uppercased(), tint: VPTheme.info)
                }
                if let passed = summary.latestTestPassed {
                    badge(passed ? "TESTS PASS" : "TESTS FAIL", tint: passed
                        ? VPTheme.success : VPTheme.danger)
                }
                Spacer(minLength: 0)
            }
            if let headline = summary.headline, !headline.isEmpty {
                Text(headline)
                    .font(VPTheme.mono(8))
                    .foregroundStyle(VPTheme.textSecondary)
                    .fixedSize(horizontal: false, vertical: true)
                    .textSelection(.enabled)
            } else {
                Text("The daemon reported no summary headline.")
                    .font(VPTheme.mono(8))
                    .foregroundStyle(VPTheme.textTertiary)
            }
            HStack(alignment: .top, spacing: 10) {
                metric(
                    "Pending approvals",
                    compactInt(summary.pendingApprovals),
                    "never auto-approved here"
                )
                metric("Open gates", compactInt(summary.openGates), "awaiting resolution")
                metric(
                    "Unresolved effects",
                    compactInt(summary.unresolvedEffects),
                    "unknown receipts block merge"
                )
                metric(
                    "Verifier",
                    "\(compactInt(summary.verifierRejections)) rejected",
                    "evidence label, not a verdict"
                )
                metric(
                    "Merge",
                    "\(compactInt(summary.mergeConflicts)) conflicts",
                    "evidence label, not a decision"
                )
                Spacer(minLength: 0)
            }
            if let changed = summary.changedPaths, !changed.isEmpty {
                Text("changed: " + changed.prefix(6).joined(separator: ", "))
                    .font(VPTheme.mono(7))
                    .foregroundStyle(VPTheme.textTertiary)
                    .lineLimit(2)
                    .textSelection(.enabled)
            }
            if let remaining = summary.remainingWork, !remaining.isEmpty {
                Text("remaining: " + remaining.prefix(4).joined(separator: " · "))
                    .font(VPTheme.mono(7))
                    .foregroundStyle(VPTheme.textTertiary)
                    .lineLimit(2)
            }
            if let blockers = summary.blockers, !blockers.isEmpty {
                Text("blockers: " + blockers.prefix(4).joined(separator: " · "))
                    .font(VPTheme.mono(7))
                    .foregroundStyle(VPTheme.warning)
                    .lineLimit(2)
            }
            if let error = summary.error, !error.isEmpty {
                sectionError(error)
            }
        }
        .padding(9)
        .background(
            VPTheme.surfaceRaised.opacity(0.35),
            in: RoundedRectangle(cornerRadius: 10, style: .continuous)
        )
    }

    /// Compact plan-task evidence. Bounded rows only: the card shows ids,
    /// titles, status, department, attempts, and count hints. It never dumps
    /// scope or acceptance lists and exposes no retry, cancel, or edit control.
    private func tasksSection(_ packet: SessionReviewPacketView) -> some View {
        let tasks = packet.resolvedTasks
        let rows = tasks.visibleEntries
        return VStack(alignment: .leading, spacing: 5) {
            HStack(spacing: 7) {
                sectionTitle("PLAN TASKS")
                statusBadge(tasks.status)
                if let countLabel = tasks.countLabel {
                    Text("\(countLabel) tasks")
                        .font(VPTheme.mono(7, weight: .semibold))
                        .monospacedDigit()
                        .foregroundStyle(VPTheme.textSecondary)
                        .lineLimit(1)
                }
                if tasks.truncated == true {
                    badge("TRUNCATED", tint: VPTheme.textTertiary)
                }
                Spacer(minLength: 0)
                if tasks.hiddenEntryCount > 0 {
                    Text("+\(tasks.hiddenEntryCount) more rows")
                        .font(VPTheme.mono(7))
                        .foregroundStyle(VPTheme.textTertiary)
                        .lineLimit(1)
                }
            }
            if rows.isEmpty {
                Text(tasks.emptyMessage)
                    .font(VPTheme.mono(8))
                    .foregroundStyle(VPTheme.textTertiary)
                    .fixedSize(horizontal: false, vertical: true)
            } else {
                VStack(alignment: .leading, spacing: 3) {
                    ForEach(Array(rows.enumerated()), id: \.offset) { _, entry in
                        ReviewTaskRow(entry: entry)
                    }
                }
            }
            if let error = tasks.error, !error.isEmpty {
                sectionError(error)
            }
        }
        .padding(9)
        .background(
            VPTheme.surfaceRaised.opacity(0.35),
            in: RoundedRectangle(cornerRadius: 10, style: .continuous)
        )
    }

    private func sectionRows(_ packet: SessionReviewPacketView) -> some View {
        VStack(alignment: .leading, spacing: 4) {
            ReviewSectionRow(
                title: "DIFF",
                status: packet.diff?.status,
                detail: diffDetail(packet.diff),
                error: packet.diff?.error
            )
            ReviewSectionRow(
                title: "TESTS",
                status: packet.tests?.status,
                detail: testsDetail(packet.tests),
                error: packet.tests?.error
            )
            ReviewSectionRow(
                title: "VERIFIER",
                status: packet.verifier?.status,
                detail: verifierDetail(packet.verifier),
                error: packet.verifier?.error
            )
            ReviewSectionRow(
                title: "MERGE",
                status: packet.merge?.status,
                detail: mergeDetail(packet.merge),
                error: packet.merge?.error
            )
            ReviewSectionRow(
                title: "EFFECTS",
                status: packet.effects?.status,
                detail: effectsDetail(packet.effects),
                error: packet.effects?.error
            )
            ReviewSectionRow(
                title: "DIAGNOSIS",
                status: packet.diagnosis?.status,
                detail: diagnosisDetail(packet.diagnosis),
                error: packet.diagnosis?.error
            )
            ReviewSectionRow(
                title: "ATTENTION",
                status: packet.attention?.status,
                detail: attentionDetail(packet.attention),
                error: packet.attention?.error
            )
            ReviewSectionRow(
                title: "CONTRACT",
                status: packet.contract?.status,
                detail: contractDetail(packet.contract),
                error: packet.contract?.error
            )
            ReviewSectionRow(
                title: "COMPATIBILITY",
                status: packet.compatibility?.status,
                detail: compatibilityDetail(packet.compatibility),
                error: packet.compatibility?.error
            )
            ReviewSectionRow(
                title: "BUDGET",
                status: packet.budget?.status,
                detail: budgetDetail(packet.budget),
                error: packet.budget?.error
            )
            ReviewSectionRow(
                title: "USAGE",
                status: packet.usage?.status,
                detail: usageDetail(packet.usage),
                error: packet.usage?.error
            )
            ReviewSectionRow(
                title: "CACHE",
                status: packet.cache?.status,
                detail: cacheDetail(packet.cache),
                error: packet.cache?.error
            )
            ReviewSectionRow(
                title: "CITATIONS",
                status: packet.citations?.status,
                detail: citationsDetail(packet.citations),
                error: packet.citations?.error
            )
        }
    }

    @ViewBuilder
    private func warningsSection(_ packet: SessionReviewPacketView) -> some View {
        let warnings = packet.resolvedWarnings
        VStack(alignment: .leading, spacing: 4) {
            HStack(spacing: 7) {
                sectionTitle("WARNINGS")
                statusBadge(warnings.status)
                if warnings.truncated == true {
                    badge("TRUNCATED", tint: VPTheme.textTertiary)
                }
                Spacer(minLength: 0)
                Text("\(warnings.warnings?.count ?? 0) reported")
                    .font(VPTheme.mono(7))
                    .foregroundStyle(VPTheme.textTertiary)
            }
            if let items = warnings.warnings, !items.isEmpty {
                ForEach(Array(items.prefix(8).enumerated()), id: \.offset) { _, warning in
                    HStack(alignment: .top, spacing: 6) {
                        Image(systemName: "exclamationmark.triangle.fill")
                            .font(.system(size: 7, weight: .semibold))
                            .foregroundStyle(VPTheme.warning)
                        Text(warning)
                            .font(VPTheme.mono(8))
                            .foregroundStyle(VPTheme.textSecondary)
                            .fixedSize(horizontal: false, vertical: true)
                            .textSelection(.enabled)
                        Spacer(minLength: 0)
                    }
                }
                if items.count > 8 {
                    Text("+\(items.count - 8) more warnings")
                        .font(VPTheme.mono(7))
                        .foregroundStyle(VPTheme.textTertiary)
                }
            } else {
                Text(warnings.statusText == ReviewSectionStatus.unavailable
                    ? "The daemon did not report a warnings section."
                    : "No warnings reported.")
                    .font(VPTheme.mono(8))
                    .foregroundStyle(VPTheme.textTertiary)
            }
        }
        .padding(9)
        .background(
            VPTheme.surfaceRaised.opacity(0.35),
            in: RoundedRectangle(cornerRadius: 10, style: .continuous)
        )
    }

    private var footer: some View {
        VStack(alignment: .leading, spacing: 3) {
            Text(
                "The packet is regenerated per request from evidence that already exists. It appends no events, changes no budget, and cannot approve, verify, merge, retry, cancel, or ship."
            )
            .font(VPTheme.mono(7))
            .foregroundStyle(VPTheme.textSecondary)
            .fixedSize(horizontal: false, vertical: true)
            if let packet {
                HStack(spacing: 6) {
                    Text("schema \(packet.schemaLabel)")
                    if let generated = packet.generatedAt, !generated.isEmpty {
                        Text("· generated \(VPTheme.relativeTime(generated)) ago")
                    }
                    Spacer(minLength: 0)
                }
                .font(VPTheme.mono(7))
                .foregroundStyle(VPTheme.textTertiary)
                .textSelection(.enabled)
            }
        }
    }

    // MARK: - Section detail labels

    private func diffDetail(_ section: ReviewDiffSectionView?) -> String {
        guard let section else { return "Not reported" }
        var parts: [String] = []
        if let files = section.fileCount {
            parts.append("\(files) file\(files == 1 ? "" : "s")")
        }
        if let untracked = section.untrackedCount, untracked > 0 {
            parts.append("\(untracked) untracked")
        }
        if let included = section.patchIncluded {
            parts.append(included ? "patch included" : "patch omitted")
        }
        if let stat = section.stat, !stat.isEmpty {
            parts.append(stat.replacingOccurrences(of: "\n", with: " "))
        }
        return parts.isEmpty ? "No diff detail" : parts.joined(separator: " · ")
    }

    private func testsDetail(_ section: ReviewTestsSectionView?) -> String {
        guard let section else { return "Not reported" }
        var parts: [String] = []
        if let count = section.count {
            parts.append("\(count) cached test\(count == 1 ? "" : "s")")
        }
        if let passed = section.latestTestPassed {
            parts.append(passed ? "latest passed" : "latest failed")
        }
        if let latest = section.latestTest, !latest.isEmpty {
            parts.append(latest)
        }
        if section.truncated == true {
            parts.append("truncated")
        }
        return parts.isEmpty ? "No test evidence" : parts.joined(separator: " · ")
    }

    private func verifierDetail(_ section: ReviewVerifierSectionView?) -> String {
        guard let section else { return "Not reported" }
        let count = section.count ?? 0
        return "\(count) verdict\(count == 1 ? "" : "s") · \(section.approvals ?? 0) approved"
            + " · \(section.rejections ?? 0) rejected"
    }

    private func mergeDetail(_ section: ReviewMergeSectionView?) -> String {
        guard let section else { return "Not reported" }
        let merged = section.merged ?? 0
        let pending = section.pending ?? 0
        let conflicts = section.conflicts ?? 0
        let failed = section.failed ?? 0
        var text = "\(merged) merged · \(pending) pending · \(conflicts) conflicts · \(failed) failed"
        if let latest = section.latestStatus, !latest.isEmpty {
            text += " · latest \(latest)"
        }
        return text
    }

    private func effectsDetail(_ section: ReviewEffectsSectionView?) -> String {
        guard let section else { return "Not reported" }
        let counts = section.counts ?? SessionEffectCounts()
        var text = "\(counts.total) total · \(counts.unknown) unknown · \(counts.blocking) blocking"
        if section.blocked == true {
            text += " · merge blocked"
        }
        return text
    }

    private func diagnosisDetail(_ section: ReviewDiagnosisSectionView?) -> String {
        guard let section else { return "Not reported" }
        let status = section.diagnosisStatus ?? "not reported"
        var text = "\(status) · \(section.findingCount) findings"
        if let other = section.otherFailures, other > 0 {
            text += " · \(other) other failures"
        }
        return text
    }

    private func attentionDetail(_ section: ReviewAttentionSectionView?) -> String {
        guard let section else { return "Not reported" }
        return "\(section.pendingApprovals ?? 0) pending approvals · \(section.openGates ?? 0) open gates"
    }

    private func contractDetail(_ section: ReviewContractSectionView?) -> String {
        guard let section else { return "Not reported" }
        var text = section.mode ?? "not reported"
        if let role = section.role, !role.isEmpty {
            text += " · \(role)"
        }
        if let task = section.taskID, !task.isEmpty {
            text += " · \(task)"
        }
        text += " · \(section.allowedToolsCount ?? 0) tools"
        text += " · \(section.writesUsed ?? 0) writes"
        if section.unrestrictedScope == true {
            text += " · UNRESTRICTED SCOPE"
        }
        return text
    }

    private func compatibilityDetail(_ section: ReviewCompatibilitySectionView?) -> String {
        guard let section else { return "Not reported" }
        var text = section.compatibilityStatus ?? "not reported"
        text += " · \(section.changeCount) changes"
        if section.migrationRequired == true {
            text += " · migration required"
        }
        return text
    }

    private func budgetDetail(_ section: ReviewBudgetSectionView?) -> String {
        guard let section else { return "Not reported" }
        if section.unlimited == true {
            return "unlimited · spent \(EfficiencyMetrics.tokenLabel(section.spentTokens)) tokens"
        }
        var text = "\(section.mode ?? "not reported")"
        text += " · remaining \(EfficiencyMetrics.tokenLabel(section.remainingTokens)) tokens"
        if let cost = section.remainingCostUSD {
            text += " · \(EfficiencyMetrics.usd(cost))"
        }
        if let turns = section.runwayTurns {
            text += " · \(turns) turn\(turns == 1 ? "" : "s") runway"
        }
        return text
    }

    private func usageDetail(_ section: ReviewUsageSectionView?) -> String {
        guard let section else { return "Not reported" }
        let calls = section.calls ?? 0
        return "\(calls) call\(calls == 1 ? "" : "s")"
            + " · in \(EfficiencyMetrics.tokenLabel(section.inputTokens))"
            + " · out \(EfficiencyMetrics.tokenLabel(section.outputTokens))"
            + " · hit \(EfficiencyMetrics.percent(section.cacheHitRatio))"
            + " · \(EfficiencyMetrics.usd(section.costUSD))"
    }

    private func cacheDetail(_ section: ReviewCacheSectionView?) -> String {
        guard let section else { return "Not reported" }
        var text = "\(EfficiencyMetrics.percent(section.cacheHitRatio)) hit"
        if let changes = section.prefixChanges {
            text += " · \(changes) prefix change\(changes == 1 ? "" : "s")"
        }
        if let resets = section.compactionCacheResets, resets > 0 {
            text += " · \(resets) compaction reset\(resets == 1 ? "" : "s")"
        }
        return text
    }

    private func citationsDetail(_ section: ReviewCitationsSectionView?) -> String {
        guard let section else { return "Not reported" }
        return "\(section.totalCitations ?? 0) citations · \(section.uniqueSources ?? 0) sources"
            + " · \(section.danglingKeyCount ?? 0) dangling"
    }

    private func planLabel(_ snapshot: ReviewSnapshotSectionView) -> String {
        let completed = snapshot.taskCompleted ?? 0
        let total = snapshot.taskTotal ?? 0
        var text = "\(completed)/\(total)"
        if let failed = snapshot.taskFailed, failed > 0 {
            text += " · \(failed) failed"
        }
        if let blocked = snapshot.taskBlocked, blocked > 0 {
            text += " · \(blocked) blocked"
        }
        if let revision = snapshot.planRevision {
            text += " · r\(revision)"
        }
        return text
    }

    // MARK: - Shared pieces

    private func sectionTitle(_ title: String) -> some View {
        Text(title)
            .font(VPTheme.mono(7, weight: .semibold))
            .tracking(0.4)
            .foregroundStyle(VPTheme.textTertiary)
    }

    private func statusBadge(_ status: String?) -> some View {
        badge(ReviewSectionStatus.title(status), tint: statusTint(status))
    }

    private func badge(_ title: String, tint: Color) -> some View {
        Text(title)
            .font(VPTheme.mono(6.5, weight: .semibold))
            .tracking(0.3)
            .foregroundStyle(tint)
            .lineLimit(1)
            .padding(.horizontal, 5)
            .padding(.vertical, 2)
            .background(tint.opacity(0.12), in: Capsule())
            .overlay {
                Capsule().strokeBorder(tint.opacity(0.28), lineWidth: 1)
            }
    }

    private func metric(_ title: String, _ value: String, _ detail: String) -> some View {
        VStack(alignment: .leading, spacing: 2) {
            Text(title.uppercased())
                .font(VPTheme.mono(7, weight: .semibold))
                .foregroundStyle(VPTheme.textTertiary)
            Text(value)
                .font(VPTheme.mono(9, weight: .semibold))
                .monospacedDigit()
                .foregroundStyle(VPTheme.textPrimary)
                .lineLimit(1)
            Text(detail)
                .font(VPTheme.mono(6.5))
                .foregroundStyle(VPTheme.textTertiary)
                .lineLimit(1)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(7)
        .background(VPTheme.surfaceRaised.opacity(0.45), in: RoundedRectangle(cornerRadius: 8))
    }

    private func sectionError(_ message: String) -> some View {
        Label(String(message.prefix(280)), systemImage: "exclamationmark.triangle.fill")
            .font(VPTheme.mono(7))
            .foregroundStyle(VPTheme.warning)
            .lineLimit(2)
    }

    private func errorRow(_ message: String) -> some View {
        Label(String(message.prefix(320)), systemImage: "exclamationmark.triangle.fill")
            .font(VPTheme.mono(8))
            .foregroundStyle(VPTheme.warning)
            .lineLimit(3)
            .fixedSize(horizontal: false, vertical: true)
    }

    private func emptyState(_ text: String) -> some View {
        Text(text)
            .font(VPTheme.mono(8))
            .foregroundStyle(VPTheme.textTertiary)
            .fixedSize(horizontal: false, vertical: true)
            .padding(9)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(VPTheme.surfaceRaised.opacity(0.28), in: RoundedRectangle(cornerRadius: 9))
    }

    private func statusTint(_ status: String?) -> Color {
        switch ReviewSectionStatus.normalized(status) {
        case ReviewSectionStatus.ok:
            VPTheme.success
        case ReviewSectionStatus.partial:
            VPTheme.warning
        case ReviewSectionStatus.unavailable:
            VPTheme.textTertiary
        case ReviewSectionStatus.error:
            VPTheme.danger
        default:
            VPTheme.warning
        }
    }

    private func compactInt(_ value: Int?) -> String {
        value.map(String.init) ?? "—"
    }
}

/// One compact section row. The status comes from the daemon; a missing
/// section is rendered as `UNAVAILABLE`, never as an implicit `ok`.
private struct ReviewSectionRow: View {
    let title: String
    let status: String?
    let detail: String
    let error: String?

    private var tint: Color {
        switch ReviewSectionStatus.normalized(status) {
        case ReviewSectionStatus.ok:
            VPTheme.success
        case ReviewSectionStatus.partial:
            VPTheme.warning
        case ReviewSectionStatus.unavailable:
            VPTheme.textTertiary
        case ReviewSectionStatus.error:
            VPTheme.danger
        default:
            VPTheme.warning
        }
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 3) {
            HStack(spacing: 8) {
                Text(title)
                    .font(VPTheme.mono(7, weight: .semibold))
                    .tracking(0.3)
                    .foregroundStyle(VPTheme.textTertiary)
                    .frame(width: 92, alignment: .leading)
                Text(ReviewSectionStatus.title(status))
                    .font(VPTheme.mono(6.5, weight: .semibold))
                    .foregroundStyle(tint)
                    .padding(.horizontal, 5)
                    .padding(.vertical, 2)
                    .background(tint.opacity(0.12), in: Capsule())
                    .overlay {
                        Capsule().strokeBorder(tint.opacity(0.28), lineWidth: 1)
                    }
                Text(detail)
                    .font(VPTheme.mono(8))
                    .foregroundStyle(VPTheme.textSecondary)
                    .lineLimit(2)
                    .fixedSize(horizontal: false, vertical: true)
                Spacer(minLength: 0)
            }
            if let error, !error.isEmpty {
                Text(String(error.prefix(240)))
                    .font(VPTheme.mono(7))
                    .foregroundStyle(VPTheme.warning)
                    .lineLimit(2)
                    .padding(.leading, 100)
                    .textSelection(.enabled)
            }
        }
        .padding(7)
        .background(
            VPTheme.surfaceRaised.opacity(0.30),
            in: RoundedRectangle(cornerRadius: 8, style: .continuous)
        )
    }
}

/// One compact plan-task row. Status comes from the daemon; a missing or
/// unknown status is shown as `UNKNOWN`, never assumed complete.
private struct ReviewTaskRow: View {
    let entry: ReviewTaskEntryView

    var body: some View {
        VStack(alignment: .leading, spacing: 2) {
            HStack(spacing: 6) {
                Text(entry.taskIDText)
                    .font(VPTheme.mono(7, weight: .semibold))
                    .foregroundStyle(VPTheme.textSecondary)
                    .frame(width: 62, alignment: .leading)
                    .lineLimit(1)
                Text(entry.titleText)
                    .font(VPTheme.mono(8))
                    .foregroundStyle(VPTheme.textPrimary)
                    .lineLimit(1)
                    .truncationMode(.tail)
                Spacer(minLength: 4)
                statusChip
            }
            HStack(spacing: 5) {
                Text(entry.departmentText)
                Text("·")
                Text(entry.attemptsText)
                if let hint = entry.contextHint {
                    Text("·")
                    Text(hint)
                }
                Spacer(minLength: 0)
            }
            .font(VPTheme.mono(6.5))
            .foregroundStyle(VPTheme.textTertiary)
            .lineLimit(1)
            if let error = entry.lastErrorText {
                Text(error)
                    .font(VPTheme.mono(6.5))
                    .foregroundStyle(VPTheme.warning)
                    .lineLimit(1)
            }
        }
        .padding(.horizontal, 6)
        .padding(.vertical, 3)
        .background(
            VPTheme.surfaceRaised.opacity(0.30),
            in: RoundedRectangle(cornerRadius: 7, style: .continuous)
        )
    }

    private var statusChip: some View {
        let tint = Self.tint(for: entry.status)
        return Text(entry.statusText.uppercased())
            .font(VPTheme.mono(6, weight: .semibold))
            .tracking(0.3)
            .foregroundStyle(tint)
            .lineLimit(1)
            .padding(.horizontal, 5)
            .padding(.vertical, 2)
            .background(tint.opacity(0.12), in: Capsule())
            .overlay {
                Capsule().strokeBorder(tint.opacity(0.28), lineWidth: 1)
            }
    }

    private static func tint(for status: String?) -> Color {
        switch ReviewSectionStatus.normalized(status) {
        case "completed", "complete", "merged", "done", "ok", "passed":
            VPTheme.success
        case "running", "active", "in_progress", "in-progress":
            VPTheme.info
        case "failed", "error", "errored":
            VPTheme.danger
        case "blocked", "stalled":
            VPTheme.warning
        case "cancelled", "canceled", "skipped", "pending", "queued", "unavailable":
            VPTheme.textTertiary
        default:
            VPTheme.warning
        }
    }
}

/// Selectable monospaced Markdown packet. The sheet is read-only; it has no
/// copy-to-approval or merge action.
struct ReviewPacketMarkdownSheet: View {
    let markdown: String
    let sessionLabel: String

    @Environment(\.dismiss) private var dismiss

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack(alignment: .top) {
                VStack(alignment: .leading, spacing: 2) {
                    Text("Review packet")
                        .font(VPTheme.font(18, weight: .semibold, rounded: true))
                    Text(sessionLabel.isEmpty ? "Selected session" : sessionLabel)
                        .font(VPTheme.mono(10))
                        .foregroundStyle(VPTheme.textSecondary)
                        .lineLimit(1)
                    Text("Read-only evidence · not approval, Verifier verdict, merge, or shipping authority")
                        .font(VPTheme.mono(8))
                        .foregroundStyle(VPTheme.textTertiary)
                }
                Spacer(minLength: 8)
                Button("Copy") {
                    let pasteboard = NSPasteboard.general
                    pasteboard.clearContents()
                    pasteboard.setString(markdown, forType: .string)
                }
                .buttonStyle(.bordered)
                .controlSize(.small)
                .disabled(markdown.isEmpty)
                Button("Done") { dismiss() }
                    .keyboardShortcut(.defaultAction)
            }
            .padding(18)
            Divider().opacity(0.35)
            ScrollView {
                Text(markdown.isEmpty
                    ? "The daemon returned no Markdown for this packet."
                    : markdown)
                    .font(VPTheme.mono(10))
                    .foregroundStyle(VPTheme.textPrimary)
                    .textSelection(.enabled)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(18)
            }
        }
        .frame(minWidth: 720, minHeight: 520)
        .background(VPTheme.canvas)
    }
}
