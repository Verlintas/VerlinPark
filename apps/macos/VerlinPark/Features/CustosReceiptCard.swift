import SwiftUI

/// Daemon-wide, read-only CUSTOS receipt evidence. The card reads the mirror
/// status and a bounded newest-first receipt window; it never reconciles,
/// prunes, erases, compacts, imports, or exports. SQLite remains authoritative.
struct CustosReceiptsCard: View {
    @Environment(AppModel.self) private var model

    private let receiptLimit = 20

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            header
            CustosSetupNotice(
                icon: "lock.doc",
                title: "Read-only receipt evidence",
                text: "This card only reads custos.receipts.status and "
                    + "custos.receipts.list. It never reconciles, prunes, erases, "
                    + "compacts, imports, or exports. SQLite stays authoritative; "
                    + "the local hash chain is unsigned and not externally anchored.",
                tint: VPTheme.accent
            )
            mirrorContent
            if model.custosReceiptsStatus != nil {
                receiptsContent
            }
            footer
        }
        .padding(14)
        .background(.white.opacity(0.035), in: RoundedRectangle(cornerRadius: 14, style: .continuous))
        .overlay {
            RoundedRectangle(cornerRadius: 14, style: .continuous)
                .strokeBorder(.white.opacity(0.06), lineWidth: 1)
        }
        .vpHoverLift(scale: 1.003, lift: 1)
        .vpAppear(index: 0)
        .task {
            await model.loadCustosReceipts()
        }
    }

    private var header: some View {
        HStack(alignment: .top, spacing: 9) {
            Image(systemName: "checkmark.seal")
                .font(.system(size: 12, weight: .semibold))
                .foregroundStyle(VPTheme.accent)
                .frame(width: 18)
            VStack(alignment: .leading, spacing: 2) {
                SectionLabel(title: "CUSTOS receipts")
                Text("Local evidence mirror")
                    .font(.system(size: 13, weight: .semibold, design: .rounded))
                Text("Daemon-wide · read-only inspection")
                    .font(.system(size: 8, design: .monospaced))
                    .foregroundStyle(VPTheme.textTertiary)
            }
            Spacer(minLength: 4)
            if model.custosReceiptsBusy {
                ProgressView().controlSize(.small)
            }
            if let status = model.custosReceiptsStatus {
                Text(status.stateLabel.uppercased())
                    .font(.system(size: 7, weight: .semibold, design: .monospaced))
                    .tracking(0.4)
                    .foregroundStyle(mirrorTint(status))
                    .padding(.horizontal, 7)
                    .padding(.vertical, 3)
                    .background(mirrorTint(status).opacity(0.10), in: Capsule())
                    .overlay {
                        Capsule().strokeBorder(mirrorTint(status).opacity(0.24), lineWidth: 1)
                    }
                    .help(status.stateDetail)
                    .accessibilityLabel("CUSTOS receipt mirror \(status.stateLabel)")
            }
            Button {
                Task { await model.reloadCustosReceipts() }
            } label: {
                Image(systemName: "arrow.clockwise")
                    .font(.system(size: 10, weight: .semibold))
            }
            .buttonStyle(.borderless)
            .controlSize(.small)
            .disabled(model.custosReceiptsBusy)
            .help("Refresh custos.receipts.status and custos.receipts.list; nothing is mutated")
            .accessibilityLabel("Refresh CUSTOS receipt status")
        }
    }

    @ViewBuilder
    private var mirrorContent: some View {
        if let status = model.custosReceiptsStatus {
            mirrorSummary(status)
            if !status.issues.isEmpty {
                issuesSection(status)
            }
        } else if model.custosReceiptsBusy {
            HStack(spacing: 8) {
                ProgressView().controlSize(.small)
                Text("Loading the daemon receipt-mirror status…")
                    .font(.system(size: 9, design: .monospaced))
                    .foregroundStyle(VPTheme.textSecondary)
            }
        } else if let error = model.custosReceiptsStatusError {
            CustosSetupNotice(
                icon: "xmark.octagon.fill",
                title: "Receipt mirror unavailable",
                text: error.displayText,
                tint: VPTheme.warning
            )
        } else if model.connection != .connected {
            Text(
                "Daemon offline. Receipt state is unavailable and no mirror "
                    + "validity is claimed until the next successful refresh."
            )
            .font(.system(size: 9, design: .monospaced))
            .foregroundStyle(VPTheme.textSecondary)
            .fixedSize(horizontal: false, vertical: true)
        } else {
            Text("No receipt mirror status is loaded. Refresh to ask the daemon.")
                .font(.system(size: 9, design: .monospaced))
                .foregroundStyle(VPTheme.textSecondary)
        }
    }

    private func mirrorSummary(_ status: CustosReceiptMirrorStatusView) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            Grid(alignment: .leading, horizontalSpacing: 18, verticalSpacing: 8) {
                GridRow {
                    metric("Mirror", status.stateLabel)
                    metric("Manifest", status.manifestLabel)
                    metric("Head", status.headLabel)
                    metric("Records", "\(status.records)")
                    metric("Tombstones", "\(status.tombstones)")
                }
                GridRow {
                    metric("DB receipts", "\(status.dbReceipts)")
                    metric("DB tombstones", "\(status.dbTombstones)")
                    metric("Pending tombstones", "\(status.pendingTombstones)")
                    metric("Drift", "\(status.drift)")
                    metric("Issues", status.issueCountLabel)
                }
            }
            Text(status.stateDetail)
                .font(.system(size: 9, design: .monospaced))
                .foregroundStyle(mirrorTint(status))
                .fixedSize(horizontal: false, vertical: true)
            if status.manifestStale {
                Label(
                    "The manifest is behind the log; the daemon reports it as stale. Reconcile is explicit and is not performed by this card.",
                    systemImage: "exclamationmark.triangle.fill"
                )
                .font(.system(size: 8.5, design: .monospaced))
                .foregroundStyle(VPTheme.warning)
                .fixedSize(horizontal: false, vertical: true)
            }
        }
        .padding(9)
        .background(.white.opacity(0.025), in: RoundedRectangle(cornerRadius: 9, style: .continuous))
        .overlay {
            RoundedRectangle(cornerRadius: 9, style: .continuous)
                .strokeBorder(.white.opacity(0.05), lineWidth: 1)
        }
    }

    private func issuesSection(_ status: CustosReceiptMirrorStatusView) -> some View {
        VStack(alignment: .leading, spacing: 3) {
            HStack {
                Text("MIRROR ISSUES")
                    .font(.system(size: 7, weight: .semibold, design: .monospaced))
                    .tracking(0.7)
                    .foregroundStyle(VPTheme.textTertiary)
                Spacer()
                Text("\(status.issues.count) reported")
                    .font(.system(size: 7.5, design: .monospaced))
                    .foregroundStyle(VPTheme.textTertiary)
            }
            ForEach(Array(status.issues.prefix(8).enumerated()), id: \.offset) { _, issue in
                Text(issue)
                    .font(.system(size: 8.5, design: .monospaced))
                    .foregroundStyle(VPTheme.warning)
                    .textSelection(.enabled)
                    .fixedSize(horizontal: false, vertical: true)
            }
            if status.issues.count > 8 {
                Text("… \(status.issues.count - 8) more issue(s)")
                    .font(.system(size: 8, design: .monospaced))
                    .foregroundStyle(VPTheme.textTertiary)
            }
        }
        .padding(9)
        .background(VPTheme.warning.opacity(0.04), in: RoundedRectangle(cornerRadius: 9, style: .continuous))
        .overlay {
            RoundedRectangle(cornerRadius: 9, style: .continuous)
                .strokeBorder(VPTheme.warning.opacity(0.14), lineWidth: 1)
        }
    }

    private var receiptsContent: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack(alignment: .firstTextBaseline) {
                Text("RECENT RECEIPTS")
                    .font(.system(size: 7, weight: .semibold, design: .monospaced))
                    .tracking(0.7)
                    .foregroundStyle(VPTheme.textTertiary)
                Spacer()
                Text("newest first · limit \(receiptLimit)")
                    .font(.system(size: 7.5, design: .monospaced))
                    .foregroundStyle(VPTheme.textTertiary)
            }

            if let error = model.custosReceiptsListError {
                CustosSetupNotice(
                    icon: "exclamationmark.triangle.fill",
                    title: "Receipt list unavailable",
                    text: error.displayText,
                    tint: VPTheme.warning
                )
            }

            if model.custosReceipts.isEmpty {
                if model.custosReceiptsListError == nil {
                    Text(
                        "No action receipts are recorded. Requested, applied, and "
                            + "postcondition-failed actions appear here after the daemon records them."
                    )
                    .font(.system(size: 9, design: .monospaced))
                    .foregroundStyle(VPTheme.textSecondary)
                    .fixedSize(horizontal: false, vertical: true)
                }
            } else {
                VStack(spacing: 6) {
                    ForEach(model.custosReceipts.prefix(receiptLimit)) { receipt in
                        CustosReceiptRow(receipt: receipt)
                    }
                }
                if model.custosReceipts.count >= receiptLimit {
                    Text(
                        "Showing the newest \(receiptLimit) receipts. Use "
                            + "`vp custos-receipts --limit N` for a different bounded window."
                    )
                    .font(.system(size: 8, design: .monospaced))
                    .foregroundStyle(VPTheme.textTertiary)
                }
            }
        }
    }

    private var footer: some View {
        HStack(spacing: 8) {
            Text(
                "No retention controls here. Prune, erase, compact, reconcile, "
                    + "export, and import stay explicit CLI operations."
            )
            .font(.system(size: 8, design: .monospaced))
            .foregroundStyle(VPTheme.textTertiary)
            .fixedSize(horizontal: false, vertical: true)
            Spacer(minLength: 4)
            Button {
                Task { await model.reloadCustosReceipts() }
            } label: {
                Label("Refresh", systemImage: "arrow.clockwise")
                    .font(.system(size: 9, weight: .medium))
            }
            .buttonStyle(.bordered)
            .controlSize(.small)
            .disabled(model.custosReceiptsBusy)
        }
    }

    private func metric(_ title: String, _ value: String) -> some View {
        VStack(alignment: .leading, spacing: 2) {
            Text(title.uppercased())
                .font(.system(size: 6.5, weight: .semibold, design: .monospaced))
                .foregroundStyle(VPTheme.textTertiary)
            Text(value)
                .font(.system(size: 9.5, weight: .medium, design: .monospaced))
                .foregroundStyle(VPTheme.textPrimary)
                .lineLimit(1)
                .truncationMode(.middle)
        }
        .frame(minWidth: 92, alignment: .leading)
    }

    private func mirrorTint(_ status: CustosReceiptMirrorStatusView) -> Color {
        if !status.mirrorPresent {
            return VPTheme.textTertiary
        }
        if !status.mirrorValid {
            return VPTheme.danger
        }
        if status.manifestStale || status.drift > 0 || status.pendingTombstones > 0
            || !status.issues.isEmpty
        {
            return VPTheme.warning
        }
        return VPTheme.success
    }
}

private struct CustosReceiptRow: View {
    let receipt: CustosActionReceiptView

    var body: some View {
        VStack(alignment: .leading, spacing: 3) {
            HStack(spacing: 6) {
                Text(receipt.actionLabel)
                    .font(.system(size: 7.5, weight: .semibold, design: .monospaced))
                    .foregroundStyle(VPTheme.accent)
                    .padding(.horizontal, 5)
                    .padding(.vertical, 1)
                    .background(VPTheme.accent.opacity(0.09), in: Capsule())
                Text(receipt.statusLabel.uppercased())
                    .font(.system(size: 7, weight: .semibold, design: .monospaced))
                    .foregroundStyle(statusTint)
                    .padding(.horizontal, 5)
                    .padding(.vertical, 1)
                    .background(statusTint.opacity(0.10), in: Capsule())
                if receipt.replayed {
                    Text("REPLAYED")
                        .font(.system(size: 7, weight: .semibold, design: .monospaced))
                        .foregroundStyle(VPTheme.textTertiary)
                }
                Spacer(minLength: 4)
                Text(receipt.appliedAtLabel)
                    .font(.system(size: 7.5, design: .monospaced))
                    .foregroundStyle(VPTheme.textTertiary)
            }

            HStack(spacing: 10) {
                Text("intent \(receipt.intentLabel)")
                Text("target \(receipt.targetLabel)")
                Text("session \(receipt.sessionLabel)")
            }
            .font(.system(size: 7.5, design: .monospaced))
            .foregroundStyle(VPTheme.textSecondary)
            .lineLimit(1)
            .truncationMode(.middle)

            if let postcondition = receipt.postconditionLabel {
                Text("postcondition: \(postcondition)")
                    .font(.system(size: 8, design: .monospaced))
                    .foregroundStyle(VPTheme.textSecondary)
                    .lineLimit(2)
                    .fixedSize(horizontal: false, vertical: true)
            }

            if receipt.statusIsFailure, let failedAt = receipt.failedAtLabel {
                Text("failed \(failedAt)")
                    .font(.system(size: 7.5, design: .monospaced))
                    .foregroundStyle(VPTheme.danger)
            }
        }
        .padding(8)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(.white.opacity(0.025), in: RoundedRectangle(cornerRadius: 8, style: .continuous))
        .overlay {
            RoundedRectangle(cornerRadius: 8, style: .continuous)
                .strokeBorder(.white.opacity(0.05), lineWidth: 1)
        }
        .textSelection(.enabled)
        .accessibilityElement(children: .combine)
        .accessibilityLabel(
            "\(receipt.actionLabel), \(receipt.statusLabel), intent \(receipt.intentLabel), "
                + "target \(receipt.targetLabel), applied \(receipt.appliedAtLabel)"
        )
    }

    private var statusTint: Color {
        if receipt.statusIsApplied {
            return VPTheme.success
        }
        if receipt.statusIsRequested {
            return VPTheme.warning
        }
        if receipt.statusIsFailure {
            return VPTheme.danger
        }
        return VPTheme.textTertiary
    }
}
