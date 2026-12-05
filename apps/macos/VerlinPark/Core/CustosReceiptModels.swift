import Foundation

// MARK: - Receipt mirror status

/// Daemon-reported state of the local CUSTOS receipt mirror. Every field is
/// decoded defensively: an older daemon may omit newer counters, and the card
/// must never invent validity from missing data.
struct CustosReceiptMirrorStatusView: Codable, Sendable, Equatable {
    let mirrorPresent: Bool
    let mirrorValid: Bool
    let manifestStale: Bool
    let records: Int
    let tombstones: Int
    let headHash: String?
    let dbReceipts: Int
    let dbTombstones: Int
    let pendingTombstones: Int
    let drift: Int
    let issues: [String]

    enum CodingKeys: String, CodingKey {
        case mirrorPresent = "mirror_present"
        case mirrorValid = "mirror_valid"
        case manifestStale = "manifest_stale"
        case records
        case tombstones
        case headHash = "head_hash"
        case dbReceipts = "db_receipts"
        case dbTombstones = "db_tombstones"
        case pendingTombstones = "pending_tombstones"
        case drift
        case issues
    }

    init(
        mirrorPresent: Bool = false,
        mirrorValid: Bool = false,
        manifestStale: Bool = false,
        records: Int = 0,
        tombstones: Int = 0,
        headHash: String? = nil,
        dbReceipts: Int = 0,
        dbTombstones: Int = 0,
        pendingTombstones: Int = 0,
        drift: Int = 0,
        issues: [String] = []
    ) {
        self.mirrorPresent = mirrorPresent
        self.mirrorValid = mirrorValid
        self.manifestStale = manifestStale
        self.records = records
        self.tombstones = tombstones
        self.headHash = headHash
        self.dbReceipts = dbReceipts
        self.dbTombstones = dbTombstones
        self.pendingTombstones = pendingTombstones
        self.drift = drift
        self.issues = issues
    }

    init(from decoder: any Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        mirrorPresent = try container.decodeIfPresent(Bool.self, forKey: .mirrorPresent) ?? false
        mirrorValid = try container.decodeIfPresent(Bool.self, forKey: .mirrorValid) ?? false
        manifestStale = try container.decodeIfPresent(Bool.self, forKey: .manifestStale) ?? false
        records = try container.decodeIfPresent(Int.self, forKey: .records) ?? 0
        tombstones = try container.decodeIfPresent(Int.self, forKey: .tombstones) ?? 0
        headHash = try container.decodeIfPresent(String.self, forKey: .headHash)
        dbReceipts = try container.decodeIfPresent(Int.self, forKey: .dbReceipts) ?? 0
        dbTombstones = try container.decodeIfPresent(Int.self, forKey: .dbTombstones) ?? 0
        pendingTombstones = try container.decodeIfPresent(Int.self, forKey: .pendingTombstones) ?? 0
        drift = try container.decodeIfPresent(Int.self, forKey: .drift) ?? 0
        issues = try container.decodeIfPresent([String].self, forKey: .issues) ?? []
    }

    /// "Not present" is a distinct state from "invalid"; neither is healthy.
    var stateLabel: String {
        if !mirrorPresent {
            return "Not present"
        }
        return mirrorValid ? "Valid" : "Invalid"
    }

    var manifestLabel: String {
        guard mirrorPresent else { return "--" }
        return manifestStale ? "Stale" : "Current"
    }

    var headLabel: String {
        guard let raw = headHash?.trimmingCharacters(in: .whitespacesAndNewlines),
              !raw.isEmpty
        else {
            return "--"
        }
        guard raw.count > 18 else { return raw }
        return String(raw.prefix(10)) + "…" + String(raw.suffix(6))
    }

    /// A bounded plain-language state line. It describes the daemon report and
    /// never upgrades an absent/invalid mirror into verified evidence.
    var stateDetail: String {
        if !mirrorPresent {
            return "No receipt mirror was reported. SQLite may still contain receipts, "
                + "but the mirror is not present and this card claims no mirror validity."
        }
        if !mirrorValid {
            return "The daemon reports the mirror as invalid. Treat receipt evidence as unverified; "
                + "run `vp custos-receipts-verify` for a non-zero exit check."
        }
        if drift > 0 || pendingTombstones > 0 || manifestStale || !issues.isEmpty {
            return "The daemon reports the hash chain valid, with drift, pending tombstones, "
                + "or mirror issues noted below. Reconciliation is explicit and is not performed here."
        }
        return "The daemon reports the local hash chain valid. The chain is local and unsigned; "
            + "SQLite remains authoritative and the mirror is not a second authorization source."
    }

    var issueCountLabel: String {
        issues.isEmpty ? "0" : "\(issues.count)"
    }
}

// MARK: - Action receipts

/// One bounded CUSTOS action receipt. Only the fields needed by the read-only
/// card are decoded; every field tolerates absence so an older daemon does not
/// break the whole list.
struct CustosActionReceiptView: Codable, Sendable, Equatable, Identifiable {
    let schema: String
    let actionID: String
    let intentID: String
    let targetHash: String
    let sessionID: String
    let targetKind: String?
    let targetRef: String?
    let leaseID: String
    let generation: Int
    let status: String
    let replayed: Bool
    let appliedAtUnix: Int
    let failedAtUnix: Int?
    let postcondition: String?

    enum CodingKeys: String, CodingKey {
        case schema
        case actionID = "action_id"
        case intentID = "intent_id"
        case targetHash = "target_hash"
        case sessionID = "session_id"
        case targetKind = "target_kind"
        case targetRef = "target_ref"
        case leaseID = "lease_id"
        case generation
        case status
        case replayed
        case appliedAtUnix = "applied_at_unix"
        case failedAtUnix = "failed_at_unix"
        case postcondition
    }

    init(
        schema: String = "",
        actionID: String = "",
        intentID: String = "",
        targetHash: String = "",
        sessionID: String = "",
        targetKind: String? = nil,
        targetRef: String? = nil,
        leaseID: String = "",
        generation: Int = 0,
        status: String = "",
        replayed: Bool = false,
        appliedAtUnix: Int = 0,
        failedAtUnix: Int? = nil,
        postcondition: String? = nil
    ) {
        self.schema = schema
        self.actionID = actionID
        self.intentID = intentID
        self.targetHash = targetHash
        self.sessionID = sessionID
        self.targetKind = targetKind
        self.targetRef = targetRef
        self.leaseID = leaseID
        self.generation = generation
        self.status = status
        self.replayed = replayed
        self.appliedAtUnix = appliedAtUnix
        self.failedAtUnix = failedAtUnix
        self.postcondition = postcondition
    }

    init(from decoder: any Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        schema = try container.decodeIfPresent(String.self, forKey: .schema) ?? ""
        actionID = try container.decodeIfPresent(String.self, forKey: .actionID) ?? ""
        intentID = try container.decodeIfPresent(String.self, forKey: .intentID) ?? ""
        targetHash = try container.decodeIfPresent(String.self, forKey: .targetHash) ?? ""
        sessionID = try container.decodeIfPresent(String.self, forKey: .sessionID) ?? ""
        targetKind = try container.decodeIfPresent(String.self, forKey: .targetKind)
        targetRef = try container.decodeIfPresent(String.self, forKey: .targetRef)
        leaseID = try container.decodeIfPresent(String.self, forKey: .leaseID) ?? ""
        generation = try container.decodeIfPresent(Int.self, forKey: .generation) ?? 0
        status = try container.decodeIfPresent(String.self, forKey: .status) ?? "unknown"
        replayed = try container.decodeIfPresent(Bool.self, forKey: .replayed) ?? false
        appliedAtUnix = try container.decodeIfPresent(Int.self, forKey: .appliedAtUnix) ?? 0
        failedAtUnix = try container.decodeIfPresent(Int.self, forKey: .failedAtUnix)
        postcondition = try container.decodeIfPresent(String.self, forKey: .postcondition)
    }

    /// Intent id is the receipt primary key; the fallback only keeps SwiftUI
    /// identity stable if a legacy row omitted it.
    var id: String {
        if !intentID.isEmpty {
            return intentID
        }
        return "\(actionID)-\(appliedAtUnix)-\(generation)"
    }

    var actionLabel: String {
        let trimmed = actionID.trimmingCharacters(in: .whitespacesAndNewlines)
        return trimmed.isEmpty ? "UNKNOWN" : trimmed
    }

    var statusLabel: String {
        switch status.trimmingCharacters(in: .whitespacesAndNewlines).lowercased() {
        case "requested":
            "Requested"
        case "applied":
            "Applied"
        case "postcondition_failed":
            "Postcondition failed"
        case "":
            "Unknown"
        default:
            Self.humanized(status)
        }
    }

    var statusIsApplied: Bool {
        status.lowercased() == "applied"
    }

    var statusIsRequested: Bool {
        status.lowercased() == "requested"
    }

    var statusIsFailure: Bool {
        status.lowercased() == "postcondition_failed"
    }

    /// Bounded target label: `kind · ref`, otherwise the lease or session id.
    var targetLabel: String {
        let kind = targetKind?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        let ref = targetRef?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        if !kind.isEmpty, !ref.isEmpty {
            return "\(kind) · \(ref)"
        }
        if !ref.isEmpty {
            return ref
        }
        if !kind.isEmpty {
            return kind
        }
        if !leaseID.isEmpty {
            return "lease \(leaseID)"
        }
        if !sessionID.isEmpty {
            return "session \(sessionID)"
        }
        return "--"
    }

    var sessionLabel: String {
        let trimmed = sessionID.trimmingCharacters(in: .whitespacesAndNewlines)
        return trimmed.isEmpty ? "--" : trimmed
    }

    var intentLabel: String {
        let trimmed = intentID.trimmingCharacters(in: .whitespacesAndNewlines)
        return trimmed.isEmpty ? "unknown" : trimmed
    }

    var targetKindLabel: String {
        let trimmed = targetKind?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        return trimmed.isEmpty ? "--" : trimmed
    }

    var targetRefLabel: String {
        let trimmed = targetRef?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        return trimmed.isEmpty ? "--" : trimmed
    }

    var targetHashLabel: String {
        let trimmed = targetHash.trimmingCharacters(in: .whitespacesAndNewlines)
        return trimmed.isEmpty ? "--" : trimmed
    }

    var replayLabel: String {
        replayed ? "Replayed" : "No"
    }

    /// Raw Unix seconds, shown next to the formatted time so operators can
    /// compare receipts without losing the wire value. Zero means unrecorded.
    var appliedAtUnixLabel: String {
        appliedAtUnix > 0 ? "\(appliedAtUnix)" : "--"
    }

    var failedAtUnixLabel: String {
        guard let failedAtUnix, failedAtUnix > 0 else { return "--" }
        return "\(failedAtUnix)"
    }

    var appliedAtLabel: String {
        Self.timestamp(appliedAtUnix)
    }

    var failedAtLabel: String? {
        failedAtUnix.map(Self.timestamp)
    }

    var postconditionLabel: String? {
        guard let raw = postcondition?.trimmingCharacters(in: .whitespacesAndNewlines),
              !raw.isEmpty
        else {
            return nil
        }
        return raw
    }

    private static func timestamp(_ value: Int) -> String {
        guard value > 0 else { return "--" }
        return Date(timeIntervalSince1970: TimeInterval(value))
            .formatted(date: .abbreviated, time: .shortened)
    }

    private static func humanized(_ raw: String) -> String {
        let words = raw
            .trimmingCharacters(in: .whitespacesAndNewlines)
            .replacingOccurrences(of: "_", with: " ")
            .split(separator: " ")
            .map { word in
                word.prefix(1).uppercased() + word.dropFirst().lowercased()
            }
        return words.isEmpty ? "Unknown" : words.joined(separator: " ")
    }
}

struct CustosReceiptListResultView: Codable, Sendable, Equatable {
    let receipts: [CustosActionReceiptView]

    init(receipts: [CustosActionReceiptView] = []) {
        self.receipts = receipts
    }

    init(from decoder: any Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        receipts = try container.decodeIfPresent([CustosActionReceiptView].self, forKey: .receipts) ?? []
    }

    enum CodingKeys: String, CodingKey {
        case receipts
    }
}

// MARK: - Imported evidence bundles

/// One imported CUSTOS receipt bundle. Imported bundles are isolated archive
/// evidence: they are hash-verified when imported, but they are not the live
/// receipt ledger and are never consulted for action idempotency. Every field
/// tolerates absence so a daemon that predates imported evidence still decodes.
struct CustosImportedReceiptBundleView: Codable, Sendable, Equatable, Identifiable {
    let bundleSHA256: String
    let importedAt: String
    let exportedAtUnix: Int
    let receipts: Int
    let tombstones: Int

    enum CodingKeys: String, CodingKey {
        case bundleSHA256 = "bundle_sha256"
        case importedAt = "imported_at"
        case exportedAtUnix = "exported_at_unix"
        case receipts
        case tombstones
    }

    init(
        bundleSHA256: String = "",
        importedAt: String = "",
        exportedAtUnix: Int = 0,
        receipts: Int = 0,
        tombstones: Int = 0
    ) {
        self.bundleSHA256 = bundleSHA256
        self.importedAt = importedAt
        self.exportedAtUnix = exportedAtUnix
        self.receipts = receipts
        self.tombstones = tombstones
    }

    init(from decoder: any Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        bundleSHA256 = try container.decodeIfPresent(String.self, forKey: .bundleSHA256) ?? ""
        importedAt = try container.decodeIfPresent(String.self, forKey: .importedAt) ?? ""
        exportedAtUnix = try container.decodeIfPresent(Int.self, forKey: .exportedAtUnix) ?? 0
        receipts = try max(0, container.decodeIfPresent(Int.self, forKey: .receipts) ?? 0)
        tombstones = try max(0, container.decodeIfPresent(Int.self, forKey: .tombstones) ?? 0)
    }

    /// SQLite keys imported bundles by SHA-256. The composite fallback keeps
    /// SwiftUI identity stable for a defensive row that omitted the hash.
    var id: String {
        "\(bundleSHA256)#\(importedAt)#\(exportedAtUnix)"
    }

    /// Bounded SHA-256 label. The full value stays available to accessibility
    /// and help text; the row shows only the shortened form.
    var shortHashLabel: String {
        let trimmed = bundleSHA256.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return "--" }
        guard trimmed.count > 18 else { return trimmed }
        return String(trimmed.prefix(10)) + "…" + String(trimmed.suffix(6))
    }

    var bundleHashLabel: String {
        let trimmed = bundleSHA256.trimmingCharacters(in: .whitespacesAndNewlines)
        return trimmed.isEmpty ? "--" : trimmed
    }

    var importedAtLabel: String {
        CustosTimestamp.display(importedAt)
    }

    /// Raw Unix seconds are shown next to the formatted exported time so an
    /// operator can compare bundles without losing the wire value.
    var exportedAtUnixLabel: String {
        exportedAtUnix > 0 ? "\(exportedAtUnix)" : "--"
    }

    var exportedAtLabel: String {
        Self.timestamp(exportedAtUnix)
    }

    var receiptsLabel: String {
        "\(receipts)"
    }

    var tombstonesLabel: String {
        "\(tombstones)"
    }

    /// Sort imported bundles newest first without trusting daemon order. A
    /// parsed RFC 3339 timestamp wins; unparsable rows sort after parsed ones
    /// and fall back to the raw string, then hash and counts, for determinism.
    static func sortedNewestFirst(
        _ bundles: [CustosImportedReceiptBundleView],
        limit: Int
    ) -> [CustosImportedReceiptBundleView] {
        let bounded = max(0, limit)
        guard bounded > 0 else { return [] }
        let sorted = bundles.sorted { lhs, rhs in
            switch (lhs.importedDate, rhs.importedDate) {
            case let (left?, right?) where left != right:
                return left > right
            case (.some, .none):
                return true
            case (.none, .some):
                return false
            default:
                break
            }
            if lhs.importedAt != rhs.importedAt {
                return lhs.importedAt > rhs.importedAt
            }
            if lhs.bundleSHA256 != rhs.bundleSHA256 {
                return lhs.bundleSHA256 > rhs.bundleSHA256
            }
            if lhs.exportedAtUnix != rhs.exportedAtUnix {
                return lhs.exportedAtUnix > rhs.exportedAtUnix
            }
            if lhs.receipts != rhs.receipts {
                return lhs.receipts > rhs.receipts
            }
            return lhs.tombstones > rhs.tombstones
        }
        return Array(sorted.prefix(bounded))
    }

    private var importedDate: Date? {
        let raw = importedAt.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !raw.isEmpty else { return nil }
        let formatter = ISO8601DateFormatter()
        formatter.formatOptions = [.withInternetDateTime, .withFractionalSeconds]
        if let date = formatter.date(from: raw) {
            return date
        }
        formatter.formatOptions = [.withInternetDateTime]
        return formatter.date(from: raw)
    }

    private static func timestamp(_ value: Int) -> String {
        guard value > 0 else { return "--" }
        return Date(timeIntervalSince1970: TimeInterval(value))
            .formatted(date: .abbreviated, time: .shortened)
    }
}

struct CustosImportedReceiptBundleListResultView: Codable, Sendable, Equatable {
    let bundles: [CustosImportedReceiptBundleView]

    init(bundles: [CustosImportedReceiptBundleView] = []) {
        self.bundles = bundles
    }

    init(from decoder: any Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        bundles = try container.decodeIfPresent(
            [CustosImportedReceiptBundleView].self,
            forKey: .bundles
        ) ?? []
    }

    enum CodingKeys: String, CodingKey {
        case bundles
    }
}

/// The imported-bundle section always asks for the newest 20 rows. The daemon
/// clamps the RPC limit to 1…500; the card keeps a smaller read window.
enum CustosImportedReceiptWindow {
    static let limit = 20
    static let maximumLimit = 500

    static func clamp(_ raw: Int) -> Int {
        min(max(raw, 1), maximumLimit)
    }
}

// MARK: - Card filters

/// Status filter for the bounded receipt list. `all` omits the optional RPC
/// field; every other case sends the daemon's exact wire value.
enum CustosReceiptStatusFilter: String, CaseIterable, Identifiable, Sendable {
    case all
    case requested
    case applied
    case postconditionFailed = "postcondition_failed"

    var id: String {
        rawValue
    }

    var wireValue: String? {
        self == .all ? nil : rawValue
    }

    var label: String {
        switch self {
        case .all: "All"
        case .requested: "Requested"
        case .applied: "Applied"
        case .postconditionFailed: "Postcondition failed"
        }
    }
}

/// Bounded window offered to the list RPC. There is no offset paging, so the
/// card always asks for one of these newest-first sizes and never claims to
/// reach older rows.
enum CustosReceiptWindow: Int, CaseIterable, Identifiable, Sendable {
    case twenty = 20
    case fifty = 50
    case hundred = 100
    case twoHundred = 200

    static let minimumLimit = 20
    static let maximumLimit = 200

    var id: Int {
        rawValue
    }

    var limit: Int {
        rawValue
    }

    var label: String {
        "\(rawValue)"
    }

    static func clamp(_ raw: Int) -> Int {
        min(max(raw, minimumLimit), maximumLimit)
    }
}

// MARK: - Client protocol

/// Three read-only CUSTOS receipt RPCs. The card never calls verify, prune,
/// reconcile, export, import, erase, or compact.
protocol CustosReceiptsRPC: Sendable {
    func custosReceiptsStatus() async throws -> CustosReceiptMirrorStatusView
    func custosReceiptsList(limit: Int, status: String?) async throws -> [CustosActionReceiptView]
    func custosReceiptsImportedList(limit: Int) async throws
        -> [CustosImportedReceiptBundleView]
}

extension CoreClient: CustosReceiptsRPC {}
