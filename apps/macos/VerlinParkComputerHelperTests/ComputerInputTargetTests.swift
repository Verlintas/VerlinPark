import CoreGraphics
import Foundation
import XCTest

/// CS-4: keyboard/scroll input parses and validates an explicit target so the
/// helper can raise/verify the intended window instead of posting to whichever
/// application is focused.
final class ComputerInputTargetTests: XCTestCase {
    func testKeySpecParseRequiresTargetAndParsesTargetFields() throws {
        XCTAssertThrowsError(try KeySpec.parse(["key": "a"]))
        let spec = try KeySpec.parse([
            "key": "a",
            "modifiers": ["cmd"],
            "bundle_id": "com.example.App",
            "pid": 123,
            "window_id": 456,
            "window_title": "Editor",
        ])
        XCTAssertEqual(spec.key, "a")
        XCTAssertEqual(spec.target.bundleID, "com.example.App")
        XCTAssertEqual(spec.target.pid, 123)
        XCTAssertEqual(spec.target.windowID, 456)
        XCTAssertEqual(spec.target.windowTitle, "Editor")
        XCTAssertEqual(spec.target.isSpecified, true)
    }

    func testKeySpecParseRejectsInvalidTargetValues() {
        XCTAssertThrowsError(try KeySpec.parse(["key": "a", "window_id": 0]))
        XCTAssertThrowsError(try KeySpec.parse(["key": "a", "pid": 0]))
        XCTAssertThrowsError(try KeySpec.parse(["key": "a", "bundle_id": "   "]))
    }

    func testTypeAndScrollRejectMissingTargetWhenNoRef() throws {
        XCTAssertThrowsError(try TypeSpec.parse(["text": "hi"]))
        XCTAssertThrowsError(try ScrollSpec.parse(["dy": 3]))
        let typed = try TypeSpec.parse(["text": "hi", "window_id": 5])
        XCTAssertEqual(typed.target.windowID, 5)
        let scrolled = try ScrollSpec.parse(["dy": 3, "pid": 77])
        XCTAssertEqual(scrolled.target.pid, 77)
    }

    func testTargetValidationAcceptsMatchingFrontmostTarget() throws {
        let target = InputTarget(
            bundleID: "com.example.App",
            pid: 10,
            windowID: 7,
            windowTitle: "Doc"
        )
        XCTAssertNoThrow(try target.validateBound(
            resolvedBundleID: "com.example.App",
            resolvedPID: 10,
            frontmostPID: 10,
            frontmostBundleID: "com.example.App",
            focusedWindowID: 7,
            resolvedWindowID: 7
        ))
    }

    func testTargetValidationRejectsMismatchedWindowBundleAndPid() {
        let target = InputTarget(bundleID: "com.example.App", pid: 10, windowID: 7)
        XCTAssertThrowsError(try target.validateBound(
            resolvedBundleID: "com.example.App",
            resolvedPID: 11,
            frontmostPID: 11,
            frontmostBundleID: "com.example.App",
            focusedWindowID: 7,
            resolvedWindowID: 7
        ))
        XCTAssertThrowsError(try target.validateBound(
            resolvedBundleID: "com.other.App",
            resolvedPID: 10,
            frontmostPID: 10,
            frontmostBundleID: "com.other.App",
            focusedWindowID: 7,
            resolvedWindowID: 7
        ))
        XCTAssertThrowsError(try target.validateBound(
            resolvedBundleID: "com.example.App",
            resolvedPID: 10,
            frontmostPID: 10,
            frontmostBundleID: "com.example.App",
            focusedWindowID: 8,
            resolvedWindowID: 7
        ))
        XCTAssertThrowsError(try target.validateBound(
            resolvedBundleID: "com.example.App",
            resolvedPID: 10,
            frontmostPID: 10,
            frontmostBundleID: "com.example.App",
            focusedWindowID: nil,
            resolvedWindowID: 8
        ))
    }

    func testTargetValidationRejectsUnfocusedOrUnknownTarget() {
        let benignWindow = InputTarget(windowID: 7)
        XCTAssertThrowsError(try benignWindow.validateBound(
            resolvedBundleID: "com.benign.App",
            resolvedPID: 10,
            frontmostPID: 99,
            frontmostBundleID: "com.sensitive.PasswordManager",
            focusedWindowID: nil,
            resolvedWindowID: 7
        ))
        XCTAssertThrowsError(try InputTarget().validateBound(
            resolvedBundleID: nil,
            resolvedPID: nil,
            frontmostPID: 10,
            frontmostBundleID: nil,
            focusedWindowID: nil,
            resolvedWindowID: nil
        ))
    }
}
