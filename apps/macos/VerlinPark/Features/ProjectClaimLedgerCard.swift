import SwiftUI

/// Manage Dash project claim ledger. This is a strictly read-only projection:
/// it calls only `claim.list` through AppModel. Selecting a row opens a
/// read-only detail sheet with `claim.check` and `claim.history`. Create,
/// verify, supersede, and archive remain explicit CLI operations.
struct ProjectClaimLedgerCard: View {
    @Environment(AppModel.self) private var model

    private var projectName: String {
        model.selectedProject?.name ?? "No project selected"
    }

    var body: some View {
        @Bindable var model = model

        VStack(alignment: .leading, spacing: 12) {
            header
            readOnlyNotice
            if model.selectedProjectID == nil {
                emptyState(
                    icon: "doc.text.magnifyingglass",
                    title: "Select a project",
                    detail: "The claim ledger is project-scoped and never mixes projects."
                )
            } else {
                if model.claimLedgerBusy, !model.claimLedgerLoaded {
                    loadingState
                } else if let error = model.claimLedgerError {
                    errorContent(error)
                } else if model.claimLedgerLoaded {
                    countsContent
                    controls
                    rowsContent
                    warningsContent
                } else {
                    emptyState(
                        icon: "doc.text.magnifyingglass",
                        title: "No ledger state loaded",
                        detail: "Refresh to read the bounded claim.list projection; nothing is mutated."
                    )
                }
                conflictsSection
            }
        }
        .padding(16)
        .vpSurface(radius: 16)
        .vpHoverLift(scale: 1.002, lift: 1)
        .vpAppear(index: 0)
        .onChange(of: model.selectedProjectID) { _, _ in
            Task {
                await model.loadClaimLedger(force: true)
                await model.loadClaimConflicts(force: true)
            }
        }
        .onChange(of: model.connection) { _, connection in
            if connection == .connected {
                Task {
                    await model.loadClaimLedger(force: true)
                    await model.loadClaimConflicts(force: true)
                }
            }
        }
        .sheet(item: $model.claimDetailSelection) { selection in
            ProjectClaimDetailSheet(claim: selection.claim)
                .environment(model)
        }
    }

    private var header: some View {
        HStack(alignment: .top, spacing: 10) {
            VStack(alignment: .leading, spacing: 3) {
                SectionLabel(title: "Project claims")
                Text(projectName)
                    .font(.system(size: 14, weight: .semibold, design: .rounded))
                    .foregroundStyle(VPTheme.textPrimary)
                    .lineLimit(1)
                Text("Read-only evidence ledger · not approval or merge authority")
                    .font(VPTheme.mono(8))
                    .foregroundStyle(VPTheme.textTertiary)
            }
            Spacer(minLength: 6)
            if model.claimLedgerBusy {
                ProgressView()
                    .controlSize(.small)
                    .accessibilityLabel("Loading the project claim ledger")
            }
            if let generated = model.claimLedgerGeneratedAt, !generated.isEmpty {
                Text(generated)
                    .font(VPTheme.mono(7))
                    .foregroundStyle(VPTheme.textTertiary)
                    .lineLimit(1)
                    .help("Daemon generation timestamp for the visible claim.list result")
            }
            Button {
                Task {
                    await model.loadClaimLedger(force: true)
                    await model.loadClaimConflicts(force: true)
                }
            } label: {
                Label("Refresh", systemImage: "arrow.clockwise")
                    .font(VPTheme.mono(8))
            }
            .buttonStyle(.bordered)
            .controlSize(.small)
            .disabled(
                model.selectedProjectID == nil
                    || model.claimLedgerBusy
                    || model.claimConflictsBusy
            )
            .help(
                "Refresh claim.list and same-key grouping; no claim is created, verified, "
                    + "superseded, archived, or resolved"
            )
        }
    }

    private var readOnlyNotice: some View {
        HStack(alignment: .top, spacing: 8) {
            Image(systemName: "lock.doc")
                .font(.system(size: 10, weight: .semibold))
                .foregroundStyle(VPTheme.accent)
                .frame(width: 14)
            VStack(alignment: .leading, spacing: 2) {
                Text("Read-only evidence, not authority")
                    .font(.system(size: 9, weight: .semibold, design: .monospaced))
                    .foregroundStyle(VPTheme.accent)
                Text(
                    "Claims are explicit operator statements, not extracted facts or proof of "
                        + "truth. This card is not approval, merge, or budget authority. Select a "
                        + "row for read-only quote presence and audit history; create, verify, "
                        + "supersede, and archive stay CLI-only (`vp claim-create`, "
                        + "`vp claim-verify`, `vp claim-supersede`, `vp claim-archive`)."
                )
                .font(.system(size: 8.5, design: .monospaced))
                .foregroundStyle(VPTheme.textSecondary)
                .fixedSize(horizontal: false, vertical: true)
            }
            Spacer(minLength: 0)
        }
        .padding(8)
        .background(VPTheme.accent.opacity(0.06), in: RoundedRectangle(cornerRadius: 8))
        .overlay {
            RoundedRectangle(cornerRadius: 8)
                .strokeBorder(VPTheme.accent.opacity(0.16), lineWidth: 1)
        }
    }

    private var loadingState: some View {
        HStack(spacing: 8) {
            ProgressView().controlSize(.small)
            Text("Reading the bounded claim ledger…")
                .font(VPTheme.mono(8.5))
                .foregroundStyle(VPTheme.textTertiary)
        }
        .frame(maxWidth: .infinity)
        .padding(.vertical, 18)
    }

    private func errorContent(_ error: ClaimLedgerErrorSurface) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            if error.methodUnavailable {
                notice(
                    icon: "questionmark.circle",
                    title: "Claim ledger unavailable on this daemon",
                    text: "This daemon does not expose claim.list. Update the daemon to inspect "
                        + "the project ledger; no zero-claim or empty-ledger conclusion is drawn.",
                    tint: VPTheme.warning
                )
            } else {
                notice(
                    icon: "exclamationmark.triangle.fill",
                    title: "Claim ledger read failed",
                    text: error.displayText,
                    tint: VPTheme.warning
                )
                HStack {
                    Spacer(minLength: 0)
                    Button("Retry read") {
                        Task { await model.loadClaimLedger(force: true) }
                    }
                    .buttonStyle(.bordered)
                    .controlSize(.small)
                    .help("Retry only claim.list; nothing is mutated")
                }
            }
        }
    }

    private var countsContent: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack(alignment: .firstTextBaseline) {
                Text("PROJECT COUNTS")
                    .font(.system(size: 7, weight: .semibold, design: .monospaced))
                    .tracking(0.7)
                    .foregroundStyle(VPTheme.textTertiary)
                Spacer()
                Text("whole ledger · not the filtered window")
                    .font(.system(size: 7.5, design: .monospaced))
                    .foregroundStyle(VPTheme.textTertiary)
            }
            Grid(alignment: .leading, horizontalSpacing: 18, verticalSpacing: 8) {
                GridRow {
                    metric("Total", model.claimLedgerCounts.total)
                    metric("Active", model.claimLedgerCounts.active)
                    metric("Stale", model.claimLedgerCounts.stale)
                    metric("Superseded", model.claimLedgerCounts.superseded)
                }
                GridRow {
                    metric("Archived", model.claimLedgerCounts.archived)
                    metric("Unverified", model.claimLedgerCounts.unverified)
                    metric("Expiring soon", model.claimLedgerCounts.expiringSoon)
                    metric(
                        "Truncated",
                        model.claimLedgerTruncated ? 1 : 0,
                        detail: model.claimLedgerTruncated ? "more rows exist" : "window complete"
                    )
                }
            }
        }
        .padding(9)
        .background(.white.opacity(0.025), in: RoundedRectangle(cornerRadius: 9))
        .overlay {
            RoundedRectangle(cornerRadius: 9)
                .strokeBorder(.white.opacity(0.05), lineWidth: 1)
        }
    }

    private var controls: some View {
        HStack(spacing: 12) {
            Picker(
                "Status",
                selection: Binding(
                    get: { model.claimLedgerFilter },
                    set: { filter in
                        Task { await model.setClaimLedgerFilter(filter) }
                    }
                )
            ) {
                ForEach(ClaimLedgerStatusFilter.allCases) { filter in
                    Text(filter.label).tag(filter)
                }
            }
            .pickerStyle(.segmented)
            .labelsHidden()
            .controlSize(.small)
            .frame(maxWidth: 420)
            .disabled(model.claimLedgerBusy)
            .help("Filter claim.list by status; this reloads the list only")
            .accessibilityLabel("Claim status filter")

            Picker(
                "Window",
                selection: Binding(
                    get: { model.claimLedgerWindow },
                    set: { window in
                        Task { await model.setClaimLedgerWindow(window) }
                    }
                )
            ) {
                ForEach(ClaimLedgerWindow.allCases) { window in
                    Text(window.label).tag(window)
                }
            }
            .pickerStyle(.segmented)
            .labelsHidden()
            .controlSize(.small)
            .frame(maxWidth: 210)
            .disabled(model.claimLedgerBusy)
            .help("Ask claim.list for this bounded newest-first window")
            .accessibilityLabel("Claim window")

            Spacer(minLength: 0)
        }
    }

    private var rowsContent: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack(alignment: .firstTextBaseline) {
                Text("CLAIMS")
                    .font(.system(size: 7, weight: .semibold, design: .monospaced))
                    .tracking(0.7)
                    .foregroundStyle(VPTheme.textTertiary)
                Spacer()
                Text("newest first · \(model.claimLedgerWindow.limit) max")
                    .font(.system(size: 7.5, design: .monospaced))
                    .foregroundStyle(VPTheme.textTertiary)
            }

            if model.claimLedgerEntries.isEmpty {
                if model.claimLedgerBusy {
                    loadingState
                } else {
                    Text(emptyRowsText)
                        .font(VPTheme.mono(9))
                        .foregroundStyle(VPTheme.textSecondary)
                        .fixedSize(horizontal: false, vertical: true)
                }
            } else {
                VStack(spacing: 6) {
                    ForEach(
                        Array(
                            model.claimLedgerEntries
                                .prefix(model.claimLedgerWindow.limit)
                                .enumerated()
                        ),
                        id: \.offset
                    ) { _, claim in
                        Button {
                            model.openClaimDetail(claim)
                        } label: {
                            ClaimLedgerRow(claim: claim)
                        }
                        .buttonStyle(.plain)
                        .help("Open read-only claim detail: quote check and audit history")
                        .accessibilityHint(
                            "Opens a read-only detail sheet with quote presence and history"
                        )
                    }
                }
                if model.claimLedgerTruncated {
                    Text(
                        "The daemon truncated this result at \(model.claimLedgerWindow.limit) rows. "
                            + "Narrow the status filter or use `vp claims <project> --limit N`; "
                            + "this card has no offset paging."
                    )
                    .font(VPTheme.mono(8))
                    .foregroundStyle(VPTheme.warning)
                    .fixedSize(horizontal: false, vertical: true)
                }
            }
        }
    }

    private var emptyRowsText: String {
        if model.claimLedgerFilter == .all {
            return "No claims recorded for this project. Create one explicitly with "
                + "`vp claim-create`; this card never creates claims."
        }
        return "No claims match the \(model.claimLedgerFilter.label.lowercased()) filter. "
            + "Switch the filter or use `vp claims <project>` in the CLI."
    }

    @ViewBuilder
    private var warningsContent: some View {
        if !model.claimLedgerWarnings.isEmpty {
            DisclosureGroup {
                VStack(alignment: .leading, spacing: 3) {
                    ForEach(
                        Array(model.claimLedgerWarnings.prefix(6).enumerated()),
                        id: \.offset
                    ) { _, warning in
                        Text(warning)
                            .font(.system(size: 8, design: .monospaced))
                            .foregroundStyle(VPTheme.textSecondary)
                            .fixedSize(horizontal: false, vertical: true)
                    }
                    if model.claimLedgerWarnings.count > 6 {
                        Text("… \(model.claimLedgerWarnings.count - 6) more warning(s)")
                            .font(.system(size: 8, design: .monospaced))
                            .foregroundStyle(VPTheme.textTertiary)
                    }
                }
                .padding(.top, 4)
            } label: {
                Text("Daemon warnings (\(model.claimLedgerWarnings.count))")
                    .font(VPTheme.mono(8))
                    .foregroundStyle(VPTheme.textTertiary)
            }
            .disclosureGroupStyle(.automatic)
        }
    }

    /// Read-only same-key grouping. Grouping is by the operator key and never
    /// resolves a group; there is no resolve, verify, supersede, or archive
    /// control here.
    private var conflictsSection: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack(alignment: .firstTextBaseline) {
                Text("SAME-KEY GROUPS")
                    .font(.system(size: 7, weight: .semibold, design: .monospaced))
                    .tracking(0.7)
                    .foregroundStyle(VPTheme.textTertiary)
                Spacer()
                Text(
                    "group cap \(ClaimConflictsRequestLimit.cardGroupLimit) · "
                        + "\(ClaimConflictsRequestLimit.displayClaimLimit) claims each"
                )
                .font(.system(size: 7.5, design: .monospaced))
                .foregroundStyle(VPTheme.textTertiary)
            }

            Text(
                "Grouping uses the operator-provided key, not semantic contradiction "
                    + "detection. Duplicate means every active statement hash matches; "
                    + "competing means at least two differ. A group is advisory evidence: "
                    + "it does not resolve, verify, supersede, archive, approve, or merge "
                    + "anything."
            )
            .font(.system(size: 8, design: .monospaced))
            .foregroundStyle(VPTheme.textSecondary)
            .fixedSize(horizontal: false, vertical: true)

            if model.claimConflictsBusy, !model.claimConflictsLoaded {
                HStack(spacing: 8) {
                    ProgressView().controlSize(.small)
                    Text("Reading same-key groups…")
                        .font(VPTheme.mono(8.5))
                        .foregroundStyle(VPTheme.textTertiary)
                }
                .frame(maxWidth: .infinity)
                .padding(.vertical, 8)
            } else if let error = model.claimConflictsError {
                conflictErrorContent(error)
            } else if model.claimConflictsLoaded {
                conflictResultContent
            } else {
                Text(
                    "No same-key grouping loaded. Refresh runs claim.conflicts; no claim "
                        + "is resolved, verified, superseded, or archived."
                )
                .font(VPTheme.mono(8.5))
                .foregroundStyle(VPTheme.textSecondary)
                .fixedSize(horizontal: false, vertical: true)
            }
        }
        .padding(9)
        .background(VPTheme.accent.opacity(0.035), in: RoundedRectangle(cornerRadius: 9))
        .overlay {
            RoundedRectangle(cornerRadius: 9)
                .strokeBorder(VPTheme.accent.opacity(0.12), lineWidth: 1)
        }
    }

    @ViewBuilder
    private var conflictResultContent: some View {
        let result = model.claimConflicts
        let groups = result?.displayGroups() ?? []

        Grid(alignment: .leading, horizontalSpacing: 18, verticalSpacing: 6) {
            GridRow {
                metric("Duplicate groups", result?.counts.duplicateGroups ?? 0)
                metric("Competing groups", result?.counts.competingGroups ?? 0)
                metric("Keys with 2+", result?.counts.keysWithMultipleActive ?? 0)
                metric(
                    "Active / total",
                    result?.activeClaims ?? 0,
                    detail: "\(result?.totalClaims ?? 0) total claims"
                )
            }
        }

        if groups.isEmpty {
            Text(
                "No same-key groups: no key has two or more active claims. This is not "
                    + "a semantic contradiction scan, and an empty result resolves nothing."
            )
            .font(VPTheme.mono(8.5))
            .foregroundStyle(VPTheme.textSecondary)
            .fixedSize(horizontal: false, vertical: true)
        } else {
            VStack(spacing: 6) {
                ForEach(groups) { group in
                    ClaimConflictGroupRow(group: group)
                }
            }
            if model.claimConflictsTruncated {
                Text(
                    "The daemon truncated groups at \(ClaimConflictsRequestLimit.cardGroupLimit). "
                        + "Use `vp claim-conflicts <project> --limit N` for a wider bounded "
                        + "window; this card has no offset paging."
                )
                .font(VPTheme.mono(8))
                .foregroundStyle(VPTheme.warning)
                .fixedSize(horizontal: false, vertical: true)
            }
        }

        if let warnings = result?.warnings, !warnings.isEmpty {
            DisclosureGroup {
                VStack(alignment: .leading, spacing: 3) {
                    ForEach(Array(warnings.prefix(6).enumerated()), id: \.offset) { _, warning in
                        Text(warning)
                            .font(.system(size: 8, design: .monospaced))
                            .foregroundStyle(VPTheme.textSecondary)
                            .fixedSize(horizontal: false, vertical: true)
                    }
                    if warnings.count > 6 {
                        Text("… \(warnings.count - 6) more warning(s)")
                            .font(.system(size: 8, design: .monospaced))
                            .foregroundStyle(VPTheme.textTertiary)
                    }
                }
                .padding(.top, 4)
            } label: {
                Text("Grouping warnings (\(warnings.count))")
                    .font(VPTheme.mono(8))
                    .foregroundStyle(VPTheme.textTertiary)
            }
        }
    }

    @ViewBuilder
    private func conflictErrorContent(_ error: ClaimLedgerErrorSurface) -> some View {
        if error.methodUnavailable {
            notice(
                icon: "questionmark.circle",
                title: "Same-key grouping unavailable on this daemon",
                text: "This daemon does not expose claim.conflicts. Update the daemon to "
                    + "inspect same-key groups; the claim list is unaffected and no group "
                    + "conclusion is drawn.",
                tint: VPTheme.warning
            )
        } else {
            VStack(alignment: .leading, spacing: 6) {
                notice(
                    icon: "exclamationmark.triangle.fill",
                    title: "Same-key grouping read failed",
                    text: error.displayText,
                    tint: VPTheme.warning
                )
                HStack {
                    Spacer(minLength: 0)
                    Button("Retry grouping") {
                        Task { await model.loadClaimConflicts(force: true) }
                    }
                    .buttonStyle(.bordered)
                    .controlSize(.small)
                    .help("Retry only claim.conflicts; nothing is resolved or mutated")
                }
            }
        }
    }

    private func metric(_ title: String, _ value: Int, detail: String? = nil) -> some View {
        VStack(alignment: .leading, spacing: 1) {
            Text(title.uppercased())
                .font(.system(size: 7, weight: .semibold, design: .monospaced))
                .tracking(0.5)
                .foregroundStyle(VPTheme.textTertiary)
            Text("\(value)")
                .font(VPTheme.mono(11, weight: .semibold))
                .foregroundStyle(VPTheme.textPrimary)
            if let detail {
                Text(detail)
                    .font(.system(size: 7, design: .monospaced))
                    .foregroundStyle(VPTheme.textTertiary)
            }
        }
    }

    private func emptyState(icon: String, title: String, detail: String) -> some View {
        VStack(spacing: 8) {
            Image(systemName: icon)
                .font(.system(size: 22, weight: .light))
                .foregroundStyle(VPTheme.textTertiary)
            Text(title)
                .font(VPTheme.font(13, weight: .semibold, rounded: true))
                .foregroundStyle(VPTheme.textSecondary)
            Text(detail)
                .font(VPTheme.mono(8))
                .foregroundStyle(VPTheme.textTertiary)
                .multilineTextAlignment(.center)
                .fixedSize(horizontal: false, vertical: true)
                .frame(maxWidth: 480)
        }
        .frame(maxWidth: .infinity)
        .padding(.vertical, 20)
    }

    private func notice(icon: String, title: String, text: String, tint: Color) -> some View {
        HStack(alignment: .top, spacing: 8) {
            Image(systemName: icon)
                .font(.system(size: 10, weight: .semibold))
                .foregroundStyle(tint)
                .frame(width: 14)
            VStack(alignment: .leading, spacing: 2) {
                Text(title)
                    .font(.system(size: 9, weight: .semibold, design: .monospaced))
                    .foregroundStyle(tint)
                Text(text)
                    .font(.system(size: 8.5, design: .monospaced))
                    .foregroundStyle(VPTheme.textSecondary)
                    .fixedSize(horizontal: false, vertical: true)
            }
            Spacer(minLength: 0)
        }
        .padding(8)
        .background(tint.opacity(0.06), in: RoundedRectangle(cornerRadius: 8))
        .overlay {
            RoundedRectangle(cornerRadius: 8)
                .strokeBorder(tint.opacity(0.16), lineWidth: 1)
        }
    }
}

private struct ClaimLedgerRow: View {
    let claim: ProjectClaim

    var body: some View {
        VStack(alignment: .leading, spacing: 5) {
            HStack(alignment: .firstTextBaseline, spacing: 7) {
                Text(claim.key.isEmpty ? "(no key)" : claim.key)
                    .font(VPTheme.mono(9.5, weight: .semibold))
                    .foregroundStyle(VPTheme.textPrimary)
                    .lineLimit(1)
                    .truncationMode(.middle)
                    .textSelection(.enabled)
                statusPill
                Text(claim.confidenceLabel.uppercased())
                    .font(.system(size: 7, weight: .semibold, design: .monospaced))
                    .tracking(0.4)
                    .foregroundStyle(VPTheme.textSecondary)
                    .padding(.horizontal, 6)
                    .padding(.vertical, 2)
                    .background(.white.opacity(0.04), in: Capsule())
                    .help("Operator confidence; not truth or approval")
                Spacer(minLength: 4)
                Label(claim.validUntilLabel, systemImage: "calendar")
                    .font(.system(size: 8, design: .monospaced))
                    .foregroundStyle(
                        claim.validUntil == nil ? VPTheme.textTertiary : VPTheme.textSecondary
                    )
                    .lineLimit(1)
                    .help("valid_until from the claim record")
                Image(systemName: "chevron.right")
                    .font(.system(size: 8, weight: .semibold))
                    .foregroundStyle(VPTheme.textTertiary)
            }

            Text(claim.shortStatement())
                .font(.system(size: 9.5, design: .monospaced))
                .foregroundStyle(VPTheme.textSecondary)
                .lineLimit(2)
                .fixedSize(horizontal: false, vertical: true)
                .textSelection(.enabled)

            HStack(spacing: 10) {
                Label(claim.sourceLabel, systemImage: "link")
                    .font(.system(size: 8, design: .monospaced))
                    .foregroundStyle(VPTheme.textTertiary)
                    .lineLimit(1)
                    .truncationMode(.middle)
                if let verified = claim.lastVerifiedAt, !verified.isEmpty {
                    Label("verified \(verified.prefix(10))", systemImage: "checkmark.seal")
                        .font(.system(size: 8, design: .monospaced))
                        .foregroundStyle(VPTheme.textTertiary)
                        .lineLimit(1)
                } else {
                    Text("unverified")
                        .font(.system(size: 8, design: .monospaced))
                        .foregroundStyle(VPTheme.warning)
                }
                Spacer(minLength: 4)
                if claim.isStale {
                    Label(claim.freshnessLabel, systemImage: "clock.badge.exclamationmark")
                        .font(.system(size: 7.5, weight: .semibold, design: .monospaced))
                        .foregroundStyle(VPTheme.warning)
                        .help("Stored stale flag or stale status; re-verify explicitly in the CLI")
                }
            }

            if claim.hasSourceFreshness {
                HStack(spacing: 6) {
                    Label(claim.sourceFreshnessLabel, systemImage: "clock.arrow.circlepath")
                        .font(
                            .system(
                                size: 7.5,
                                weight: claim.isSourceStale ? .semibold : .regular,
                                design: .monospaced
                            )
                        )
                        .foregroundStyle(sourceFreshnessTint)
                        .padding(.horizontal, claim.isSourceStale ? 6 : 0)
                        .padding(.vertical, claim.isSourceStale ? 2 : 0)
                        .background(
                            claim.isSourceStale ? VPTheme.warning.opacity(0.10) : .clear,
                            in: Capsule()
                        )
                        .overlay {
                            if claim.isSourceStale {
                                Capsule().strokeBorder(
                                    VPTheme.warning.opacity(0.24),
                                    lineWidth: 1
                                )
                            }
                        }
                        .lineLimit(1)
                        .truncationMode(.tail)
                        .help(
                            "Derived source freshness from the local source's updated_at. "
                                + "Age only; not a truth check."
                        )
                    Spacer(minLength: 0)
                }
            }
        }
        .padding(9)
        .background(
            claim.isStale ? VPTheme.warning.opacity(0.07) : .white.opacity(0.025),
            in: RoundedRectangle(cornerRadius: 9)
        )
        .overlay {
            RoundedRectangle(cornerRadius: 9)
                .strokeBorder(
                    claim.isStale ? VPTheme.warning.opacity(0.22) : .white.opacity(0.05),
                    lineWidth: 1
                )
        }
    }

    private var statusPill: some View {
        Text(claim.statusLabel.uppercased())
            .font(.system(size: 7, weight: .semibold, design: .monospaced))
            .tracking(0.4)
            .foregroundStyle(statusTint)
            .padding(.horizontal, 6)
            .padding(.vertical, 2)
            .background(statusTint.opacity(0.10), in: Capsule())
            .overlay {
                Capsule().strokeBorder(statusTint.opacity(0.24), lineWidth: 1)
            }
            .help("Claim status from the ledger; unknown values are shown, not coerced")
    }

    private var statusTint: Color {
        switch claim.statusKind {
        case .active:
            claim.isStale ? VPTheme.warning : VPTheme.success
        case .stale:
            VPTheme.warning
        case .superseded, .archived:
            VPTheme.textTertiary
        case .unknown:
            VPTheme.warning
        }
    }

    private var sourceFreshnessTint: Color {
        switch claim.sourceStale {
        case true: VPTheme.warning
        case false: VPTheme.textSecondary
        case nil: VPTheme.textTertiary
        }
    }
}

/// One same-key group. This is a read-only projection: no resolve, verify,
/// supersede, or archive action exists on the row.
private struct ClaimConflictGroupRow: View {
    let group: ProjectClaimConflictGroup

    private var displayedClaims: [ProjectClaimConflictRow] {
        group.displayClaims()
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            HStack(alignment: .firstTextBaseline, spacing: 7) {
                Text(group.kindLabel.uppercased())
                    .font(.system(size: 7, weight: .semibold, design: .monospaced))
                    .tracking(0.4)
                    .foregroundStyle(kindTint)
                    .padding(.horizontal, 6)
                    .padding(.vertical, 2)
                    .background(kindTint.opacity(0.10), in: Capsule())
                    .overlay {
                        Capsule().strokeBorder(kindTint.opacity(0.24), lineWidth: 1)
                    }
                    .help(group.kindKind.detail)
                Text(group.key.isEmpty ? "(no key)" : group.key)
                    .font(VPTheme.mono(9.5, weight: .semibold))
                    .foregroundStyle(VPTheme.textPrimary)
                    .lineLimit(1)
                    .truncationMode(.middle)
                    .textSelection(.enabled)
                Spacer(minLength: 4)
                Text(group.claimCountLabel)
                    .font(.system(size: 8, design: .monospaced))
                    .foregroundStyle(VPTheme.textSecondary)
                Label(group.newestLabel, systemImage: "clock")
                    .font(.system(size: 8, design: .monospaced))
                    .foregroundStyle(VPTheme.textTertiary)
                    .lineLimit(1)
                    .truncationMode(.middle)
                    .help("Newest updated_at in this group")
            }

            ForEach(Array(displayedClaims.enumerated()), id: \.offset) { _, claim in
                HStack(alignment: .top, spacing: 6) {
                    Text(claim.id.isEmpty ? "(no id)" : claim.id)
                        .font(.system(size: 7.5, design: .monospaced))
                        .foregroundStyle(VPTheme.textTertiary)
                        .lineLimit(1)
                        .truncationMode(.middle)
                        .frame(width: 92, alignment: .leading)
                    Text(claim.statusLabel.uppercased())
                        .font(.system(size: 7, weight: .semibold, design: .monospaced))
                        .tracking(0.3)
                        .foregroundStyle(claim.isStale ? VPTheme.warning : VPTheme.textSecondary)
                        .frame(width: 72, alignment: .leading)
                    if claim.isStale {
                        Text("STALE")
                            .font(.system(size: 6.5, weight: .semibold, design: .monospaced))
                            .foregroundStyle(VPTheme.warning)
                            .padding(.horizontal, 4)
                            .padding(.vertical, 1)
                            .background(VPTheme.warning.opacity(0.10), in: Capsule())
                            .help(
                                "Stored stale flag or stale status; vp claim-verify is "
                                    + "explicit and CLI-only"
                            )
                    }
                    if claim.isSourceStale {
                        Text("SRC STALE")
                            .font(.system(size: 6.5, weight: .semibold, design: .monospaced))
                            .foregroundStyle(VPTheme.warning)
                            .padding(.horizontal, 4)
                            .padding(.vertical, 1)
                            .background(VPTheme.warning.opacity(0.10), in: Capsule())
                            .overlay {
                                Capsule().strokeBorder(
                                    VPTheme.warning.opacity(0.24),
                                    lineWidth: 1
                                )
                            }
                            .help(
                                "The linked source's derived freshness is stale. "
                                    + "Age only; not a truth check."
                            )
                    }
                    Text(claim.confidenceLabel.uppercased())
                        .font(.system(size: 6.5, weight: .semibold, design: .monospaced))
                        .foregroundStyle(VPTheme.textTertiary)
                        .frame(width: 54, alignment: .leading)
                    Text(claim.shortStatement())
                        .font(.system(size: 8.5, design: .monospaced))
                        .foregroundStyle(VPTheme.textSecondary)
                        .lineLimit(2)
                        .fixedSize(horizontal: false, vertical: true)
                        .textSelection(.enabled)
                    Spacer(minLength: 0)
                }
            }

            if group.claims.count > displayedClaims.count {
                Text(
                    "… \(group.claims.count - displayedClaims.count) more claim(s) in this "
                        + "group · daemon caps 20 per group"
                )
                .font(.system(size: 7.5, design: .monospaced))
                .foregroundStyle(VPTheme.textTertiary)
            }
        }
        .padding(8)
        .background(.white.opacity(0.02), in: RoundedRectangle(cornerRadius: 8))
        .overlay {
            RoundedRectangle(cornerRadius: 8)
                .strokeBorder(.white.opacity(0.05), lineWidth: 1)
        }
    }

    private var kindTint: Color {
        switch group.kindKind {
        case .duplicate: VPTheme.accent
        case .competing: VPTheme.warning
        case .unknown: VPTheme.textTertiary
        }
    }
}
