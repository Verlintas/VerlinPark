import SwiftUI

/// Daemon-wide, read-only CUSTOS receipt evidence. The card reads the mirror
/// status, a bounded newest-first receipt window, and the newest imported
/// evidence bundles; it never reconciles, prunes, erases, compacts, imports, or
/// exports. SQLite remains authoritative.
struct CustosReceiptsCard: View {
    @Environment(AppModel.self) private var model

    @State private var selectedReceipt: CustosActionReceiptView?

    private var isBusy: Bool {
        model.custosReceiptsBusy || model.custosReceiptsListBusy
            || model.custosImportedBundlesBusy
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            header
            CustosSetupNotice(
                icon: "lock.doc",
                title: L10n.t("Read-only receipt evidence"),
                text: L10n.t("This card only reads custos.receipts.status, ")
                    + "custos.receipts.list, and custos.receipts.imported.list. It never "
                    + "reconciles, prunes, erases, compacts, imports, or exports. SQLite "
                    + "stays authoritative; the local hash chain is unsigned and not "
                    + "externally anchored.",
                tint: VPTheme.accent
            )
            mirrorContent
            if model.custosReceiptsStatus != nil {
                receiptsContent
            }
            importedContent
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
        .onChange(of: model.connection) { _, connection in
            if connection != .connected {
                selectedReceipt = nil
            }
        }
        .onChange(of: model.custosReceiptsStatus) { _, status in
            if status == nil {
                selectedReceipt = nil
            }
        }
        .onChange(of: model.custosReceipts) { _, receipts in
            guard let selected = selectedReceipt else { return }
            if !receipts.contains(selected) {
                selectedReceipt = nil
            }
        }
        .sheet(item: $selectedReceipt) { receipt in
            CustosReceiptDetailSheet(receipt: receipt)
        }
    }

    private var header: some View {
        HStack(alignment: .top, spacing: 9) {
            Image(systemName: "checkmark.seal")
                .font(.system(size: 12, weight: .semibold))
                .foregroundStyle(VPTheme.accent)
                .frame(width: 18)
            VStack(alignment: .leading, spacing: 2) {
                SectionLabel(title: L10n.t("CUSTOS receipts"))
                Text(L10n.t("Local evidence mirror"))
                    .font(.system(size: 13, weight: .semibold, design: .rounded))
                Text("Daemon-wide · read-only inspection")
                    .font(.system(size: 8, design: .monospaced))
                    .foregroundStyle(VPTheme.textTertiary)
            }
            Spacer(minLength: 4)
            if isBusy {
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
                    .accessibilityLabel(L10n.t("CUSTOS receipt mirror"))
                    .accessibilityValue(L10n.t(status.stateLabel))
            }
            Button {
                Task { await model.reloadCustosReceipts() }
            } label: {
                Image(systemName: "arrow.clockwise")
                    .font(.system(size: 10, weight: .semibold))
            }
            .buttonStyle(.borderless)
            .controlSize(.small)
            .disabled(isBusy)
            .help(
                "Refresh custos.receipts.status, custos.receipts.list, and "
                    + "custos.receipts.imported.list; nothing is mutated"
            )
            .accessibilityLabel(L10n.t("Refresh CUSTOS receipt status"))
        }
    }

    @ViewBuilder
    private var mirrorContent: some View {
        if let status = model.custosReceiptsStatus {
            mirrorSummary(status)
            if !status.issues.isEmpty {
                issuesSection(status)
            }
        } else if isBusy {
            HStack(spacing: 8) {
                ProgressView().controlSize(.small)
                Text(L10n.t("Loading the daemon receipt-mirror status…"))
                    .font(.system(size: 9, design: .monospaced))
                    .foregroundStyle(VPTheme.textSecondary)
            }
        } else if let error = model.custosReceiptsStatusError {
            CustosSetupNotice(
                icon: "xmark.octagon.fill",
                title: L10n.t("Receipt mirror unavailable"),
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
            Text(L10n.t("No receipt mirror status is loaded. Refresh to ask the daemon."))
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
                Text(L10n.t("RECENT RECEIPTS"))
                    .font(.system(size: 7, weight: .semibold, design: .monospaced))
                    .tracking(0.7)
                    .foregroundStyle(VPTheme.textTertiary)
                Spacer()
                Text("newest first · \(model.custosReceiptsWindow.limit) max")
                    .font(.system(size: 7.5, design: .monospaced))
                    .foregroundStyle(VPTheme.textTertiary)
            }

            receiptControls

            if let error = model.custosReceiptsListError {
                CustosSetupNotice(
                    icon: "exclamationmark.triangle.fill",
                    title: L10n.t("Receipt list unavailable"),
                    text: error.displayText,
                    tint: VPTheme.warning
                )
                HStack {
                    Spacer(minLength: 0)
                    Button("Retry list") {
                        Task { await model.reloadCustosReceiptsList() }
                    }
                    .buttonStyle(.borderless)
                    .controlSize(.small)
                    .disabled(isBusy)
                    .help("Retry only custos.receipts.list; the valid mirror status stays visible")
                }
            }

            if model.custosReceipts.isEmpty {
                if model.custosReceiptsListError == nil {
                    Text(emptyReceiptsText)
                        .font(.system(size: 9, design: .monospaced))
                        .foregroundStyle(VPTheme.textSecondary)
                        .fixedSize(horizontal: false, vertical: true)
                }
            } else {
                VStack(spacing: 6) {
                    ForEach(
                        Array(model.custosReceipts.prefix(model.custosReceiptsWindow.limit))
                    ) { receipt in
                        CustosReceiptRow(receipt: receipt) {
                            selectedReceipt = receipt
                        }
                    }
                }
                if model.custosReceipts.count >= model.custosReceiptsWindow.limit {
                    Text(
                        "The requested window is full at \(model.custosReceiptsWindow.limit) rows. "
                            + "There is no offset paging here; older rows are not fetched by this card. "
                            + "Use `vp custos-receipts --limit N` for a different bounded window."
                    )
                    .font(.system(size: 8, design: .monospaced))
                    .foregroundStyle(VPTheme.textTertiary)
                    .fixedSize(horizontal: false, vertical: true)
                }
            }
        }
    }

    // MARK: - Imported evidence bundles

    /// Bounded, read-only imported-bundle evidence. The section is independent
    /// of the mirror status and receipt rows and never offers import, prune, or
    /// delete controls.
    private var importedContent: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack(alignment: .firstTextBaseline) {
                Text("IMPORTED EVIDENCE BUNDLES")
                    .font(.system(size: 7, weight: .semibold, design: .monospaced))
                    .tracking(0.7)
                    .foregroundStyle(VPTheme.textTertiary)
                Spacer()
                if model.custosImportedBundlesBusy {
                    ProgressView().controlSize(.small)
                }
                Text("newest \(CustosImportedReceiptWindow.limit) · isolated evidence")
                    .font(.system(size: 7.5, design: .monospaced))
                    .foregroundStyle(VPTheme.textTertiary)
            }

            CustosSetupNotice(
                icon: "shippingbox",
                title: "Archive evidence, not live idempotency",
                text: "Imported bundles are hash-verified archive evidence kept "
                    + "separately from the live receipt ledger. They do not authorize "
                    + "actions, are not consulted for action idempotency, and do not "
                    + "satisfy the mirror or SQLite checks. Import, prune, and delete "
                    + "stay explicit CLI operations; this card offers none of them.",
                tint: VPTheme.accent
            )

            if let error = model.custosImportedBundlesError {
                CustosSetupNotice(
                    icon: "exclamationmark.triangle.fill",
                    title: L10n.t("Imported bundle list unavailable"),
                    text: error.displayText,
                    tint: VPTheme.warning
                )
                HStack {
                    Spacer(minLength: 0)
                    Button("Retry imported list") {
                        Task { await model.reloadCustosImportedBundles() }
                    }
                    .buttonStyle(.borderless)
                    .controlSize(.small)
                    .disabled(isBusy)
                    .help(
                        "Retry only custos.receipts.imported.list; mirror status and "
                            + "normal receipt rows stay visible"
                    )
                }
            }

            if model.custosImportedBundles.isEmpty {
                if model.custosImportedBundlesError == nil {
                    if model.custosImportedBundlesBusy {
                        HStack(spacing: 8) {
                            ProgressView().controlSize(.small)
                            Text("Loading imported evidence bundles…")
                                .font(.system(size: 9, design: .monospaced))
                                .foregroundStyle(VPTheme.textSecondary)
                        }
                    } else if !model.custosImportedBundlesLoaded {
                        Text(
                            "No imported bundle state is loaded. Refresh to ask the daemon; "
                                + "this card never imports, prunes, or deletes bundles."
                        )
                        .font(.system(size: 9, design: .monospaced))
                        .foregroundStyle(VPTheme.textSecondary)
                        .fixedSize(horizontal: false, vertical: true)
                    } else {
                        Text(
                            "No imported evidence bundles are recorded. Import is an "
                                + "explicit CLI operation (`vp custos-receipts-import`); this "
                                + "card never imports, prunes, or deletes bundles."
                        )
                        .font(.system(size: 9, design: .monospaced))
                        .foregroundStyle(VPTheme.textSecondary)
                        .fixedSize(horizontal: false, vertical: true)
                    }
                }
            } else {
                VStack(spacing: 6) {
                    ForEach(model.custosImportedBundles) { bundle in
                        CustosImportedBundleRow(bundle: bundle)
                    }
                }
                if model.custosImportedBundles.count >= CustosImportedReceiptWindow.limit {
                    Text(
                        "The imported-bundle section is full at "
                            + "\(CustosImportedReceiptWindow.limit) rows. There is no "
                            + "paging here; use `vp custos-receipts-imported --limit N` "
                            + "for a different bounded window."
                    )
                    .font(.system(size: 8, design: .monospaced))
                    .foregroundStyle(VPTheme.textTertiary)
                    .fixedSize(horizontal: false, vertical: true)
                }
            }
        }
    }

    private var receiptControls: some View {
        HStack(spacing: 10) {
            Picker(
                "Status",
                selection: Binding(
                    get: { model.custosReceiptsFilter },
                    set: { filter in
                        Task { await model.setCustosReceiptsFilter(filter) }
                    }
                )
            ) {
                ForEach(CustosReceiptStatusFilter.allCases) { filter in
                    Text(filter.label).tag(filter)
                }
            }
            .pickerStyle(.segmented)
            .labelsHidden()
            .controlSize(.small)
            .frame(maxWidth: 380)
            .disabled(isBusy)
            .help("Filter the newest receipt window by status; this reloads the list only.")
            .accessibilityLabel(L10n.t("Receipt status filter"))

            Picker(
                "Window",
                selection: Binding(
                    get: { model.custosReceiptsWindow },
                    set: { window in
                        Task { await model.setCustosReceiptsWindow(window) }
                    }
                )
            ) {
                ForEach(CustosReceiptWindow.allCases) { window in
                    Text(window.label).tag(window)
                }
            }
            .pickerStyle(.menu)
            .controlSize(.small)
            .fixedSize()
            .disabled(isBusy)
            .help(
                "Newest receipt window, 20–200 rows. The RPC has no offset paging, so older rows stay in the CLI."
            )
            .accessibilityLabel(L10n.t("Receipt window size"))
        }
    }

    private var emptyReceiptsText: String {
        let limit = model.custosReceiptsWindow.limit
        if model.custosReceiptsFilter == .all {
            return "No action receipts are recorded. Requested, applied, and "
                + "postcondition-failed actions appear here after the daemon records them."
        }
        return "No \(model.custosReceiptsFilter.label.lowercased()) receipts are in the newest "
            + "\(limit) rows. Choose All or a larger window; this card has no offset paging."
    }

    private var footer: some View {
        HStack(spacing: 8) {
            Text(
                "No retention controls here. Prune, erase, compact, reconcile, "
                    + "export, import, and imported-bundle delete stay explicit CLI "
                    + "operations."
            )
            .font(.system(size: 8, design: .monospaced))
            .foregroundStyle(VPTheme.textTertiary)
            .fixedSize(horizontal: false, vertical: true)
            Spacer(minLength: 4)
            Button {
                Task { await model.reloadCustosReceipts() }
            } label: {
                Label(L10n.t("Refresh"), systemImage: "arrow.clockwise")
                    .font(.system(size: 9, weight: .medium))
            }
            .buttonStyle(.bordered)
            .controlSize(.small)
            .disabled(isBusy)
        }
    }

    private func metric(_ title: String, _ value: String) -> some View {
        VStack(alignment: .leading, spacing: 2) {
            Text(L10n.t(title).uppercased())
                .font(.system(size: 6.5, weight: .semibold, design: .monospaced))
                .foregroundStyle(VPTheme.textTertiary)
            Text(value)
                .font(.system(size: 9.5, weight: .medium, design: .monospaced))
                .foregroundStyle(VPTheme.textPrimary)
                .lineLimit(1)
                .truncationMode(.middle)
        }
        .frame(minWidth: 92, alignment: .leading)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(L10n.t(title))
        .accessibilityValue(value)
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
    let onSelect: () -> Void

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
                Button {
                    onSelect()
                } label: {
                    Label("Details", systemImage: "info.circle")
                        .font(.system(size: 7.5, weight: .medium))
                }
                .buttonStyle(.borderless)
                .controlSize(.small)
                .help("Show read-only receipt metadata")
                .accessibilityLabel("Show details for intent \(receipt.intentLabel)")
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
        .accessibilityAction(named: "Show receipt details") {
            onSelect()
        }
    }

    private var statusTint: Color {
        custosReceiptStatusTint(for: receipt)
    }
}

// MARK: - Imported evidence row

/// One imported evidence bundle. This row is metadata only: no open, import,
/// prune, or delete action is offered.
private struct CustosImportedBundleRow: View {
    let bundle: CustosImportedReceiptBundleView

    var body: some View {
        VStack(alignment: .leading, spacing: 3) {
            HStack(spacing: 6) {
                Text("SHA-256")
                    .font(.system(size: 7, weight: .semibold, design: .monospaced))
                    .foregroundStyle(VPTheme.textTertiary)
                Text(bundle.shortHashLabel)
                    .font(.system(size: 7.5, weight: .semibold, design: .monospaced))
                    .foregroundStyle(VPTheme.accent)
                    .lineLimit(1)
                    .truncationMode(.middle)
                    .help(bundle.bundleHashLabel)
                Spacer(minLength: 4)
                Text("imported \(bundle.importedAtLabel)")
                    .font(.system(size: 7.5, design: .monospaced))
                    .foregroundStyle(VPTheme.textTertiary)
            }

            HStack(spacing: 10) {
                Text("exported \(bundle.exportedAtUnixLabel)")
                Text("\(bundle.receiptsLabel) receipts")
                Text("\(bundle.tombstonesLabel) tombstones")
            }
            .font(.system(size: 7.5, design: .monospaced))
            .foregroundStyle(VPTheme.textSecondary)
            .lineLimit(1)
            .truncationMode(.middle)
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
            "Imported bundle \(bundle.shortHashLabel), imported \(bundle.importedAtLabel), "
                + "exported \(bundle.exportedAtLabel), \(bundle.receiptsLabel) receipts, "
                + "\(bundle.tombstonesLabel) tombstones"
        )
    }
}

// MARK: - Receipt detail

/// Read-only metadata sheet for one receipt row. It offers no reconcile,
/// prune, erase, compact, import, or export action and no secret copying; the
/// values are the metadata already returned by `custos.receipts.list`.
private struct CustosReceiptDetailSheet: View {
    let receipt: CustosActionReceiptView

    @Environment(\.dismiss) private var dismiss

    private var statusTint: Color {
        custosReceiptStatusTint(for: receipt)
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            header
            VPHairline()
            ScrollView {
                VStack(alignment: .leading, spacing: 12) {
                    detailSection("Receipt") {
                        detailRow("Intent ID", receipt.intentLabel)
                        detailRow("Action ID", receipt.actionLabel)
                        detailRow("Status", receipt.statusLabel)
                        detailRow("Replayed", receipt.replayLabel)
                    }
                    detailSection("Target") {
                        detailRow("Target kind", receipt.targetKindLabel)
                        detailRow("Target ref", receipt.targetRefLabel)
                        detailRow("Session ID", receipt.sessionLabel)
                        detailRow("Target hash", receipt.targetHashLabel)
                    }
                    detailSection("Timing · unix seconds") {
                        detailRow("Applied", appliedAtDetail)
                        detailRow("Failed", failedAtDetail)
                    }
                    detailSection("Postcondition") {
                        detailRow("Recorded postcondition", receipt.postconditionLabel ?? "--")
                    }
                    CustosSetupNotice(
                        icon: "lock.doc",
                        title: "Metadata only",
                        text: "This sheet is a read-only projection of custos.receipts.list. "
                            + "It offers no retention, repair, reconcile, export, import, or "
                            + "erase action; SQLite remains authoritative.",
                        tint: VPTheme.accent
                    )
                }
                .padding(20)
                .frame(maxWidth: .infinity, alignment: .leading)
            }
            VPHairline()
            HStack(spacing: 10) {
                Text("No mutation controls are offered on this receipt.")
                    .font(.system(size: 8, design: .monospaced))
                    .foregroundStyle(VPTheme.textTertiary)
                Spacer(minLength: 4)
                Button("Close") { dismiss() }
                    .buttonStyle(.borderedProminent)
                    .controlSize(.small)
                    .keyboardShortcut(.cancelAction)
            }
            .padding(.horizontal, 20)
            .padding(.vertical, 14)
        }
        .frame(minWidth: 540, idealWidth: 600, minHeight: 480)
        .background(VPTheme.canvas)
    }

    private var header: some View {
        HStack(alignment: .top, spacing: 12) {
            Image(systemName: "checkmark.seal.fill")
                .font(.system(size: 18, weight: .semibold))
                .foregroundStyle(VPTheme.accent)
                .frame(width: 26)
            VStack(alignment: .leading, spacing: 4) {
                SectionLabel(title: L10n.t("CUSTOS receipt"))
                HStack(spacing: 7) {
                    Text(receipt.actionLabel)
                        .font(.system(size: 18, weight: .semibold, design: .rounded))
                        .foregroundStyle(VPTheme.textPrimary)
                    Text(receipt.statusLabel.uppercased())
                        .font(.system(size: 7.5, weight: .semibold, design: .monospaced))
                        .foregroundStyle(statusTint)
                        .padding(.horizontal, 7)
                        .padding(.vertical, 2)
                        .background(statusTint.opacity(0.10), in: Capsule())
                        .overlay {
                            Capsule().strokeBorder(statusTint.opacity(0.24), lineWidth: 1)
                        }
                    if receipt.replayed {
                        Text("REPLAYED")
                            .font(.system(size: 7.5, weight: .semibold, design: .monospaced))
                            .foregroundStyle(VPTheme.textTertiary)
                    }
                }
                Text("Read-only metadata · intent \(receipt.intentLabel)")
                    .font(.system(size: 8.5, design: .monospaced))
                    .foregroundStyle(VPTheme.textTertiary)
                    .textSelection(.enabled)
            }
            Spacer(minLength: 4)
            Button(L10n.t("Close")) { dismiss() }
                .buttonStyle(.bordered)
                .controlSize(.small)
        }
        .padding(20)
    }

    private var appliedAtDetail: String {
        guard receipt.appliedAtUnix > 0 else { return "--" }
        return "\(receipt.appliedAtUnixLabel) · \(receipt.appliedAtLabel)"
    }

    private var failedAtDetail: String {
        guard receipt.failedAtUnix != nil, receipt.failedAtUnixLabel != "--" else { return "--" }
        return "\(receipt.failedAtUnixLabel) · \(receipt.failedAtLabel ?? "--")"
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
            Text(value)
                .font(.system(size: 9.5, design: .monospaced))
                .foregroundStyle(VPTheme.textPrimary)
                .textSelection(.enabled)
                .fixedSize(horizontal: false, vertical: true)
        }
    }
}

private func custosReceiptStatusTint(for receipt: CustosActionReceiptView) -> Color {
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
