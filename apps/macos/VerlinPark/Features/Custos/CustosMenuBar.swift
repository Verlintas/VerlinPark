import AppKit
import SwiftUI

/// Menu-bar presence for the singleton Custos window. It mirrors the state
/// symbol and offers only open/close; it is not an operational surface.
struct CustosMenuBarLabel: View {
    @Environment(CustosModel.self) private var model

    var body: some View {
        Image(systemName: model.menuBarSymbol)
            .accessibilityLabel(model.menuBarAccessibilityLabel)
            .task { model.start() }
    }
}

struct CustosMenuBarMenu: View {
    @Environment(CustosModel.self) private var model
    @Environment(CustosPresenceModel.self) private var presence
    @Environment(\.openWindow) private var openWindow
    @Environment(\.dismissWindow) private var dismissWindow

    var body: some View {
        Text("CUSTOS  /  \(L10n.t(model.stateWord))")
            .accessibilityLabel(L10n.t("CUSTOS status"))
            .accessibilityValue(L10n.t(model.stateWord))
        Text(L10n.t(model.protectionLabel))
        Divider()
        Text("PRESENCE  /  \(L10n.t(presence.stateWord))")
            .accessibilityLabel(L10n.t("Presence status"))
            .accessibilityValue(L10n.t(presence.stateWord))
        Text(L10n.t(presence.statusLine))
        if let error = presence.lastError, presence.state != .active {
            Text(error)
        }
        if presence.state != .active {
            Button("Enable Presence") {
                NSApp.activate(ignoringOtherApps: true)
                Task { await presence.enable() }
            }
        }
        if presence.state == .active || presence.state == .paused {
            Button("Pause 15 Minutes") {
                NSApp.activate(ignoringOtherApps: true)
                Task { await presence.pause(minutes: 15) }
            }
            Button("Pause 1 Hour") {
                NSApp.activate(ignoringOtherApps: true)
                Task { await presence.pause(minutes: 60) }
            }
        }
        if presence.state != .off {
            Button("Disable Presence") {
                NSApp.activate(ignoringOtherApps: true)
                Task { await presence.disable() }
            }
        }
        Button("Presence Setup…") {
            openWindow(id: "custos-presence")
            NSApp.activate()
        }
        Button("Enroll Face…") {
            NSApp.activate(ignoringOtherApps: true)
            Task { await presence.enroll() }
        }
        Button("Clear Enrolled Faces…") {
            NSApp.activate(ignoringOtherApps: true)
            Task { await presence.clearAuthorizedFaces() }
        }
        Button("Test Lock Screen") {
            NSApp.activate(ignoringOtherApps: true)
            Task { await presence.testLock() }
        }
        Divider()
        Button("Open CUSTOS") {
            openWindow(id: "custos")
            NSApp.activate()
        }
        Button("Close CUSTOS") {
            dismissWindow(id: "custos")
        }
    }
}

/// Adds a single Window-menu entry for the singleton Custos window.
struct CustosCommands: Commands {
    @Environment(\.openWindow) private var openWindow

    var body: some Commands {
        CommandGroup(after: .windowList) {
            Divider()
            Button("CUSTOS") {
                openWindow(id: "custos")
                NSApp.activate()
            }
            .keyboardShortcut("u", modifiers: [.command, .shift])
        }
    }
}
