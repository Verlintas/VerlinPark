// Testable, UI-free core for VerlinParkBrowserHelper.
//
// The daemon launches the helper as a separate tool target. Keeping protocol
// parsing, console buffering, JSON sanitization, and URL navigation policy in
// this Foundation-only file lets the unit-test bundle compile and exercise the
// same code without linking the executable or opening a WKWebView.

import Foundation

let protocolVersion = "1"
let maxConsoleEntries = 300
let maxConsoleEntryBytes = 4096
let maxSnapshotNodes = 1200
let maxSnapshotTextChars = 24000
let maxGenericTextChars = 16000

func canonicalPath(_ path: String) -> String {
    guard let resolved = realpath(path, nil) else { return path }
    defer { free(resolved) }
    return String(cString: resolved)
}

struct HelperError: Error {
    let code: String
    let message: String
}

extension HelperError {
    static func invalid(_ message: String) -> HelperError {
        HelperError(code: "INVALID_ARGUMENT", message: message)
    }

    static func denied(_ message: String) -> HelperError {
        HelperError(code: "URL_DENIED", message: message)
    }

    static func timeout(_ message: String) -> HelperError {
        HelperError(code: "TIMEOUT", message: message)
    }
}

final class ConsoleRing {
    struct Entry {
        let level: String
        let text: String
        let at: String
    }

    private var entries: [Entry] = []
    private var dropped = 0

    func append(level: String, text: String) {
        let text = String(text.prefix(maxConsoleEntryBytes))
        entries.append(
            Entry(
                level: String(level.prefix(20)),
                text: text,
                at: ISO8601DateFormatter().string(from: Date())
            )
        )
        while entries.count > maxConsoleEntries {
            entries.removeFirst()
            dropped += 1
        }
    }

    func snapshot(clear: Bool) -> [String: Any] {
        let payload: [String: Any] = [
            "entries": entries.map { ["level": $0.level, "text": $0.text, "at": $0.at] },
            "count": entries.count,
            "dropped": dropped,
        ]
        if clear {
            entries.removeAll()
            dropped = 0
        }
        return payload
    }
}

enum BrowserJSON {
    static func safe(_ value: Any) -> Any {
        switch value {
        case let value as [String: Any]:
            value.mapValues { safe($0) }
        case let value as [Any]:
            value.map { safe($0) }
        case let value as NSNumber:
            if value.doubleValue.isFinite {
                value
            } else {
                String(describing: value)
            }
        case let value as String:
            String(value.prefix(maxGenericTextChars))
        case is NSNull:
            NSNull()
        default:
            String(describing: value)
        }
    }
}

enum BrowserURLPolicy {
    static func validate(raw: String, worktree: URL?) throws -> URL {
        let raw = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !raw.isEmpty, let url = URL(string: raw) else {
            throw HelperError.denied("invalid URL")
        }
        if url.absoluteString == "about:blank" {
            return url
        }
        if let scheme = url.scheme?.lowercased(), scheme == "http" || scheme == "https" {
            guard url.user == nil, url.password == nil else {
                throw HelperError.denied("URL credentials are not allowed")
            }
            guard let host = url.host?.lowercased().trimmingCharacters(in: CharacterSet(charactersIn: "[]")),
                  ["localhost", "127.0.0.1", "::1"].contains(host)
            else {
                throw HelperError.denied("only localhost HTTP(S) URLs are allowed")
            }
            return url
        }
        if url.isFileURL {
            guard let worktree else {
                throw HelperError.denied("file URLs are not allowed without a worktree")
            }
            let standardized = URL(fileURLWithPath: canonicalPath(url.path))
            let root = URL(fileURLWithPath: canonicalPath(worktree.path))
            guard standardized.path == root.path || standardized.path.hasPrefix(root.path + "/") else {
                throw HelperError.denied("file URL leaves the worktree")
            }
            if standardized.pathComponents.contains(where: {
                $0.caseInsensitiveCompare(".git") == .orderedSame
            }) {
                throw HelperError.denied("file URL points into Git metadata")
            }
            var isDirectory: ObjCBool = false
            guard FileManager.default.fileExists(atPath: standardized.path, isDirectory: &isDirectory),
                  !isDirectory.boolValue
            else {
                throw HelperError.denied("file URL is not a regular file")
            }
            return URL(fileURLWithPath: standardized.path)
        }
        throw HelperError.denied("unsupported URL scheme")
    }
}

struct BrowserRequest {
    let id: String
    let action: String
    let params: [String: Any]
}

enum BrowserProtocol {
    static func decode(_ line: Data) -> (id: String, result: Result<BrowserRequest, HelperError>) {
        guard let object = try? JSONSerialization.jsonObject(with: line) as? [String: Any] else {
            return (
                "?",
                .failure(
                    HelperError(code: "PROTOCOL_ERROR", message: "request is not a JSON object")
                )
            )
        }
        let id = object["id"] as? String ?? "?"
        guard let action = object["action"] as? String else {
            return (id, .failure(HelperError.invalid("action is required")))
        }
        let params = object["params"] as? [String: Any] ?? [:]
        return (
            id,
            .success(BrowserRequest(id: id, action: action, params: params))
        )
    }
}
