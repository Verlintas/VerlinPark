import SwiftUI

/// Read-only claim detail. The sheet may run `claim.check` and read
/// `claim.history`; it never creates, verifies, supersedes, or archives a
/// claim, and a detail failure never clears the claim ledger list.
struct ProjectClaimDetailSheet: View {
    let claim: ProjectClaim

    @Environment(AppModel.self) private var model
    @Environment(\.dismiss) private var dismiss

    private var historyEvents: [ProjectClaimHistoryEvent] {
        model.claimDetailHistory?.newestFirst(
            limit: ClaimHistoryRequestLimit.detailLimit
        ) ?? []
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            header
            VPHairline()
            ScrollView {
                VStack(alignment: .leading, spacing: 12) {
                    readOnlyNotice
                    claimSection
                    evidenceSection
                    lifecycleSection
                    checkSection
                    historySection
                }
                .padding(18)
                .frame(maxWidth: .infinity, alignment: .leading)
            }
            VPHairline()
            footer
        }
        .frame(width: 780, height: 720)
        .background { VPCrystalBackdrop() }
        .tint(VPTheme.accent)
        .task {
            await model.loadClaimDetailHistory()
        }
        .onDisappear {
            model.closeClaimDetail()
        }
    }

    private var header: some View {
        HStack(alignment: .top, spacing: 12) {
            Image(systemName: "doc.text.magnifyingglass")
                .font(.system(size: 18, weight: .semibold))
                .foregroundStyle(VPTheme.accent)
                .frame(width: 26)
            VStack(alignment: .leading, spacing: 4) {
                SectionLabel(title: "Project claim")
                HStack(spacing: 7) {
                    Text(claim.key.isEmpty ? "(no key)" : claim.key)
                        .font(.system(size: 18, weight: .semibold, design: .rounded))
                        .foregroundStyle(VPTheme.textPrimary)
                        .lineLimit(1)
                        .truncationMode(.middle)
                        .textSelection(.enabled)
                    statusPill
                }
                Text("Read-only · quote presence and audit history")
                    .font(.system(size: 8.5, design: .monospaced))
                    .foregroundStyle(VPTheme.textTertiary)
            }
            Spacer(minLength: 4)
            if model.claimDetailCheckBusy || model.claimDetailHistoryBusy {
                ProgressView()
                    .controlSize(.small)
                    .accessibilityLabel("Loading claim detail")
            }
            Button("Done") {
                model.closeClaimDetail()
                dismiss()
            }
            .buttonStyle(VPPrimaryButtonStyle(tint: VPTheme.accentDeep))
            .keyboardShortcut(.cancelAction)
        }
        .padding(.horizontal, 18)
        .padding(.vertical, 15)
        .background(VPTheme.surfaceSunken)
    }

    private var statusPill: some View {
        Text(claim.statusLabel.uppercased())
            .font(.system(size: 7.5, weight: .semibold, design: .monospaced))
            .tracking(0.5)
            .foregroundStyle(statusTint)
            .padding(.horizontal, 7)
            .padding(.vertical, 2)
            .background(statusTint.opacity(0.10), in: Capsule())
            .overlay {
                Capsule().strokeBorder(statusTint.opacity(0.24), lineWidth: 1)
            }
            .help("Stored claim status; stale is derived from status or valid_until")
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

    private var readOnlyNotice: some View {
        notice(
            icon: "lock.doc",
            title: "Read-only evidence, not authority",
            text: "The quote check is an exact per-chunk substring presence scan of the "
                + "local source. It fetches no URL, judges no semantic support, and does "
                + "not change the claim. History is metadata only. Neither read approves, "
                + "merges, or authorizes work.",
            tint: VPTheme.accent
        )
    }

    private var claimSection: some View {
        detailSection("Claim") {
            Text(claim.statement.isEmpty ? "No statement recorded." : claim.statement)
                .font(.system(size: 10.5, design: .monospaced))
                .foregroundStyle(VPTheme.textPrimary)
                .textSelection(.enabled)
                .fixedSize(horizontal: false, vertical: true)
            LazyVGrid(
                columns: [GridItem(.flexible()), GridItem(.flexible())],
                alignment: .leading,
                spacing: 10
            ) {
                detailRow("Key", claim.key.isEmpty ? "—" : claim.key)
                detailRow("Status", "\(claim.statusLabel) · \(claim.freshnessLabel)")
                detailRow("Confidence", claim.confidenceLabel)
                detailRow("Stale", claim.isStale ? "Yes" : "No")
            }
        }
    }

    private var evidenceSection: some View {
        detailSection("Evidence") {
            detailRow("Source URL", claim.sourceURL ?? "—")
            detailRow("Source ID", claim.sourceID ?? "—")
            detailRow("Source freshness", claim.sourceFreshnessLabel)
            Text(
                "Age only; not a truth check. Derived from the linked local source's "
                    + "updated_at with the volatile/stable thresholds; this does not "
                    + "re-fetch the source, re-hash its content, or verify claim support."
            )
            .font(.system(size: 8, design: .monospaced))
            .foregroundStyle(claim.isSourceStale ? VPTheme.warning : VPTheme.textTertiary)
            .fixedSize(horizontal: false, vertical: true)
            detailRow("Quote", claim.quote ?? "—")
            detailRow("Quote SHA-256", claim.quoteSHA256 ?? "—")
        }
    }

    private var lifecycleSection: some View {
        detailSection("Lifecycle") {
            LazyVGrid(
                columns: [GridItem(.flexible()), GridItem(.flexible())],
                alignment: .leading,
                spacing: 10
            ) {
                detailRow("Published", claim.publishedAt ?? "—")
                detailRow("Retrieved", claim.retrievedAt.isEmpty ? "—" : claim.retrievedAt)
                detailRow("Last verified", claim.lastVerifiedAt ?? "—")
                detailRow("Valid until", claim.validUntil ?? "—")
                detailRow("Created", claim.createdAt.isEmpty ? "—" : claim.createdAt)
                detailRow("Updated", claim.updatedAt.isEmpty ? "—" : claim.updatedAt)
                detailRow("Created by", claim.createdBy.isEmpty ? "—" : claim.createdBy)
                detailRow("Superseded by", claim.supersededBy ?? "—")
            }
            detailRow(
                "Supersedes",
                claim.supersedes.isEmpty ? "—" : claim.supersedes.joined(separator: "\n")
            )
        }
    }

    private var checkSection: some View {
        detailSection("Quote check") {
            HStack(alignment: .top, spacing: 10) {
                Text(
                    "Runs claim.check: exact substring presence over local source chunks. "
                        + "Presence is not semantic support, factual truth, or approval."
                )
                .font(.system(size: 8.5, design: .monospaced))
                .foregroundStyle(VPTheme.textSecondary)
                .fixedSize(horizontal: false, vertical: true)
                Spacer(minLength: 6)
                Button {
                    Task { await model.runClaimDetailCheck() }
                } label: {
                    Label("Check quote", systemImage: "text.magnifyingglass")
                        .font(VPTheme.mono(8))
                }
                .buttonStyle(.bordered)
                .controlSize(.small)
                .disabled(model.claimDetailCheckBusy)
                .help("Read-only claim.check; no claim is changed")
            }

            if model.claimDetailCheckBusy {
                loadingRow("Checking quote presence…")
            } else if let error = model.claimDetailCheckError {
                errorContent(
                    error,
                    title: "Quote check failed",
                    unavailableTitle: "Quote check unavailable on this daemon",
                    unavailableText: "This daemon does not expose claim.check. "
                        + "No conclusion is drawn from the missing method."
                ) {
                    Task { await model.runClaimDetailCheck() }
                }
            } else if let check = model.claimDetailCheck {
                checkResult(check)
            } else {
                emptyRow("No quote check yet. The button runs one bounded local scan.")
            }
        }
    }

    private func checkResult(_ check: ProjectClaimCheckResult) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack(alignment: .firstTextBaseline, spacing: 8) {
                Text(check.outcomeLabel.uppercased())
                    .font(.system(size: 7.5, weight: .semibold, design: .monospaced))
                    .tracking(0.5)
                    .foregroundStyle(checkTint(check))
                    .padding(.horizontal, 7)
                    .padding(.vertical, 2)
                    .background(checkTint(check).opacity(0.10), in: Capsule())
                    .overlay {
                        Capsule().strokeBorder(checkTint(check).opacity(0.24), lineWidth: 1)
                    }
                Text(check.reasonLabel)
                    .font(.system(size: 9, weight: .semibold, design: .monospaced))
                    .foregroundStyle(VPTheme.textPrimary)
                Spacer(minLength: 4)
                if check.truncated {
                    Text("TRUNCATED")
                        .font(.system(size: 7, weight: .semibold, design: .monospaced))
                        .foregroundStyle(VPTheme.warning)
                }
            }
            Text(check.reasonKind.detail)
                .font(.system(size: 8.5, design: .monospaced))
                .foregroundStyle(VPTheme.textSecondary)
                .fixedSize(horizontal: false, vertical: true)
            Text(check.outcomeDetail)
                .font(.system(size: 8, design: .monospaced))
                .foregroundStyle(VPTheme.textTertiary)
                .fixedSize(horizontal: false, vertical: true)

            Grid(alignment: .leading, horizontalSpacing: 18, verticalSpacing: 6) {
                GridRow {
                    metric("Quote chars", check.quoteChars)
                    metric("Scanned chars", check.scannedChars)
                    metric("Chunks scanned", check.chunksScanned)
                    metric("Total chunks", check.totalChunks)
                }
                GridRow {
                    metric("First chunk", check.firstChunkNo.map(String.init) ?? "—")
                    metric("Truncated", check.truncated ? "Yes" : "No")
                    metric("Source ID", check.sourceID ?? "—")
                    metric("Checked", check.checked ? "Yes" : "No")
                }
            }
            if !check.warnings.isEmpty {
                DisclosureGroup {
                    VStack(alignment: .leading, spacing: 3) {
                        ForEach(
                            Array(check.warnings.prefix(6).enumerated()),
                            id: \.offset
                        ) { _, warning in
                            Text(warning)
                                .font(.system(size: 8, design: .monospaced))
                                .foregroundStyle(VPTheme.textSecondary)
                                .fixedSize(horizontal: false, vertical: true)
                        }
                        if check.warnings.count > 6 {
                            Text("… \(check.warnings.count - 6) more warning(s)")
                                .font(.system(size: 8, design: .monospaced))
                                .foregroundStyle(VPTheme.textTertiary)
                        }
                    }
                    .padding(.top, 4)
                } label: {
                    Text("Daemon warnings (\(check.warnings.count))")
                        .font(VPTheme.mono(8))
                        .foregroundStyle(VPTheme.textTertiary)
                }
            }
        }
        .padding(9)
        .background(.white.opacity(0.025), in: RoundedRectangle(cornerRadius: 8))
        .overlay {
            RoundedRectangle(cornerRadius: 8)
                .strokeBorder(.white.opacity(0.05), lineWidth: 1)
        }
    }

    private var historySection: some View {
        detailSection("Audit history") {
            HStack(alignment: .firstTextBaseline) {
                Text("Newest first · \(ClaimHistoryRequestLimit.detailLimit) max")
                    .font(.system(size: 7.5, design: .monospaced))
                    .foregroundStyle(VPTheme.textTertiary)
                Spacer(minLength: 4)
                Button {
                    Task { await model.loadClaimDetailHistory(force: true) }
                } label: {
                    Label("Refresh", systemImage: "arrow.clockwise")
                        .font(VPTheme.mono(8))
                }
                .buttonStyle(.bordered)
                .controlSize(.small)
                .disabled(model.claimDetailHistoryBusy)
                .help("Read claim.history again; metadata only")
            }

            if model.claimDetailHistoryBusy, !model.claimDetailHistoryLoaded {
                loadingRow("Reading bounded claim history…")
            } else if let error = model.claimDetailHistoryError {
                errorContent(
                    error,
                    title: "Claim history read failed",
                    unavailableTitle: "Claim history unavailable on this daemon",
                    unavailableText: "This daemon does not expose claim.history. "
                        + "No empty-history conclusion is drawn from the missing method."
                ) {
                    Task { await model.loadClaimDetailHistory(force: true) }
                }
            } else if model.claimDetailHistoryLoaded {
                if historyEvents.isEmpty {
                    emptyRow("No audit events were returned for this claim.")
                } else {
                    VStack(spacing: 5) {
                        ForEach(Array(historyEvents.enumerated()), id: \.offset) { _, event in
                            ClaimHistoryRow(event: event)
                        }
                    }
                }
                if model.claimDetailHistory?.truncated == true {
                    Text(
                        "The daemon truncated history at \(ClaimHistoryRequestLimit.detailLimit) "
                            + "events. This sheet has no offset paging."
                    )
                    .font(.system(size: 8, design: .monospaced))
                    .foregroundStyle(VPTheme.warning)
                    .fixedSize(horizontal: false, vertical: true)
                }
            } else {
                emptyRow("No history loaded yet.")
            }
        }
    }

    private var footer: some View {
        HStack(spacing: 10) {
            Text(
                "Read-only sheet · no claim is created, verified, superseded, or archived."
            )
            .font(.system(size: 8, design: .monospaced))
            .foregroundStyle(VPTheme.textTertiary)
            Spacer(minLength: 4)
            Button("Close") {
                model.closeClaimDetail()
                dismiss()
            }
            .buttonStyle(.borderedProminent)
            .controlSize(.small)
        }
        .padding(.horizontal, 18)
        .padding(.vertical, 13)
    }

    private func checkTint(_ check: ProjectClaimCheckResult) -> Color {
        if check.found == true {
            return VPTheme.success
        }
        if check.found == false {
            return VPTheme.warning
        }
        return check.checked ? VPTheme.warning : VPTheme.textTertiary
    }

    private func detailSection(
        _ title: String,
        @ViewBuilder content: () -> some View
    ) -> some View {
        VStack(alignment: .leading, spacing: 7) {
            Text(title.uppercased())
                .font(.system(size: 7, weight: .semibold, design: .monospaced))
                .tracking(0.7)
                .foregroundStyle(VPTheme.textTertiary)
            content()
        }
        .padding(10)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(.white.opacity(0.025), in: RoundedRectangle(cornerRadius: 9, style: .continuous))
        .overlay {
            RoundedRectangle(cornerRadius: 9, style: .continuous)
                .strokeBorder(.white.opacity(0.05), lineWidth: 1)
        }
    }

    private func detailRow(_ title: String, _ value: String) -> some View {
        VStack(alignment: .leading, spacing: 2) {
            Text(title.uppercased())
                .font(.system(size: 6.5, weight: .semibold, design: .monospaced))
                .foregroundStyle(VPTheme.textTertiary)
            Text(value.isEmpty ? "—" : value)
                .font(.system(size: 9.5, design: .monospaced))
                .foregroundStyle(VPTheme.textPrimary)
                .textSelection(.enabled)
                .fixedSize(horizontal: false, vertical: true)
        }
    }

    private func metric(_ title: String, _ value: Int) -> some View {
        VStack(alignment: .leading, spacing: 1) {
            Text(title.uppercased())
                .font(.system(size: 6.5, weight: .semibold, design: .monospaced))
                .tracking(0.4)
                .foregroundStyle(VPTheme.textTertiary)
            Text("\(value)")
                .font(VPTheme.mono(9.5, weight: .semibold))
                .foregroundStyle(VPTheme.textPrimary)
        }
    }

    private func metric(_ title: String, _ value: String) -> some View {
        VStack(alignment: .leading, spacing: 1) {
            Text(title.uppercased())
                .font(.system(size: 6.5, weight: .semibold, design: .monospaced))
                .tracking(0.4)
                .foregroundStyle(VPTheme.textTertiary)
            Text(value)
                .font(VPTheme.mono(9.5, weight: .semibold))
                .foregroundStyle(VPTheme.textPrimary)
                .lineLimit(1)
                .truncationMode(.middle)
        }
    }

    @ViewBuilder
    private func errorContent(
        _ error: ClaimLedgerErrorSurface,
        title: String,
        unavailableTitle: String,
        unavailableText: String,
        retry: @escaping () -> Void
    ) -> some View {
        if error.methodUnavailable {
            notice(
                icon: "questionmark.circle",
                title: unavailableTitle,
                text: unavailableText,
                tint: VPTheme.warning
            )
        } else {
            VStack(alignment: .leading, spacing: 6) {
                notice(
                    icon: "exclamationmark.triangle.fill",
                    title: title,
                    text: error.displayText,
                    tint: VPTheme.warning
                )
                HStack {
                    Spacer(minLength: 0)
                    Button("Retry read", action: retry)
                        .buttonStyle(.bordered)
                        .controlSize(.small)
                }
            }
        }
    }

    private func loadingRow(_ text: String) -> some View {
        HStack(spacing: 8) {
            ProgressView().controlSize(.small)
            Text(text)
                .font(VPTheme.mono(8.5))
                .foregroundStyle(VPTheme.textTertiary)
        }
        .frame(maxWidth: .infinity)
        .padding(.vertical, 10)
    }

    private func emptyRow(_ text: String) -> some View {
        Text(text)
            .font(VPTheme.mono(8.5))
            .foregroundStyle(VPTheme.textSecondary)
            .fixedSize(horizontal: false, vertical: true)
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

private struct ClaimHistoryRow: View {
    let event: ProjectClaimHistoryEvent

    var body: some View {
        HStack(alignment: .top, spacing: 8) {
            Text(event.kindLabel.uppercased())
                .font(.system(size: 7, weight: .semibold, design: .monospaced))
                .tracking(0.4)
                .foregroundStyle(kindTint)
                .padding(.horizontal, 6)
                .padding(.vertical, 2)
                .background(kindTint.opacity(0.10), in: Capsule())
                .overlay {
                    Capsule().strokeBorder(kindTint.opacity(0.24), lineWidth: 1)
                }
                .help(event.kindKind.detail)
            VStack(alignment: .leading, spacing: 2) {
                Text(event.timeLabel)
                    .font(.system(size: 8, design: .monospaced))
                    .foregroundStyle(VPTheme.textSecondary)
                    .lineLimit(1)
                    .textSelection(.enabled)
                Text(event.metadataSummary())
                    .font(.system(size: 8, design: .monospaced))
                    .foregroundStyle(VPTheme.textTertiary)
                    .lineLimit(2)
                    .textSelection(.enabled)
            }
            Spacer(minLength: 0)
            Text("#\(event.id)")
                .font(.system(size: 7, design: .monospaced))
                .foregroundStyle(VPTheme.textTertiary)
                .help("Monotonic claim event id")
        }
        .padding(8)
        .background(.white.opacity(0.02), in: RoundedRectangle(cornerRadius: 8))
        .overlay {
            RoundedRectangle(cornerRadius: 8)
                .strokeBorder(.white.opacity(0.04), lineWidth: 1)
        }
    }

    private var kindTint: Color {
        switch event.kindKind {
        case .created: VPTheme.success
        case .verified: VPTheme.accent
        case .superseded, .supersedes: VPTheme.warning
        case .archived: VPTheme.textTertiary
        case .unknown: VPTheme.warning
        }
    }
}
