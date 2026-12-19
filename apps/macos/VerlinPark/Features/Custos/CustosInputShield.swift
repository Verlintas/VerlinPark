import AppKit
import ApplicationServices
import CoreGraphics

/// While Presence is locked, swallow the *escape* inputs that would let someone
/// leave the covered app: app-switch chords, Mission Control / Space hotkeys,
/// force-quit, Spotlight, and the trackpad Space/full-screen swipe. Clicks,
/// ordinary typing, and the Touch ID sensor are left alone, so the Unlock
/// button and the embedded biometric view keep working.
///
/// The Space swipe is not a scroll event: it arrives at the session tap as the
/// private event types 29 (`kCGSEventGesture`) and 30 (`kCGSEventDockControl`)
/// with field 110 == 23 (DockSwipe). Those types must be in the tap mask or the
/// swipe is never seen, which is why a scroll-only tap fails to block it.
///
/// Swallowing events requires the Accessibility TCC grant. Without it the tap
/// cannot be created and this is a no-op; the overlay still covers the screen.
@MainActor
final class PresenceInputShield {
    private var tap: CFMachPort?
    private var runLoopSource: CFRunLoopSource?
    private var watchdog: Timer?
    private(set) var active = false
    private(set) var degraded = false

    private static let eventGesture: CGEventMask = .init(1) << 29
    private static let eventDockControl: CGEventMask = .init(1) << 30
    private static let fieldHIDEventType = CGEventField(rawValue: 110)!
    private static let fieldSwipePhase = CGEventField(rawValue: 132)!
    private static let dockSwipeHIDType: Int64 = 23
    private static let phaseEnded: Int64 = 4
    private static let phaseCancelled: Int64 = 8

    static var hasAccessibility: Bool {
        AXIsProcessTrusted()
    }

    static func requestAccessibility() {
        let options = ["AXTrustedCheckOptionPrompt": true] as CFDictionary
        _ = AXIsProcessTrustedWithOptions(options)
    }

    func start() {
        guard !active else { return }
        guard Self.hasAccessibility else {
            degraded = true
            return
        }
        let mask =
            Self.eventGesture
                | Self.eventDockControl
                | (CGEventMask(1) << CGEventType.keyDown.rawValue)
                | (CGEventMask(1) << CGEventType.scrollWheel.rawValue)
        let callback: CGEventTapCallBack = { _, type, event, _ in
            if type == .tapDisabledByTimeout || type == .tapDisabledByUserInput {
                return Unmanaged.passUnretained(event)
            }
            if PresenceInputShield.shouldSwallow(type: type, event: event) {
                return nil
            }
            return Unmanaged.passUnretained(event)
        }
        guard let tap = CGEvent.tapCreate(
            tap: .cgSessionEventTap,
            place: .headInsertEventTap,
            options: .defaultTap,
            eventsOfInterest: mask,
            callback: callback,
            userInfo: nil
        ) else {
            degraded = true
            return
        }
        self.tap = tap
        let source = CFMachPortCreateRunLoopSource(kCFAllocatorDefault, tap, 0)
        CFRunLoopAddSource(CFRunLoopGetMain(), source, .commonModes)
        CGEvent.tapEnable(tap: tap, enable: true)
        runLoopSource = source
        active = true
        degraded = false
        watchdog = Timer.scheduledTimer(withTimeInterval: 1.0, repeats: true) { [weak self] _ in
            Task { @MainActor in
                if let tap = self?.tap {
                    guard Self.hasAccessibility else {
                        self?.degraded = true
                        self?.stop()
                        return
                    }
                    if !CGEvent.tapIsEnabled(tap: tap) {
                        self?.degraded = true
                        self?.stop()
                    }
                }
            }
        }
    }

    func stop() {
        watchdog?.invalidate()
        watchdog = nil
        if let tap {
            CGEvent.tapEnable(tap: tap, enable: false)
        }
        if let runLoopSource {
            CFRunLoopRemoveSource(CFRunLoopGetMain(), runLoopSource, .commonModes)
        }
        tap = nil
        runLoopSource = nil
        active = false
        if !Self.hasAccessibility {
            degraded = true
        }
    }

    /// Virtual key codes we treat as "leave this app / this space".
    private enum Key {
        static let tab = 48
        static let grave = 50
        static let q = 12
        static let h = 4
        static let m = 46
        static let space = 49
        static let escape = 53
        static let f3 = 99
        static let left = 123
        static let right = 124
        static let down = 125
        static let up = 126
    }

    private static func shouldSwallow(type: CGEventType, event: CGEvent) -> Bool {
        switch type.rawValue {
        case 30:
            // DockSwipe: horizontal (Spaces), vertical (Mission Control/Exposé),
            // or pinch (Launchpad/Show Desktop). Pass the terminal phase through
            // so the Dock's gesture state does not get stuck.
            guard event.getIntegerValueField(fieldHIDEventType) == dockSwipeHIDType else {
                return false
            }
            let phase = event.getIntegerValueField(fieldSwipePhase)
            if phase == phaseEnded || phase == phaseCancelled {
                return false
            }
            return true
        case 29:
            // Companion gesture event for the same swipe.
            return true
        default:
            break
        }

        switch type {
        case .keyDown:
            let key = Int(event.getIntegerValueField(.keyboardEventKeycode))
            let flags = event.flags
            let command = flags.contains(.maskCommand)
            if command {
                switch key {
                case Key.tab, Key.grave, Key.q, Key.h, Key.space, Key.m:
                    return true
                default:
                    break
                }
                if key == Key.escape, flags.contains(.maskAlternate) {
                    return true
                }
            }
            if key == Key.f3 {
                return true
            }
            if flags.contains(.maskControl) {
                switch key {
                case Key.left, Key.right, Key.up, Key.down:
                    return true
                default:
                    break
                }
            }
            return false
        case .scrollWheel:
            // Two-finger horizontal scroll can also switch Space at edges.
            let continuous = event.getIntegerValueField(.scrollWheelEventIsContinuous) != 0
            guard continuous else { return false }
            let horizontal = event.getIntegerValueField(.scrollWheelEventPointDeltaAxis2)
            let vertical = event.getIntegerValueField(.scrollWheelEventPointDeltaAxis1)
            return horizontal != 0 && abs(horizontal) >= abs(vertical)
        default:
            return false
        }
    }
}
