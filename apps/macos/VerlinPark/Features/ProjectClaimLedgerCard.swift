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
            } else if model.claimLedgerBusy, !model.claimLedgerLoaded {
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
        }
        .padding(16)
        .vpSurface(radius: 16)
        .vpHoverLift(scale: 1.002, lift: 1)
        .vpAppear(index: 0)
        .onChange(of: model.selectedProjectID) { _, _ in
            Task { await model.loadClaimLedger(force: true) }
        }
        .onChange(of: model.connection) { _, connection in
            if connection == .connected {
                Task { await model.loadClaimLedger(force: true) }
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
                Task { await model.loadClaimLedger(force: true) }
            } label: {
                Label("Refresh", systemImage: "arrow.clockwise")
                    .font(VPTheme.mono(8))
            }
            .buttonStyle(.bordered)
            .controlSize(.small)
            .disabled(model.selectedProjectID == nil || model.claimLedgerBusy)
            .help("Refresh claim.list; no claim is created, verified, superseded, or archived")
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
}
