import Foundation
import XCTest

final class BrowserHelperCoreTests: XCTestCase {
    private var temporaryDirectory: URL!

    override func setUpWithError() throws {
        temporaryDirectory = FileManager.default.temporaryDirectory
            .appendingPathComponent("browser-helper-tests-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(
            at: temporaryDirectory,
            withIntermediateDirectories: true
        )
    }

    override func tearDownWithError() throws {
        if let temporaryDirectory {
            try? FileManager.default.removeItem(at: temporaryDirectory)
        }
    }

    // MARK: - URL navigation policy

    func testURLPolicyAllowsLocalhostAndAboutBlank() throws {
        let worktree = temporaryDirectory.appendingPathComponent("worktree", isDirectory: true)
        let blank = try BrowserURLPolicy.validate(raw: "about:blank", worktree: worktree)
        XCTAssertEqual(blank.absoluteString, "about:blank")
        for raw in [
            "http://localhost:3000/path",
            "http://127.0.0.1:8080/",
            "https://127.0.0.1/secure",
            "http://[::1]:5173/",
        ] {
            XCTAssertNoThrow(try BrowserURLPolicy.validate(raw: raw, worktree: worktree), raw)
        }
    }

    func testURLPolicyDeniesRemoteCredentialsAndUnsupportedSchemes() {
        let worktree = temporaryDirectory
        let denied = [
            "https://example.com/",
            "http://localhost.evil.test/",
            "http://user:pass@localhost:3000/",
            "http://user@127.0.0.1/",
            "javascript:alert(1)",
            "data:text/html,hi",
            "ftp://localhost/file",
            "",
            "   ",
        ]
        for raw in denied {
            XCTAssertThrowsError(
                try BrowserURLPolicy.validate(raw: raw, worktree: worktree),
                "expected denial for \(raw)"
            ) { error in
                XCTAssertEqual((error as? HelperError)?.code, "URL_DENIED", raw)
            }
        }
    }

    func testURLPolicyConfinesFileURLsToWorktreeFiles() throws {
        let worktree = temporaryDirectory.appendingPathComponent("worktree", isDirectory: true)
        let file = worktree.appendingPathComponent("index.html")
        let nestedDirectory = worktree.appendingPathComponent("nested", isDirectory: true)
        let nestedFile = nestedDirectory.appendingPathComponent("app.js")
        let gitDirectory = worktree.appendingPathComponent(".git", isDirectory: true)
        let gitConfig = gitDirectory.appendingPathComponent("config")
        try FileManager.default.createDirectory(at: nestedDirectory, withIntermediateDirectories: true)
        try FileManager.default.createDirectory(at: gitDirectory, withIntermediateDirectories: true)
        try Data("<html></html>".utf8).write(to: file)
        try Data("console.log(1)".utf8).write(to: nestedFile)
        try Data("[core]".utf8).write(to: gitConfig)

        let allowed = try BrowserURLPolicy.validate(raw: file.absoluteString, worktree: worktree)
        XCTAssertEqual(allowed.path, canonicalPath(file.path))
        XCTAssertNoThrow(
            try BrowserURLPolicy.validate(raw: nestedFile.absoluteString, worktree: worktree)
        )

        XCTAssertThrowsError(
            try BrowserURLPolicy.validate(raw: file.absoluteString, worktree: nil)
        )
        XCTAssertThrowsError(
            try BrowserURLPolicy.validate(raw: gitConfig.absoluteString, worktree: worktree)
        )
        XCTAssertThrowsError(
            try BrowserURLPolicy.validate(raw: nestedDirectory.absoluteString, worktree: worktree)
        )
        XCTAssertThrowsError(
            try BrowserURLPolicy.validate(
                raw: worktree.appendingPathComponent("missing.html").absoluteString,
                worktree: worktree
            )
        )

        let outside = temporaryDirectory.appendingPathComponent("outside.html")
        try Data("outside".utf8).write(to: outside)
        let parentEscape = "\(worktree.absoluteString)/../outside.html"
        XCTAssertThrowsError(
            try BrowserURLPolicy.validate(raw: parentEscape, worktree: worktree)
        )

        let link = worktree.appendingPathComponent("escape.html")
        try FileManager.default.createSymbolicLink(at: link, withDestinationURL: outside)
        XCTAssertThrowsError(
            try BrowserURLPolicy.validate(raw: link.absoluteString, worktree: worktree)
        )
    }

    // MARK: - Console ring

    func testConsoleRingBoundsEntriesAndTracksDrops() {
        let ring = ConsoleRing()
        let longLevel = String(repeating: "l", count: 30)
        let longText = String(repeating: "x", count: maxConsoleEntryBytes + 50)
        for index in 0 ..< (maxConsoleEntries + 5) {
            ring.append(level: index == maxConsoleEntries + 4 ? longLevel : "log", text: "entry-\(index)")
        }
        ring.append(level: longLevel, text: longText)

        var snapshot = ring.snapshot(clear: false)
        XCTAssertEqual(snapshot["count"] as? Int, maxConsoleEntries)
        XCTAssertEqual(snapshot["dropped"] as? Int, 6)
        let entries = snapshot["entries"] as? [[String: Any]] ?? []
        XCTAssertEqual(entries.count, maxConsoleEntries)
        let first = entries.first
        XCTAssertEqual(first?["text"] as? String, "entry-6")
        let last = entries.last
        XCTAssertEqual(last?["level"] as? String, String(repeating: "l", count: 20))
        XCTAssertEqual(
            (last?["text"] as? String)?.count,
            maxConsoleEntryBytes
        )
        XCTAssertNotNil(last?["at"] as? String)

        snapshot = ring.snapshot(clear: true)
        XCTAssertEqual(snapshot["count"] as? Int, maxConsoleEntries)
        let cleared = ring.snapshot(clear: false)
        XCTAssertEqual(cleared["count"] as? Int, 0)
        XCTAssertEqual(cleared["dropped"] as? Int, 0)
        XCTAssertEqual((cleared["entries"] as? [[String: Any]])?.count, 0)
    }

    // MARK: - JSON sanitization

    func testJSONSafePreservesFiniteValuesAndBoundsStrings() {
        let long = String(repeating: "a", count: maxGenericTextChars + 100)
        let safe = BrowserJSON.safe([
            "finite": NSNumber(value: 1.5),
            "infinite": NSNumber(value: Double.infinity),
            "null": NSNull(),
            "long": long,
            "nested": [["child": long]],
        ]) as? [String: Any]
        XCTAssertEqual((safe?["finite"] as? NSNumber)?.doubleValue, 1.5)
        XCTAssertTrue(safe?["infinite"] is String)
        XCTAssertTrue(safe?["null"] is NSNull)
        XCTAssertEqual((safe?["long"] as? String)?.count, maxGenericTextChars)
        let nested = safe?["nested"] as? [[String: Any]]
        XCTAssertEqual((nested?.first?["child"] as? String)?.count, maxGenericTextChars)
    }

    // MARK: - Protocol decoding

    func testProtocolDecodeRejectsMalformedPayloads() {
        let malformed = BrowserProtocol.decode(Data("not json".utf8))
        XCTAssertEqual(malformed.id, "?")
        guard case let .failure(error) = malformed.result else {
            return XCTFail("expected failure")
        }
        XCTAssertEqual(error.code, "PROTOCOL_ERROR")

        let nonObject = BrowserProtocol.decode(Data("[]".utf8))
        XCTAssertEqual(nonObject.id, "?")
        guard case let .failure(error) = nonObject.result else {
            return XCTFail("expected failure")
        }
        XCTAssertEqual(error.code, "PROTOCOL_ERROR")

        let missingAction = BrowserProtocol.decode(
            Data(#"{"id":"abc","params":{"x":1}}"#.utf8)
        )
        XCTAssertEqual(missingAction.id, "abc")
        guard case let .failure(error) = missingAction.result else {
            return XCTFail("expected failure")
        }
        XCTAssertEqual(error.code, "INVALID_ARGUMENT")
    }

    func testProtocolDecodeParsesActionAndDefaultsParams() {
        let decoded = BrowserProtocol.decode(
            Data(#"{"id":"req-1","action":"snapshot"}"#.utf8)
        )
        XCTAssertEqual(decoded.id, "req-1")
        guard case let .success(request) = decoded.result else {
            return XCTFail("expected success")
        }
        XCTAssertEqual(request.id, "req-1")
        XCTAssertEqual(request.action, "snapshot")
        XCTAssertTrue(request.params.isEmpty)

        let withoutID = BrowserProtocol.decode(
            Data(#"{"action":"console","params":{"clear":true}}"#.utf8)
        )
        XCTAssertEqual(withoutID.id, "?")
        guard case let .success(request) = withoutID.result else {
            return XCTFail("expected success")
        }
        XCTAssertEqual(request.action, "console")
        XCTAssertEqual(request.params["clear"] as? Bool, true)
    }

    func testHelperErrorFactoriesUseStableCodes() {
        XCTAssertEqual(HelperError.invalid("x").code, "INVALID_ARGUMENT")
        XCTAssertEqual(HelperError.denied("x").code, "URL_DENIED")
        XCTAssertEqual(HelperError.timeout("x").code, "TIMEOUT")
    }

    func testRefActionRejectsMissingAndStaleSnapshotGeneration() {
        XCTAssertThrowsError(
            try validateSnapshotGeneration(action: "click", params: [:], currentGeneration: 3)
        ) { error in
            XCTAssertEqual((error as? HelperError)?.code, "INVALID_ARGUMENT")
        }
        XCTAssertThrowsError(
            try validateSnapshotGeneration(
                action: "click",
                params: ["snapshot_generation": 2],
                currentGeneration: 3
            )
        ) { error in
            XCTAssertEqual((error as? HelperError)?.code, "STALE_REF")
        }
    }

    func testRefActionAcceptsMatchingSnapshotGeneration() throws {
        XCTAssertNoThrow(
            try validateSnapshotGeneration(
                action: "type",
                params: ["snapshot_generation": 4],
                currentGeneration: 4
            )
        )
        XCTAssertNoThrow(
            try validateSnapshotGeneration(action: "snapshot", params: [:], currentGeneration: 4)
        )
    }
}
