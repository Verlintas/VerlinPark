import AppKit
import SwiftUI

/// Operator-facing setup and test surface for CUSTOS Presence. It is separate
/// from the sealed CUSTOS instrument and never grants privileged authority.
struct CustosPresenceSetupView: View {
    @Environment(CustosPresenceModel.self) private var presence

    var body: some View {
        ZStack {
            CustosTheme.void.ignoresSafeArea()
            CustosGridOverlay()
            VStack(alignment: .leading, spacing: 0) {
                header
                CustosRule()
                ScrollView {
                    VStack(alignment: .leading, spacing: 16) {
                        statusPanel
                        controls
                        privacyPanel
                    }
                    .padding(22)
                }
            }
            .padding(1)
        }
        .frame(minWidth: 560, minHeight: 620)
        .preferredColorScheme(.dark)
        .task { presence.refreshCameraAuthorization() }
    }

    private var header: some View {
        HStack(alignment: .firstTextBaseline) {
            VStack(alignment: .leading, spacing: 4) {
                Text("CUSTOS // PRESENCE")
                    .font(CustosTheme.mono(12, weight: .black))
                    .tracking(2.4)
                    .foregroundStyle(CustosTheme.ice)
                Text("LOCAL PRIVACY GUARD  /  NO CLOUD  /  NO FACE UNLOCK")
                    .font(CustosTheme.mono(7.5, weight: .medium))
                    .tracking(1.0)
                    .foregroundStyle(CustosTheme.textTertiary)
            }
            Spacer()
            Text(L10n.t(presence.stateWord))
                .font(CustosTheme.mono(10, weight: .bold))
                .tracking(1.2)
                .foregroundStyle(CustosTheme.presenceColor(presence.state))
                .accessibilityLabel(L10n.t("Presence state"))
                .accessibilityValue(L10n.t(presence.stateWord))
        }
        .padding(.horizontal, 22)
        .padding(.vertical, 16)
    }

    private var statusPanel: some View {
        VStack(alignment: .leading, spacing: 10) {
            section("STATUS", "RUNTIME")
            row("PROTECTION", presence.stateWord, tint: CustosTheme.presenceColor(presence.state))
            row("CAMERA", presence.cameraAuthorizationLabel, tint: cameraTint)
            row(
                "OWNER",
                presence.hasEnrollment
                    ? L10n.format("%lld ENROLLED", presence.authorizedFaceCount)
                    : L10n.t("NOT ENROLLED"),
                tint: presence.hasEnrollment ? CustosTheme.phosphor : CustosTheme.watch
            )
            row(
                "MODEL",
                presence.faceModelAvailable ? "EMBEDDING LOADED" : "MISSING",
                tint: presence.faceModelAvailable ? CustosTheme.phosphor : CustosTheme.hazard
            )
            row(
                "INPUT SHIELD",
                presence.accessibilityTrusted
                    ? (presence.inputShieldActive
                        ? "ACTIVE"
                        : (presence.inputShieldDegraded ? "DEGRADED" : "READY"))
                    : "ACCESSIBILITY REQUIRED",
                tint: presence.accessibilityTrusted && !presence.inputShieldDegraded
                    ? CustosTheme.phosphor
                    : CustosTheme.hazard
            )
            row(
                "FACES",
                "\(presence.liveFaceCount)",
                tint: presence.liveFaceCount > 0 ? CustosTheme.ice : CustosTheme.textSecondary
            )
            row(
                "UNKNOWN",
                "\(presence.liveUnknownCount)",
                tint: presence.liveUnknownCount > 0 ? CustosTheme.hazard : CustosTheme.phosphor
            )
            row(
                "MATCH",
                String(format: "%.2f", presence.liveClosestMatch),
                tint: presence.liveClosestMatch >= 0.38 ? CustosTheme.phosphor : CustosTheme.watch
            )
            Text(L10n.t(presence.statusLine))
                .font(CustosTheme.mono(8))
                .foregroundStyle(CustosTheme.textSecondary)
                .fixedSize(horizontal: false, vertical: true)
                .accessibilityLabel(L10n.t("Presence status"))
                .accessibilityValue(L10n.t(presence.statusLine))
            if let error = presence.lastError {
                Text(error)
                    .font(CustosTheme.mono(8))
                    .foregroundStyle(CustosTheme.hazard)
                    .fixedSize(horizontal: false, vertical: true)
                    .accessibilityLabel(L10n.t("Presence error"))
                    .accessibilityValue(error)
            }
        }
        .padding(16)
        .background(CustosTheme.panel)
        .overlay(Rectangle().strokeBorder(CustosTheme.rule, lineWidth: 1))
    }

    private var controls: some View {
        VStack(alignment: .leading, spacing: 10) {
            section("CONTROLS", "TOUCH ID / PASSWORD REQUIRED")
            HStack(spacing: 8) {
                actionButton("ENABLE", tint: CustosTheme.phosphor) {
                    Task { await presence.enable() }
                }
                actionButton("PAUSE 15M", tint: CustosTheme.watch) {
                    Task { await presence.pause(minutes: 15) }
                }
                actionButton("PAUSE 1H", tint: CustosTheme.watch) {
                    Task { await presence.pause(minutes: 60) }
                }
                actionButton("DISABLE", tint: CustosTheme.hazard) {
                    Task { await presence.disable() }
                }
            }
            HStack(spacing: 8) {
                actionButton("ENROLL FACE", tint: CustosTheme.ice) {
                    Task { await presence.enroll() }
                }
                actionButton("TEST LOCK SCREEN", tint: CustosTheme.iceDim) {
                    Task { await presence.testLock() }
                }
                actionButton("CAMERA SETTINGS", tint: CustosTheme.textSecondary) {
                    presence.openCameraSettings()
                }
                actionButton("CLEAR ENROLLED FACES", tint: CustosTheme.hazard) {
                    Task { await presence.clearAuthorizedFaces() }
                }
            }
            if !presence.accessibilityTrusted {
                actionButton("GRANT ACCESSIBILITY", tint: CustosTheme.hazard) {
                    presence.grantAccessibility()
                }
            }
            if presence.isEnrolling {
                HStack(spacing: 8) {
                    ProgressView().controlSize(.small)
                    Text("CAPTURING FACE SAMPLES…")
                        .font(CustosTheme.mono(8, weight: .semibold))
                        .foregroundStyle(CustosTheme.ice)
                }
            }
        }
        .padding(16)
        .background(CustosTheme.panel)
        .overlay(Rectangle().strokeBorder(CustosTheme.rule, lineWidth: 1))
    }

    private var privacyPanel: some View {
        VStack(alignment: .leading, spacing: 8) {
            section("BOUNDARIES", "PRIVACY GUARD, NOT A HARD LOCK")
            boundary("The lock covers the physical screen; running apps keep working.")
            boundary("No face unlock. Touch ID/password unlock only.")
            boundary(
                "Up to 10 enrolled faces are recognized. Any face matching none of them locks the screen; an enrolled face never covers for an unknown face."
            )
            boundary(
                "Matching uses a 0.38 cosine threshold against the best enrolled face. It is a starting value, not a calibrated accuracy guarantee."
            )
            boundary(
                "An unknown face must remain present for about one second; camera startup allows eight seconds, and a three-second frame gap degrades protection and publishes a locked state."
            )
            boundary(
                "While locked, app-switch/Mission Control hotkeys and horizontal swipes are swallowed (needs Accessibility)."
            )
            boundary("Clicks, typing, and Touch ID are not swallowed, so unlock still works.")
            boundary("Incident crop is 64×64 red/black, memory-only, deleted on unlock.")
            boundary("The Agent may continue only with window-scoped snapshots/input.")
            boundary("The helper can be killed and the camera covered; this is not a hardened boundary.")
        }
        .padding(16)
        .background(CustosTheme.panel)
        .overlay(Rectangle().strokeBorder(CustosTheme.rule, lineWidth: 1))
    }

    private var cameraTint: Color {
        switch presence.cameraAuthorization {
        case .authorized: CustosTheme.phosphor
        case .denied, .restricted: CustosTheme.hazard
        case .notDetermined: CustosTheme.watch
        @unknown default: CustosTheme.unknown
        }
    }

    private func section(_ title: String, _ detail: String) -> some View {
        HStack(alignment: .firstTextBaseline) {
            Text(L10n.t(title))
                .font(CustosTheme.mono(8, weight: .bold))
                .tracking(1.4)
                .foregroundStyle(CustosTheme.iceDim)
            Spacer()
            Text(L10n.t(detail))
                .font(CustosTheme.mono(7))
                .foregroundStyle(CustosTheme.textTertiary)
        }
    }

    private func row(_ label: String, _ value: String, tint: Color) -> some View {
        HStack {
            Text(L10n.t(label))
                .font(CustosTheme.mono(8, weight: .medium))
                .foregroundStyle(CustosTheme.textTertiary)
                .frame(width: 96, alignment: .leading)
            Text(L10n.t(value))
                .font(CustosTheme.mono(8, weight: .bold))
                .foregroundStyle(tint)
            Spacer()
        }
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(L10n.t(label))
        .accessibilityValue(L10n.t(value))
    }

    private func boundary(_ text: String) -> some View {
        HStack(alignment: .top, spacing: 6) {
            Text("//")
                .font(CustosTheme.mono(7, weight: .bold))
                .foregroundStyle(CustosTheme.hazard)
            Text(L10n.t(text))
                .font(CustosTheme.mono(8))
                .foregroundStyle(CustosTheme.textSecondary)
                .fixedSize(horizontal: false, vertical: true)
        }
    }

    private func actionButton(_ title: String, tint: Color, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            Text(L10n.t(title))
                .font(CustosTheme.mono(7.5, weight: .bold))
                .tracking(0.6)
                .foregroundStyle(tint)
                .padding(.horizontal, 9)
                .padding(.vertical, 7)
                .overlay(Rectangle().strokeBorder(tint.opacity(0.55), lineWidth: 1))
        }
        .buttonStyle(.plain)
        .accessibilityLabel(L10n.t(title).replacingOccurrences(of: "  ", with: " "))
    }
}
