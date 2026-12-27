import AppKit
import SwiftUI

/// Project-scoped CUSTOS setup. This is an acknowledgement and command-copy
/// surface, not a privileged installer: the view never elevates, never asks
/// for a password, and never executes the root command it offers to copy.
struct CustosPolicyCard: View {
    @Environment(AppModel.self) private var model
    let project: Project

    private var status: ProjectCustosStatusView? {
        guard let status = model.custosStatus, status.projectID == project.id else { return nil }
        return status
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            header
            CustosObserverWarning()
            statusFeedback
            if let status {
                CustosTierSummary(status: status)
                CustosPolicyEditor(status: status)
                CustosGateMatrixView(status: status)
                daemonWarnings(status)
                CustosAdvancedInstallPanel(status: status)
            } else if model.custosStatusBusy {
                HStack(spacing: 8) {
                    ProgressView().controlSize(.small)
                    Text("Loading CUSTOS status from the daemon…")
                        .font(.system(size: 9, design: .monospaced))
                        .foregroundStyle(VPTheme.textSecondary)
                }
            } else {
                Text(CustosSetupCopy.unavailable)
                    .font(.system(size: 9.5, design: .monospaced))
                    .foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
            }
        }
        .padding(14)
        .background(.white.opacity(0.035), in: RoundedRectangle(cornerRadius: 14, style: .continuous))
        .overlay {
            RoundedRectangle(cornerRadius: 14, style: .continuous)
                .strokeBorder(.white.opacity(0.06), lineWidth: 1)
        }
        .vpHoverLift(scale: 1.003, lift: 1)
        .vpAppear(index: 0)
        .task(id: project.id) {
            await model.loadCustosStatus()
        }
    }

    private var header: some View {
        HStack(alignment: .top, spacing: 9) {
            Image(systemName: "shield.lefthalf.filled")
                .font(.system(size: 12, weight: .semibold))
                .foregroundStyle(VPTheme.accent)
                .frame(width: 18)
            VStack(alignment: .leading, spacing: 2) {
                SectionLabel(title: L10n.t("CUSTOS admission"))
                Text(project.name)
                    .font(.system(size: 13, weight: .semibold, design: .rounded))
                    .lineLimit(1)
                Text(L10n.t("Observer / Advanced project setup"))
                    .font(.system(size: 8, design: .monospaced))
                    .foregroundStyle(VPTheme.textTertiary)
                    .lineLimit(1)
            }
            Spacer(minLength: 4)
            if model.custosStatusBusy {
                ProgressView().controlSize(.small)
            }
            Button {
                Task { await model.reloadCustosStatus() }
            } label: {
                Image(systemName: "arrow.clockwise")
                    .font(.system(size: 10, weight: .semibold))
            }
            .buttonStyle(.borderless)
            .controlSize(.small)
            .disabled(model.custosStatusBusy || model.custosSaveBusy)
            .help("Refresh project.custos.status without changing the policy.")
            .accessibilityLabel(L10n.t("Refresh CUSTOS status"))
            if let status {
                CustosTierBadge(status: status)
            }
        }
    }

    @ViewBuilder
    private var statusFeedback: some View {
        if let error = model.custosStatusError {
            CustosSetupNotice(
                icon: "exclamationmark.triangle.fill",
                title: "CUSTOS status request failed",
                text: error.displayText,
                tint: VPTheme.warning
            )
        }
        if let message = model.custosStatusMessage,
           message != model.custosStatusError?.displayText
        {
            CustosSetupNotice(
                icon: "arrow.clockwise.circle",
                title: "CUSTOS status",
                text: message,
                tint: VPTheme.warning
            )
        }
    }

    @ViewBuilder
    private func daemonWarnings(_ status: ProjectCustosStatusView) -> some View {
        if !status.warnings.isEmpty {
            VStack(alignment: .leading, spacing: 3) {
                Text(L10n.t("DAEMON WARNINGS"))
                    .font(.system(size: 7, weight: .semibold, design: .monospaced))
                    .foregroundStyle(VPTheme.textTertiary)
                ForEach(Array(status.warnings.prefix(6).enumerated()), id: \.offset) { _, warning in
                    Text(warning)
                        .font(.system(size: 9, design: .monospaced))
                        .foregroundStyle(VPTheme.warning)
                        .fixedSize(horizontal: false, vertical: true)
                }
            }
        }
    }
}

// MARK: - Warning and badge

struct CustosObserverWarning: View {
    var body: some View {
        CustosSetupNotice(
            icon: "exclamationmark.shield.fill",
            title: "Observer is observational only",
            text: CustosSetupCopy.observerWarning,
            tint: VPTheme.warning
        )
    }
}

struct CustosTierBadge: View {
    let status: ProjectCustosStatusView

    private var tint: Color {
        if status.advancedReported {
            return VPTheme.success
        }
        if status.tier == .observer {
            return VPTheme.accent
        }
        return VPTheme.textTertiary
    }

    var body: some View {
        Text(L10n.t(status.tierDisplayLabel))
            .font(.system(size: 7, weight: .semibold, design: .monospaced))
            .tracking(0.4)
            .foregroundStyle(tint)
            .padding(.horizontal, 7)
            .padding(.vertical, 3)
            .background(tint.opacity(0.10), in: Capsule())
            .overlay {
                Capsule().strokeBorder(tint.opacity(0.24), lineWidth: 1)
            }
            .help(status.markerStatusLabel)
            .accessibilityLabel(L10n.t("CUSTOS tier"))
            .accessibilityValue(L10n.t(status.tierDisplayLabel))
    }
}

// MARK: - Tier summary

private struct CustosTierSummary: View {
    let status: ProjectCustosStatusView

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack(alignment: .top, spacing: 20) {
                metric("Tier", status.tierDisplayLabel)
                metric("Marker", status.markerStatusLabel)
                metric("Root ownership", status.markerRequireRootOwner ? "Required" : "Not enforced")
                metric("Large-plan threshold", status.thresholdLabel)
                metric("Observer acknowledgement", status.observerAcknowledgementLabel)
            }
            if let policy = status.policy {
                Text(L10n.format("High-value project: %@", policy.highValue ? L10n.t("yes") : L10n.t("no")))
                    .font(.system(size: 9, design: .monospaced))
                    .foregroundStyle(policy.highValue ? VPTheme.warning : .secondary)
                if policy.highValue {
                    Text(
                        L10n
                            .t(
                                "High-value work always requires Advanced. An Observer acknowledgement cannot satisfy it."
                            )
                    )
                    .font(.system(size: 9, design: .monospaced))
                    .foregroundStyle(VPTheme.warning)
                    .fixedSize(horizontal: false, vertical: true)
                }
            } else {
                Text(L10n.t("The daemon did not report a project policy; editing is disabled."))
                    .font(.system(size: 9, design: .monospaced))
                    .foregroundStyle(VPTheme.warning)
            }
            Text(status.policySourceLabel)
                .font(.system(size: 8.5, design: .monospaced))
                .foregroundStyle(VPTheme.textTertiary)
                .lineLimit(2)
        }
        .padding(9)
        .background(.white.opacity(0.025), in: RoundedRectangle(cornerRadius: 9, style: .continuous))
        .overlay {
            RoundedRectangle(cornerRadius: 9, style: .continuous)
                .strokeBorder(.white.opacity(0.05), lineWidth: 1)
        }
    }

    private func metric(_ title: String, _ value: String) -> some View {
        VStack(alignment: .leading, spacing: 2) {
            Text(title.uppercased())
                .font(.system(size: 7, weight: .semibold, design: .monospaced))
                .foregroundStyle(VPTheme.textTertiary)
            Text(value)
                .font(.system(size: 9.5, weight: .medium, design: .monospaced))
                .foregroundStyle(VPTheme.textPrimary)
                .lineLimit(1)
        }
        .frame(minWidth: 86, alignment: .leading)
    }
}

// MARK: - Editor

private struct CustosPolicyEditor: View {
    @Environment(AppModel.self) private var model
    let status: ProjectCustosStatusView

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack {
                Text(L10n.t("PROJECT POLICY"))
                    .font(.system(size: 7, weight: .semibold, design: .monospaced))
                    .tracking(0.7)
                    .foregroundStyle(VPTheme.textTertiary)
                Spacer()
                if model.custosSaveBusy {
                    ProgressView().controlSize(.mini)
                }
            }

            if status.policy == nil {
                Text("The daemon did not report a policy for this project. Controls are disabled.")
                    .font(.system(size: 9, design: .monospaced))
                    .foregroundStyle(VPTheme.warning)
            } else {
                Toggle(L10n.t("High-value project"), isOn: draftBinding(\.highValue))
                    .toggleStyle(.switch)
                    .controlSize(.small)
                    .help(
                        "High-value projects always require CUSTOS Advanced. Observer acknowledgement cannot allow them."
                    )
                Text(L10n.t("High-value work cannot be admitted by an Observer acknowledgement."))
                    .font(.system(size: 8.5, design: .monospaced))
                    .foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)

                HStack(spacing: 8) {
                    Text("Large-plan threshold")
                        .font(.system(size: 9.5, design: .monospaced))
                    TextField("1...1000", text: draftBinding(\.largePlanThresholdText))
                        .accessibilityLabel(L10n.t("Large-plan threshold"))
                        .textFieldStyle(.roundedBorder)
                        .frame(width: 74)
                        .help("Plans above this task count are gated. Bounded 1...1000.")
                    Text("tasks · 1...1000 · plans strictly above this count are gated")
                        .font(.system(size: 8.5, design: .monospaced))
                        .foregroundStyle(VPTheme.textTertiary)
                        .lineLimit(1)
                }

                Divider().opacity(0.2)

                Toggle(
                    L10n.t("I acknowledge that Observer cannot contain or recover this work"),
                    isOn: draftBinding(\.observerUnattendedAck)
                )
                .toggleStyle(.switch)
                .controlSize(.small)
                .help(CustosSetupCopy.acknowledgementWarning)

                Text(CustosSetupCopy.acknowledgementWarning)
                    .font(.system(size: 8.5, design: .monospaced))
                    .foregroundStyle(VPTheme.warning)
                    .fixedSize(horizontal: false, vertical: true)

                Text(model.custosAcknowledgementStatusLine)
                    .font(.system(size: 9, design: .monospaced))
                    .foregroundStyle(
                        model.custosDraft.observerUnattendedAck
                            ? VPTheme.warning
                            : VPTheme.textSecondary
                    )
                    .fixedSize(horizontal: false, vertical: true)

                if let issue = model.custosDraft.validationIssue {
                    Label(issue.displayText, systemImage: "exclamationmark.triangle.fill")
                        .font(.system(size: 9, design: .monospaced))
                        .foregroundStyle(VPTheme.warning)
                        .fixedSize(horizontal: false, vertical: true)
                }
                if let error = model.custosSaveError {
                    Label(error.displayText, systemImage: "xmark.octagon.fill")
                        .font(.system(size: 9, design: .monospaced))
                        .foregroundStyle(VPTheme.danger)
                        .fixedSize(horizontal: false, vertical: true)
                }
                if let notice = model.custosSaveNotice {
                    Label(notice, systemImage: "checkmark.circle.fill")
                        .font(.system(size: 9, design: .monospaced))
                        .foregroundStyle(VPTheme.success)
                        .fixedSize(horizontal: false, vertical: true)
                }

                HStack(spacing: 8) {
                    Text(
                        model.custosDraft.hasChanges
                            ? L10n.t("Unsaved changes")
                            : L10n.t("No policy changes")
                    )
                    .font(.system(size: 8.5, design: .monospaced))
                    .foregroundStyle(
                        model.custosDraft.hasChanges
                            ? VPTheme.warning
                            : VPTheme.textTertiary
                    )
                    Spacer()
                    Button(L10n.t("Save CUSTOS policy")) {
                        Task { await model.saveCustosPolicy() }
                    }
                    .buttonStyle(.borderedProminent)
                    .controlSize(.small)
                    .disabled(!model.canSaveCustosPolicy)
                    .help(
                        "Save through project.custos_policy.set and refresh the daemon gate matrix."
                    )
                }
            }
        }
        .padding(10)
        .background(.white.opacity(0.025), in: RoundedRectangle(cornerRadius: 9, style: .continuous))
        .overlay {
            RoundedRectangle(cornerRadius: 9, style: .continuous)
                .strokeBorder(.white.opacity(0.05), lineWidth: 1)
        }
    }

    private func draftBinding<Value>(
        _ keyPath: WritableKeyPath<CustosPolicyDraft, Value>
    ) -> Binding<Value> {
        Binding(
            get: { model.custosDraft[keyPath: keyPath] },
            set: { newValue in
                model.custosDraft[keyPath: keyPath] = newValue
                model.clearCustosSaveFeedback()
            }
        )
    }
}

// MARK: - Gate matrix

private struct CustosGateMatrixView: View {
    let status: ProjectCustosStatusView

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack {
                Text(L10n.t("READ-ONLY GATE MATRIX"))
                    .font(.system(size: 7, weight: .semibold, design: .monospaced))
                    .tracking(0.7)
                    .foregroundStyle(VPTheme.textTertiary)
                Spacer()
                Text("Daemon-reported · this card never evaluates a gate")
                    .font(.system(size: 8, design: .monospaced))
                    .foregroundStyle(VPTheme.textTertiary)
            }
            if status.gates.isEmpty {
                Text(CustosSetupCopy.gateMatrixUnavailable)
                    .font(.system(size: 9, design: .monospaced))
                    .foregroundStyle(.secondary)
            } else {
                Grid(alignment: .leading, horizontalSpacing: 12, verticalSpacing: 6) {
                    GridRow {
                        matrixHeader("REASON")
                        matrixHeader("APPLIES")
                        matrixHeader("DECISION")
                        matrixHeader("CODE")
                    }
                    Divider()
                        .gridCellColumns(4)
                    ForEach(Array(status.gates.enumerated()), id: \.offset) { _, row in
                        GridRow(alignment: .top) {
                            VStack(alignment: .leading, spacing: 2) {
                                Text(row.reasonLabel)
                                    .font(.system(size: 9.5, weight: .medium, design: .monospaced))
                                    .foregroundStyle(VPTheme.textPrimary)
                                if !row.message.isEmpty {
                                    Text(row.message)
                                        .font(.system(size: 8, design: .monospaced))
                                        .foregroundStyle(VPTheme.textTertiary)
                                        .lineLimit(2)
                                        .fixedSize(horizontal: false, vertical: true)
                                }
                            }
                            .frame(minWidth: 190, maxWidth: .infinity, alignment: .leading)
                            Text(row.applicationLabel)
                                .font(.system(size: 9, design: .monospaced))
                                .foregroundStyle(row.applies ? VPTheme.textPrimary : VPTheme.textTertiary)
                                .frame(width: 58, alignment: .leading)
                            HStack(spacing: 5) {
                                Image(systemName: severityIcon(row.severity))
                                    .font(.system(size: 8, weight: .semibold))
                                Text(row.decisionLabel)
                                    .font(.system(size: 9, design: .monospaced))
                                    .lineLimit(2)
                            }
                            .foregroundStyle(severityTint(row.severity))
                            .frame(width: 220, alignment: .leading)
                            Text(row.codeLabel)
                                .font(.system(size: 8.5, design: .monospaced))
                                .foregroundStyle(.secondary)
                                .lineLimit(1)
                                .frame(width: 190, alignment: .leading)
                                .textSelection(.enabled)
                        }
                        .accessibilityElement(children: .combine)
                        .accessibilityLabel(row.accessibilityLabel)
                    }
                }
                .padding(9)
                .background(
                    .white.opacity(0.025),
                    in: RoundedRectangle(cornerRadius: 9, style: .continuous)
                )
                .overlay {
                    RoundedRectangle(cornerRadius: 9, style: .continuous)
                        .strokeBorder(.white.opacity(0.05), lineWidth: 1)
                }
            }
        }
    }

    private func matrixHeader(_ title: String) -> some View {
        Text(title)
            .font(.system(size: 7, weight: .semibold, design: .monospaced))
            .foregroundStyle(VPTheme.textTertiary)
    }

    private func severityIcon(_ severity: CustosGateSeverity) -> String {
        switch severity {
        case .allowed:
            "checkmark.circle"
        case .acknowledgementRequired:
            "hand.raised.fill"
        case .advancedRequired:
            "lock.shield.fill"
        case .notApplicable:
            "minus.circle"
        case .unknown:
            "questionmark.circle"
        }
    }

    private func severityTint(_ severity: CustosGateSeverity) -> Color {
        switch severity {
        case .allowed:
            VPTheme.success
        case .acknowledgementRequired:
            VPTheme.warning
        case .advancedRequired:
            VPTheme.danger
        case .notApplicable:
            VPTheme.textTertiary
        case .unknown:
            VPTheme.warning
        }
    }
}

// MARK: - Advanced

private struct CustosAdvancedInstallPanel: View {
    @Environment(AppModel.self) private var model
    let status: ProjectCustosStatusView

    var body: some View {
        VStack(alignment: .leading, spacing: 9) {
            HStack(spacing: 8) {
                Text("ADVANCED INSTALLATION")
                    .font(.system(size: 7, weight: .semibold, design: .monospaced))
                    .tracking(0.7)
                    .foregroundStyle(VPTheme.textTertiary)
                Spacer()
                Text(status.advancedReported ? "ADVANCED REPORTED" : "ADVANCED NOT INSTALLED")
                    .font(.system(size: 7, weight: .semibold, design: .monospaced))
                    .foregroundStyle(
                        status.advancedReported ? VPTheme.success : VPTheme.textTertiary
                    )
                    .padding(.horizontal, 6)
                    .padding(.vertical, 2)
                    .background(
                        (status.advancedReported ? VPTheme.success : VPTheme.textTertiary)
                            .opacity(0.10),
                        in: Capsule()
                    )
            }

            if status.advancedReported {
                Text(CustosAdvancedInstall.advancedReported)
                    .font(.system(size: 9, design: .monospaced))
                    .foregroundStyle(VPTheme.textSecondary)
                    .fixedSize(horizontal: false, vertical: true)
                HStack(alignment: .top, spacing: 18) {
                    advancedMetric("Marker", status.markerPathLabel)
                    if let installID = status.markerInstallIDLabel {
                        advancedMetric("Install id", installID)
                    }
                    if let epoch = status.markerEpochLabel {
                        advancedMetric("Epoch", epoch)
                    }
                    if let created = status.markerCreatedLabel {
                        advancedMetric("Created", created)
                    }
                }
            } else {
                Text(CustosSetupCopy.advancedNotInstalled)
                    .font(.system(size: 9, design: .monospaced))
                    .foregroundStyle(VPTheme.warning)
                    .fixedSize(horizontal: false, vertical: true)
                Text(status.markerDetail)
                    .font(.system(size: 8.5, design: .monospaced))
                    .foregroundStyle(VPTheme.textSecondary)
                    .fixedSize(horizontal: false, vertical: true)
            }

            VStack(alignment: .leading, spacing: 5) {
                HStack(spacing: 8) {
                    Text("ROOT INSTALL COMMAND")
                        .font(.system(size: 7, weight: .semibold, design: .monospaced))
                        .foregroundStyle(VPTheme.textTertiary)
                    Spacer()
                    Button {
                        copyCommand()
                    } label: {
                        Label("Copy", systemImage: "doc.on.doc")
                    }
                    .buttonStyle(.bordered)
                    .controlSize(.small)
                    .help("Copy the exact command; the app does not execute or elevate it.")
                }
                Text(CustosAdvancedInstall.command)
                    .font(.system(size: 8.5, design: .monospaced))
                    .foregroundStyle(VPTheme.textPrimary)
                    .textSelection(.enabled)
                    .fixedSize(horizontal: false, vertical: true)
                    .padding(7)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .background(
                        .black.opacity(0.18),
                        in: RoundedRectangle(cornerRadius: 7, style: .continuous)
                    )
                Text(CustosAdvancedInstall.commandContext)
                    .font(.system(size: 8, design: .monospaced))
                    .foregroundStyle(VPTheme.textTertiary)
                Text(CustosAdvancedInstall.noElevation)
                    .font(.system(size: 8.5, design: .monospaced))
                    .foregroundStyle(VPTheme.textSecondary)
                    .fixedSize(horizontal: false, vertical: true)
                Text(CustosAdvancedInstall.markerNote)
                    .font(.system(size: 8, design: .monospaced))
                    .foregroundStyle(VPTheme.textTertiary)
                    .fixedSize(horizontal: false, vertical: true)
            }
        }
        .padding(10)
        .background(.white.opacity(0.025), in: RoundedRectangle(cornerRadius: 9, style: .continuous))
        .overlay {
            RoundedRectangle(cornerRadius: 9, style: .continuous)
                .strokeBorder(.white.opacity(0.05), lineWidth: 1)
        }
    }

    private func advancedMetric(_ title: String, _ value: String) -> some View {
        VStack(alignment: .leading, spacing: 2) {
            Text(title.uppercased())
                .font(.system(size: 6.5, weight: .semibold, design: .monospaced))
                .foregroundStyle(VPTheme.textTertiary)
            Text(value)
                .font(.system(size: 8.5, design: .monospaced))
                .foregroundStyle(VPTheme.textPrimary)
                .lineLimit(1)
                .truncationMode(.middle)
        }
        .frame(maxWidth: 230, alignment: .leading)
    }

    private func copyCommand() {
        NSPasteboard.general.clearContents()
        NSPasteboard.general.setString(CustosAdvancedInstall.command, forType: .string)
        model.showToast(
            "CUSTOS install command copied",
            detail: "Operator-run only; the app did not elevate or execute it.",
            kind: .info
        )
    }
}

// MARK: - Shared notice

struct CustosSetupNotice: View {
    let icon: String
    let title: String
    let text: String
    let tint: Color

    var body: some View {
        HStack(alignment: .top, spacing: 8) {
            Image(systemName: icon)
                .font(.system(size: 10, weight: .semibold))
                .foregroundStyle(tint)
                .frame(width: 14)
            VStack(alignment: .leading, spacing: 2) {
                Text(L10n.t(title))
                    .font(.system(size: 9, weight: .semibold, design: .monospaced))
                    .foregroundStyle(tint)
                Text(L10n.t(text))
                    .font(.system(size: 8.5, design: .monospaced))
                    .foregroundStyle(VPTheme.textSecondary)
                    .fixedSize(horizontal: false, vertical: true)
            }
            Spacer(minLength: 0)
        }
        .padding(8)
        .background(tint.opacity(0.06), in: RoundedRectangle(cornerRadius: 8, style: .continuous))
        .overlay {
            RoundedRectangle(cornerRadius: 8, style: .continuous)
                .strokeBorder(tint.opacity(0.16), lineWidth: 1)
        }
    }
}
