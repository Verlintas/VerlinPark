import Foundation

// The project claim ledger is read-only evidence. These models decode the
// bounded `claim.list` result defensively: an older daemon may omit additive
// fields, and a malformed counter must never turn into a negative or invented
// total. Unknown status/confidence strings are kept verbatim and rendered as
// unknown rather than coerced into `active` or `high`.

struct ClaimLedgerCounts: Codable, Hashable, Sendable {
    let total: Int
    let active: Int
    let stale: Int
    let superseded: Int
    let archived: Int
    let unverified: Int
    let expiringSoon: Int

    enum CodingKeys: String, CodingKey {
        case total, active, stale, superseded, archived, unverified
        case expiringSoon = "expiring_soon"
    }

    init(
        total: Int = 0,
        active: Int = 0,
        stale: Int = 0,
        superseded: Int = 0,
        archived: Int = 0,
        unverified: Int = 0,
        expiringSoon: Int = 0
    ) {
        self.total = max(0, total)
        self.active = max(0, active)
        self.stale = max(0, stale)
        self.superseded = max(0, superseded)
        self.archived = max(0, archived)
        self.unverified = max(0, unverified)
        self.expiringSoon = max(0, expiringSoon)
    }

    init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        total = try max(0, container.decodeIfPresent(Int.self, forKey: .total) ?? 0)
        active = try max(0, container.decodeIfPresent(Int.self, forKey: .active) ?? 0)
        stale = try max(0, container.decodeIfPresent(Int.self, forKey: .stale) ?? 0)
        superseded = try max(0, container.decodeIfPresent(Int.self, forKey: .superseded) ?? 0)
        archived = try max(0, container.decodeIfPresent(Int.self, forKey: .archived) ?? 0)
        unverified = try max(0, container.decodeIfPresent(Int.self, forKey: .unverified) ?? 0)
        expiringSoon = try max(0, container.decodeIfPresent(Int.self, forKey: .expiringSoon) ?? 0)
    }

    static let empty = ClaimLedgerCounts()
}

enum ProjectClaimStatusKind: String, Sendable {
    case active
    case stale
    case superseded
    case archived
    case unknown
}

/// Source freshness vocabulary from the read-only `source.freshness` audit.
/// The claim label keeps unknown strings verbatim rather than coercing them.
enum ClaimSourceFreshnessClass: String, Sendable {
    case volatile
    case stable
    case immutable

    static func kind(raw: String) -> ClaimSourceFreshnessClass? {
        let normalized = raw.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        return ClaimSourceFreshnessClass(rawValue: normalized)
    }
}

/// One explicit, source-backed operator statement. `quoteSHA256` is a content
/// fingerprint, not proof that the quote appears in the source; support
/// verification and truth are out of scope for this card.
struct ProjectClaim: Codable, Hashable, Identifiable, Sendable {
    let id: String
    let projectID: String
    let key: String
    let statement: String
    let sourceID: String?
    let sourceURL: String?
    let quote: String?
    let quoteSHA256: String?
    let confidence: String
    let status: String
    let publishedAt: String?
    let retrievedAt: String
    let lastVerifiedAt: String?
    let validUntil: String?
    let supersedes: [String]
    let supersededBy: String?
    let createdBy: String
    let createdAt: String
    let updatedAt: String
    let stale: Bool
    /// Derived from the linked local source's age, not from the claim's own
    /// `stale` flag. Missing on older daemons and when no local source exists.
    let sourceFreshnessClass: String?
    let sourceAgeDays: Int?
    let sourceStale: Bool?

    enum CodingKeys: String, CodingKey {
        case id
        case projectID = "project_id"
        case key, statement
        case sourceID = "source_id"
        case sourceURL = "source_url"
        case quote
        case quoteSHA256 = "quote_sha256"
        case confidence, status
        case publishedAt = "published_at"
        case retrievedAt = "retrieved_at"
        case lastVerifiedAt = "last_verified_at"
        case validUntil = "valid_until"
        case supersedes
        case supersededBy = "superseded_by"
        case createdBy = "created_by"
        case createdAt = "created_at"
        case updatedAt = "updated_at"
        case stale
        case sourceFreshnessClass = "source_freshness_class"
        case sourceAgeDays = "source_age_days"
        case sourceStale = "source_stale"
    }

    init(
        id: String = "",
        projectID: String = "",
        key: String = "",
        statement: String = "",
        sourceID: String? = nil,
        sourceURL: String? = nil,
        quote: String? = nil,
        quoteSHA256: String? = nil,
        confidence: String = "unknown",
        status: String = "unknown",
        publishedAt: String? = nil,
        retrievedAt: String = "",
        lastVerifiedAt: String? = nil,
        validUntil: String? = nil,
        supersedes: [String] = [],
        supersededBy: String? = nil,
        createdBy: String = "",
        createdAt: String = "",
        updatedAt: String = "",
        stale: Bool = false,
        sourceFreshnessClass: String? = nil,
        sourceAgeDays: Int? = nil,
        sourceStale: Bool? = nil
    ) {
        self.id = id
        self.projectID = projectID
        self.key = key
        self.statement = statement
        self.sourceID = sourceID
        self.sourceURL = sourceURL
        self.quote = quote
        self.quoteSHA256 = quoteSHA256
        self.confidence = confidence
        self.status = status
        self.publishedAt = publishedAt
        self.retrievedAt = retrievedAt
        self.lastVerifiedAt = lastVerifiedAt
        self.validUntil = validUntil
        self.supersedes = supersedes
        self.supersededBy = supersededBy
        self.createdBy = createdBy
        self.createdAt = createdAt
        self.updatedAt = updatedAt
        self.stale = stale
        self.sourceFreshnessClass = Self.normalizedFreshnessClass(sourceFreshnessClass)
        self.sourceAgeDays = sourceAgeDays.map { max(0, $0) }
        self.sourceStale = sourceStale
    }

    init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        id = try container.decodeIfPresent(String.self, forKey: .id) ?? ""
        projectID = try container.decodeIfPresent(String.self, forKey: .projectID) ?? ""
        key = try container.decodeIfPresent(String.self, forKey: .key) ?? ""
        statement = try container.decodeIfPresent(String.self, forKey: .statement) ?? ""
        sourceID = try container.decodeIfPresent(String.self, forKey: .sourceID)
        sourceURL = try container.decodeIfPresent(String.self, forKey: .sourceURL)
        quote = try container.decodeIfPresent(String.self, forKey: .quote)
        quoteSHA256 = try container.decodeIfPresent(String.self, forKey: .quoteSHA256)
        let rawConfidence =
            try container.decodeIfPresent(String.self, forKey: .confidence) ?? ""
        confidence = rawConfidence.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
            ? "unknown"
            : rawConfidence
        let rawStatus = try container.decodeIfPresent(String.self, forKey: .status) ?? ""
        status = rawStatus.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
            ? "unknown"
            : rawStatus
        publishedAt = try container.decodeIfPresent(String.self, forKey: .publishedAt)
        retrievedAt = try container.decodeIfPresent(String.self, forKey: .retrievedAt) ?? ""
        lastVerifiedAt = try container.decodeIfPresent(String.self, forKey: .lastVerifiedAt)
        validUntil = try container.decodeIfPresent(String.self, forKey: .validUntil)
        supersedes = try container.decodeIfPresent([String].self, forKey: .supersedes) ?? []
        supersededBy = try container.decodeIfPresent(String.self, forKey: .supersededBy)
        createdBy = try container.decodeIfPresent(String.self, forKey: .createdBy) ?? ""
        createdAt = try container.decodeIfPresent(String.self, forKey: .createdAt) ?? ""
        updatedAt = try container.decodeIfPresent(String.self, forKey: .updatedAt) ?? ""
        stale = try container.decodeIfPresent(Bool.self, forKey: .stale) ?? false
        sourceFreshnessClass = Self.normalizedFreshnessClass(
            try? container.decodeIfPresent(String.self, forKey: .sourceFreshnessClass)
        )
        if let rawAge = try? container.decodeIfPresent(Int64.self, forKey: .sourceAgeDays) {
            sourceAgeDays = max(0, Int(clamping: rawAge))
        } else {
            sourceAgeDays = nil
        }
        sourceStale = try? container.decodeIfPresent(Bool.self, forKey: .sourceStale)
    }

    var statusKind: ProjectClaimStatusKind {
        switch status.trimmingCharacters(in: .whitespacesAndNewlines).lowercased() {
        case "active": .active
        case "stale": .stale
        case "superseded": .superseded
        case "archived": .archived
        default: .unknown
        }
    }

    /// The daemon derives `stale` from the stored status or a past
    /// `valid_until`; the status fallback keeps older/partial rows honest.
    var isStale: Bool {
        stale || statusKind == .stale
    }

    var freshnessLabel: String {
        isStale ? "Stale" : "Current"
    }

    /// Whether the daemon returned any linked-source freshness evidence. A
    /// legacy payload has none; the card then omits the extra line rather than
    /// rendering an invented "fresh" state.
    var hasSourceFreshness: Bool {
        sourceFreshnessClass != nil || sourceAgeDays != nil || sourceStale != nil
    }

    var sourceFreshnessKind: ClaimSourceFreshnessClass? {
        guard let sourceFreshnessClass else { return nil }
        return ClaimSourceFreshnessClass.kind(raw: sourceFreshnessClass)
    }

    /// Known classes render lowercase; an unknown class string is kept and
    /// lowercased for display rather than coerced to a known class.
    var sourceFreshnessClassLabel: String? {
        guard let sourceFreshnessClass else { return nil }
        let trimmed = sourceFreshnessClass.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return nil }
        return trimmed.lowercased()
    }

    /// Negative ages are clamped at decode time; this also defends against a
    /// test-constructed negative value.
    var sourceAgeLabel: String? {
        guard let sourceAgeDays else { return nil }
        return "\(max(0, sourceAgeDays))d"
    }

    var sourceStaleLabel: String? {
        guard let sourceStale else { return nil }
        return sourceStale ? "STALE" : "fresh"
    }

    /// Explicit source-level stale flag. This is separate from `isStale`,
    /// which is derived from the claim's own status/`valid_until`.
    var isSourceStale: Bool {
        sourceStale == true
    }

    /// Compact class/age/stale label, for example `source volatile · 90d ·
    /// STALE`. When every freshness field is absent, the label is `source —`.
    /// Age is not a truth or support check.
    var sourceFreshnessLabel: String {
        var parts: [String] = []
        if let sourceFreshnessClassLabel {
            parts.append(sourceFreshnessClassLabel)
        }
        if let sourceAgeLabel {
            parts.append(sourceAgeLabel)
        }
        if let sourceStaleLabel {
            parts.append(sourceStaleLabel)
        }
        guard !parts.isEmpty else { return "source —" }
        return "source " + parts.joined(separator: " · ")
    }

    var statusLabel: String {
        switch statusKind {
        case .active: "Active"
        case .stale: "Stale"
        case .superseded: "Superseded"
        case .archived: "Archived"
        case .unknown: Self.humanized(status, fallback: "Unknown status")
        }
    }

    var confidenceLabel: String {
        switch confidence.trimmingCharacters(in: .whitespacesAndNewlines).lowercased() {
        case "low": "Low"
        case "medium": "Medium"
        case "high": "High"
        case "unknown", "": "Unknown"
        default: Self.humanized(confidence, fallback: "Unknown confidence")
        }
    }

    /// Host when the source is a parsable URL; otherwise the local source id,
    /// the raw URL, or an explicit "no source" label. Never invented.
    var sourceHost: String? {
        guard
            let raw = sourceURL?.trimmingCharacters(in: .whitespacesAndNewlines),
            !raw.isEmpty,
            let url = URL(string: raw),
            let host = url.host,
            !host.isEmpty
        else {
            return nil
        }
        return host
    }

    var sourceLabel: String {
        if let sourceHost {
            return sourceHost
        }
        if let sourceID = trimmed(sourceID) {
            return "source \(sourceID)"
        }
        if let raw = trimmed(sourceURL) {
            return raw
        }
        return "No source"
    }

    var validUntilLabel: String {
        guard let raw = trimmed(validUntil) else { return "No expiry" }
        guard raw.count >= 10 else { return raw }
        return String(raw.prefix(10))
    }

    func shortStatement(maxCharacters: Int = 160) -> String {
        let collapsed = statement
            .split(whereSeparator: \.isWhitespace)
            .joined(separator: " ")
        guard collapsed.count > maxCharacters else { return collapsed }
        let clipped = String(collapsed.prefix(maxCharacters))
            .trimmingCharacters(in: .whitespacesAndNewlines)
        return clipped + "…"
    }

    private func trimmed(_ value: String?) -> String? {
        guard let value else { return nil }
        let trimmed = value.trimmingCharacters(in: .whitespacesAndNewlines)
        return trimmed.isEmpty ? nil : trimmed
    }

    private static func normalizedFreshnessClass(_ raw: String?) -> String? {
        guard let raw else { return nil }
        let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        return trimmed.isEmpty ? nil : trimmed
    }

    private static func humanized(_ raw: String, fallback: String) -> String {
        let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return fallback }
        return trimmed
            .replacingOccurrences(of: "_", with: " ")
            .replacingOccurrences(of: "-", with: " ")
            .capitalized
    }
}

struct ProjectClaimListResult: Codable, Sendable {
    let projectID: String
    let generatedAt: String
    let claims: [ProjectClaim]
    let counts: ClaimLedgerCounts
    let truncated: Bool
    let warnings: [String]

    enum CodingKeys: String, CodingKey {
        case projectID = "project_id"
        case generatedAt = "generated_at"
        case claims, counts, truncated, warnings
    }

    init(
        projectID: String = "",
        generatedAt: String = "",
        claims: [ProjectClaim] = [],
        counts: ClaimLedgerCounts = .empty,
        truncated: Bool = false,
        warnings: [String] = []
    ) {
        self.projectID = projectID
        self.generatedAt = generatedAt
        self.claims = claims
        self.counts = counts
        self.truncated = truncated
        self.warnings = warnings
    }

    init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        projectID = try container.decodeIfPresent(String.self, forKey: .projectID) ?? ""
        generatedAt = try container.decodeIfPresent(String.self, forKey: .generatedAt) ?? ""
        claims = try container.decodeIfPresent([ProjectClaim].self, forKey: .claims) ?? []
        counts =
            try container.decodeIfPresent(ClaimLedgerCounts.self, forKey: .counts)
                ?? .empty
        truncated = try container.decodeIfPresent(Bool.self, forKey: .truncated) ?? false
        warnings = try container.decodeIfPresent([String].self, forKey: .warnings) ?? []
    }
}

// MARK: - Same-key conflict audit

/// Read-only grouping result from `claim.conflicts`. Groups are formed by the
/// operator-provided claim key; a group is `duplicate` when every active
/// statement hash matches and `competing` when at least two differ. This is not
/// semantic contradiction detection and no grouping resolves a claim.
enum ClaimConflictKind: String, Sendable {
    case duplicate
    case competing
    case unknown

    static func kind(raw: String) -> ClaimConflictKind {
        let normalized = raw.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        return ClaimConflictKind(rawValue: normalized) ?? .unknown
    }

    var label: String {
        switch self {
        case .duplicate: "Duplicate"
        case .competing: "Competing"
        case .unknown: "Unknown group"
        }
    }

    var detail: String {
        switch self {
        case .duplicate:
            "Every active claim in this group has the same statement text."
        case .competing:
            "At least two active statements under this key differ."
        case .unknown:
            "The daemon returned a group kind this client does not recognize."
        }
    }
}

struct ClaimConflictCounts: Codable, Hashable, Sendable {
    let keysWithMultipleActive: Int
    let duplicateGroups: Int
    let competingGroups: Int

    enum CodingKeys: String, CodingKey {
        case keysWithMultipleActive = "keys_with_multiple_active"
        case duplicateGroups = "duplicate_groups"
        case competingGroups = "competing_groups"
    }

    init(
        keysWithMultipleActive: Int = 0,
        duplicateGroups: Int = 0,
        competingGroups: Int = 0
    ) {
        self.keysWithMultipleActive = max(0, keysWithMultipleActive)
        self.duplicateGroups = max(0, duplicateGroups)
        self.competingGroups = max(0, competingGroups)
    }

    init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        keysWithMultipleActive = Self.nonNegative(container, .keysWithMultipleActive)
        duplicateGroups = Self.nonNegative(container, .duplicateGroups)
        competingGroups = Self.nonNegative(container, .competingGroups)
    }

    private static func nonNegative(
        _ container: KeyedDecodingContainer<CodingKeys>,
        _ key: CodingKeys
    ) -> Int {
        guard let raw = try? container.decodeIfPresent(Int64.self, forKey: key) else { return 0 }
        return max(0, Int(clamping: raw))
    }

    static let empty = ClaimConflictCounts()
}

/// One bounded claim row inside a conflict group. The daemon truncates the
/// statement before sending it; unknown status/confidence strings are kept and
/// rendered verbatim rather than coerced.
struct ProjectClaimConflictRow: Codable, Hashable, Sendable {
    let id: String
    let statement: String
    let status: String
    let stale: Bool
    let confidence: String
    let updatedAt: String
    let lastVerifiedAt: String?
    let sourceURL: String?
    /// Source-level stale flag from the linked source's derived freshness; a
    /// legacy daemon omits it. This is separate from the claim's `stale` flag.
    let sourceStale: Bool?

    enum CodingKeys: String, CodingKey {
        case id, statement, status, stale, confidence
        case updatedAt = "updated_at"
        case lastVerifiedAt = "last_verified_at"
        case sourceURL = "source_url"
        case sourceStale = "source_stale"
    }

    init(
        id: String = "",
        statement: String = "",
        status: String = "unknown",
        stale: Bool = false,
        confidence: String = "unknown",
        updatedAt: String = "",
        lastVerifiedAt: String? = nil,
        sourceURL: String? = nil,
        sourceStale: Bool? = nil
    ) {
        self.id = id
        self.statement = statement
        self.status = status
        self.stale = stale
        self.confidence = confidence
        self.updatedAt = updatedAt
        self.lastVerifiedAt = lastVerifiedAt
        self.sourceURL = sourceURL
        self.sourceStale = sourceStale
    }

    init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        id = try container.decodeIfPresent(String.self, forKey: .id) ?? ""
        statement = try container.decodeIfPresent(String.self, forKey: .statement) ?? ""
        let rawStatus = try container.decodeIfPresent(String.self, forKey: .status) ?? ""
        status = rawStatus.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
            ? "unknown"
            : rawStatus
        stale = try container.decodeIfPresent(Bool.self, forKey: .stale) ?? false
        let rawConfidence =
            try container.decodeIfPresent(String.self, forKey: .confidence) ?? ""
        confidence = rawConfidence.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
            ? "unknown"
            : rawConfidence
        updatedAt = try container.decodeIfPresent(String.self, forKey: .updatedAt) ?? ""
        lastVerifiedAt = try container.decodeIfPresent(String.self, forKey: .lastVerifiedAt)
        sourceURL = try container.decodeIfPresent(String.self, forKey: .sourceURL)
        sourceStale = try? container.decodeIfPresent(Bool.self, forKey: .sourceStale)
    }

    var statusKind: ProjectClaimStatusKind {
        switch status.trimmingCharacters(in: .whitespacesAndNewlines).lowercased() {
        case "active": .active
        case "stale": .stale
        case "superseded": .superseded
        case "archived": .archived
        default: .unknown
        }
    }

    /// The daemon derives `stale` from the stored status or a past
    /// `valid_until`; the status fallback keeps partial rows honest.
    var isStale: Bool {
        stale || statusKind == .stale
    }

    /// Source-level stale flag only; a nil value is unknown, not fresh.
    var isSourceStale: Bool {
        sourceStale == true
    }

    var statusLabel: String {
        switch statusKind {
        case .active: "Active"
        case .stale: "Stale"
        case .superseded: "Superseded"
        case .archived: "Archived"
        case .unknown: claimHumanized(status, fallback: "Unknown status")
        }
    }

    var confidenceLabel: String {
        switch confidence.trimmingCharacters(in: .whitespacesAndNewlines).lowercased() {
        case "low": "Low"
        case "medium": "Medium"
        case "high": "High"
        case "unknown", "": "Unknown"
        default: claimHumanized(confidence, fallback: "Unknown confidence")
        }
    }

    func shortStatement(maxCharacters: Int = 140) -> String {
        let collapsed = statement
            .split(whereSeparator: \.isWhitespace)
            .joined(separator: " ")
        guard collapsed.count > maxCharacters else { return collapsed }
        let clipped = String(collapsed.prefix(maxCharacters))
            .trimmingCharacters(in: .whitespacesAndNewlines)
        return clipped + "…"
    }
}

/// One same-key group. The daemon caps `claims` at 20 rows and the card shows a
/// shorter display window; the group order is the daemon's deterministic
/// competing-first / newest-first order.
struct ProjectClaimConflictGroup: Codable, Hashable, Identifiable, Sendable {
    let key: String
    let kind: String
    let claims: [ProjectClaimConflictRow]
    let newestAt: String
    let oldestAt: String

    enum CodingKeys: String, CodingKey {
        case key, kind, claims
        case newestAt = "newest_at"
        case oldestAt = "oldest_at"
    }

    init(
        key: String = "",
        kind: String = "unknown",
        claims: [ProjectClaimConflictRow] = [],
        newestAt: String = "",
        oldestAt: String = ""
    ) {
        self.key = key
        self.kind = kind
        self.claims = claims
        self.newestAt = newestAt
        self.oldestAt = oldestAt
    }

    init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        key = try container.decodeIfPresent(String.self, forKey: .key) ?? ""
        let rawKind = try container.decodeIfPresent(String.self, forKey: .kind) ?? ""
        kind = rawKind.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
            ? "unknown"
            : rawKind
        claims = try container.decodeIfPresent(
            [ProjectClaimConflictRow].self,
            forKey: .claims
        ) ?? []
        newestAt = try container.decodeIfPresent(String.self, forKey: .newestAt) ?? ""
        oldestAt = try container.decodeIfPresent(String.self, forKey: .oldestAt) ?? ""
    }

    var id: String {
        key.isEmpty ? "\(kind)#\(newestAt)" : key
    }

    var kindKind: ClaimConflictKind {
        ClaimConflictKind.kind(raw: kind)
    }

    var kindLabel: String {
        let kind = kindKind
        guard kind == .unknown else { return kind.label }
        return claimHumanized(self.kind, fallback: "Unknown group")
    }

    var newestLabel: String {
        let trimmed = newestAt.trimmingCharacters(in: .whitespacesAndNewlines)
        return trimmed.isEmpty ? "Unknown time" : trimmed
    }

    var claimCountLabel: String {
        claims.count == 1 ? "1 claim" : "\(claims.count) claims"
    }

    func displayClaims(
        limit: Int = ClaimConflictsRequestLimit.displayClaimLimit
    ) -> [ProjectClaimConflictRow] {
        Array(claims.prefix(max(0, limit)))
    }
}

struct ProjectClaimConflictsResult: Codable, Hashable, Sendable {
    let projectID: String
    let generatedAt: String
    let advisoryOnly: Bool
    let totalClaims: Int
    let activeClaims: Int
    let counts: ClaimConflictCounts
    let conflicts: [ProjectClaimConflictGroup]
    let truncated: Bool
    let warnings: [String]

    enum CodingKeys: String, CodingKey {
        case projectID = "project_id"
        case generatedAt = "generated_at"
        case advisoryOnly = "advisory_only"
        case totalClaims = "total_claims"
        case activeClaims = "active_claims"
        case counts, conflicts, truncated, warnings
    }

    init(
        projectID: String = "",
        generatedAt: String = "",
        advisoryOnly: Bool = true,
        totalClaims: Int = 0,
        activeClaims: Int = 0,
        counts: ClaimConflictCounts = .empty,
        conflicts: [ProjectClaimConflictGroup] = [],
        truncated: Bool = false,
        warnings: [String] = []
    ) {
        self.projectID = projectID
        self.generatedAt = generatedAt
        self.advisoryOnly = advisoryOnly
        self.totalClaims = max(0, totalClaims)
        self.activeClaims = max(0, activeClaims)
        self.counts = counts
        self.conflicts = conflicts
        self.truncated = truncated
        self.warnings = warnings
    }

    init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        projectID = try container.decodeIfPresent(String.self, forKey: .projectID) ?? ""
        generatedAt = try container.decodeIfPresent(String.self, forKey: .generatedAt) ?? ""
        // Missing is treated as advisory: this client never treats grouping as
        // authority, so a partial older payload must not imply otherwise.
        advisoryOnly = try container.decodeIfPresent(Bool.self, forKey: .advisoryOnly) ?? true
        totalClaims = Self.nonNegative(container, .totalClaims)
        activeClaims = Self.nonNegative(container, .activeClaims)
        counts =
            try container.decodeIfPresent(ClaimConflictCounts.self, forKey: .counts)
                ?? .empty
        conflicts = try container.decodeIfPresent(
            [ProjectClaimConflictGroup].self,
            forKey: .conflicts
        ) ?? []
        truncated = try container.decodeIfPresent(Bool.self, forKey: .truncated) ?? false
        warnings = try container.decodeIfPresent([String].self, forKey: .warnings) ?? []
    }

    private static func nonNegative(
        _ container: KeyedDecodingContainer<CodingKeys>,
        _ key: CodingKeys
    ) -> Int {
        guard let raw = try? container.decodeIfPresent(Int64.self, forKey: key) else { return 0 }
        return max(0, Int(clamping: raw))
    }

    func displayGroups(
        limit: Int = ClaimConflictsRequestLimit.cardGroupLimit
    ) -> [ProjectClaimConflictGroup] {
        Array(conflicts.prefix(max(0, limit)))
    }
}

/// The daemon clamps `claim.conflicts` to 1...200 groups (default 100). The
/// card asks for 20 groups and renders at most 5 claims per group; neither read
/// resolves, verifies, supersedes, or archives a claim.
enum ClaimConflictsRequestLimit {
    static let minimum = 1
    static let maximum = 200
    static let daemonDefault = 100
    static let cardGroupLimit = 20
    static let displayClaimLimit = 5

    static func clamp(_ raw: Int) -> Int {
        min(max(raw, minimum), maximum)
    }
}

/// Read-only same-key grouping. The app never calls claim.create, claim.verify,
/// claim.supersede, or claim.archive, and grouping never resolves a group.
protocol ClaimConflictRPC: Sendable {
    func claimConflicts(
        projectID: String,
        limit: Int
    ) async throws -> ProjectClaimConflictsResult
}

extension CoreClient: ClaimConflictRPC {}

/// Typed failure for the read-only card. A missing `claim.list` method is a
/// compatibility state, not an empty ledger: the card says the daemon is too
/// old instead of rendering "0 claims".
struct ClaimLedgerErrorSurface: Equatable, Identifiable, Sendable {
    let code: String?
    let message: String
    let hint: String?
    let methodUnavailable: Bool

    var id: String {
        "\(code ?? "error")#\(message)"
    }

    static func from(_ error: Error) -> ClaimLedgerErrorSurface {
        guard let core = error as? CoreError else {
            return ClaimLedgerErrorSurface(
                code: nil,
                message: error.localizedDescription,
                hint: nil,
                methodUnavailable: false
            )
        }
        let methodUnavailable: Bool = if case let .rpc(code, _, _) = core {
            code == -32601
        } else {
            false
        }
        return ClaimLedgerErrorSurface(
            code: core.typedCode,
            message: core.errorDescription ?? "The daemon rejected the request.",
            hint: core.typedHint,
            methodUnavailable: methodUnavailable
        )
    }

    var displayText: String {
        var parts = [message]
        if let code, !code.isEmpty {
            parts.append("[\(code)]")
        }
        if let hint, !hint.isEmpty {
            parts.append(hint)
        }
        return parts.joined(separator: " · ")
    }
}

/// Status filter for the bounded list. `all` omits the optional wire field;
/// every other case sends the daemon's exact value.
enum ClaimLedgerStatusFilter: String, CaseIterable, Identifiable, Sendable {
    case all
    case active
    case stale
    case superseded
    case archived

    var id: String {
        rawValue
    }

    var wireValue: String? {
        self == .all ? nil : rawValue
    }

    var label: String {
        switch self {
        case .all: "All"
        case .active: "Active"
        case .stale: "Stale"
        case .superseded: "Superseded"
        case .archived: "Archived"
        }
    }
}

/// The card's bounded display window. The daemon accepts 1...500; the card
/// keeps a smaller newest-first read window and never claims offset paging.
enum ClaimLedgerWindow: Int, CaseIterable, Identifiable, Sendable {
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

/// The daemon clamps `claim.list` to 1...500. Keeping the bound in one place
/// makes the client clamp testable without a live socket.
enum ClaimLedgerRequestLimit {
    static let minimum = 1
    static let maximum = 500

    static func clamp(_ raw: Int) -> Int {
        min(max(raw, minimum), maximum)
    }
}

/// One read-only RPC. The card never calls claim.create, claim.verify,
/// claim.supersede, or claim.archive; those remain explicit CLI operations.
protocol ClaimLedgerRPC: Sendable {
    func claims(
        projectID: String,
        status: String?,
        keyPrefix: String?,
        limit: Int
    ) async throws -> ProjectClaimListResult
}

extension CoreClient: ClaimLedgerRPC {}

// MARK: - Quote check and history

/// Deterministic reason codes returned by `claim.check`. Unknown values are
/// kept verbatim in the result and labeled without pretending a conclusion.
enum ClaimQuoteCheckReason: String, CaseIterable, Sendable {
    case exactMatch = "exact_match"
    case exactMatchNotFound = "exact_match_not_found"
    case noQuote = "no_quote"
    case noSourceID = "no_source_id"
    case sourceMissing = "source_missing"
    case sourceHasNoChunks = "source_has_no_chunks"
    case truncated
    case unknown

    static func kind(raw: String) -> ClaimQuoteCheckReason {
        let normalized = raw.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        return ClaimQuoteCheckReason(rawValue: normalized) ?? .unknown
    }

    var label: String {
        switch self {
        case .exactMatch: "Exact match"
        case .exactMatchNotFound: "Quote not found"
        case .noQuote: "No quote"
        case .noSourceID: "No local source"
        case .sourceMissing: "Source missing"
        case .sourceHasNoChunks: "Source has no chunks"
        case .truncated: "Scan truncated"
        case .unknown: "Unknown reason"
        }
    }

    var detail: String {
        switch self {
        case .exactMatch:
            "The exact quote text appears in a chunk of the local source."
        case .exactMatchNotFound:
            "Every scanned chunk was checked and none contains the exact quote text."
        case .noQuote:
            "This claim has no quote, so there is nothing to check."
        case .noSourceID:
            "This claim has no local source id. A URL alone is never fetched."
        case .sourceMissing:
            "The referenced local source no longer exists."
        case .sourceHasNoChunks:
            "The local source has no indexed chunks to scan."
        case .truncated:
            "The bounded scan ended before every chunk was checked, so no conclusion is drawn."
        case .unknown:
            "The daemon returned a reason this client does not recognize."
        }
    }
}

/// Bounded, deterministic exact-substring check over local source chunks. It
/// never fetches a URL, judges semantic support, or changes the claim. A nil
/// `found` means undetermined (usually because the scan was truncated).
struct ProjectClaimCheckResult: Codable, Hashable, Sendable {
    let claimID: String
    let sourceID: String?
    let checked: Bool
    let found: Bool?
    let quoteChars: Int
    let scannedChars: Int
    let chunksScanned: Int
    let totalChunks: Int
    let firstChunkNo: Int?
    let truncated: Bool
    let reason: String
    let warnings: [String]

    enum CodingKeys: String, CodingKey {
        case claimID = "claim_id"
        case sourceID = "source_id"
        case checked
        case found
        case quoteChars = "quote_chars"
        case scannedChars = "scanned_chars"
        case chunksScanned = "chunks_scanned"
        case totalChunks = "total_chunks"
        case firstChunkNo = "first_chunk_no"
        case truncated
        case reason
        case warnings
    }

    init(
        claimID: String = "",
        sourceID: String? = nil,
        checked: Bool = false,
        found: Bool? = nil,
        quoteChars: Int = 0,
        scannedChars: Int = 0,
        chunksScanned: Int = 0,
        totalChunks: Int = 0,
        firstChunkNo: Int? = nil,
        truncated: Bool = false,
        reason: String = "",
        warnings: [String] = []
    ) {
        self.claimID = claimID
        self.sourceID = sourceID
        self.checked = checked
        self.found = found
        self.quoteChars = max(0, quoteChars)
        self.scannedChars = max(0, scannedChars)
        self.chunksScanned = max(0, chunksScanned)
        self.totalChunks = max(0, totalChunks)
        self.firstChunkNo = firstChunkNo.map { max(0, $0) }
        self.truncated = truncated
        self.reason = reason
        self.warnings = warnings
    }

    init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        claimID = try container.decodeIfPresent(String.self, forKey: .claimID) ?? ""
        sourceID = try container.decodeIfPresent(String.self, forKey: .sourceID)
        checked = try container.decodeIfPresent(Bool.self, forKey: .checked) ?? false
        found = try container.decodeIfPresent(Bool.self, forKey: .found)
        quoteChars = Self.nonNegativeInt(container, .quoteChars)
        scannedChars = Self.nonNegativeInt(container, .scannedChars)
        chunksScanned = Self.nonNegativeInt(container, .chunksScanned)
        totalChunks = Self.nonNegativeInt(container, .totalChunks)
        if let raw = try container.decodeIfPresent(Int64.self, forKey: .firstChunkNo),
           raw >= 0
        {
            firstChunkNo = Int(clamping: raw)
        } else {
            firstChunkNo = nil
        }
        truncated = try container.decodeIfPresent(Bool.self, forKey: .truncated) ?? false
        reason = try container.decodeIfPresent(String.self, forKey: .reason) ?? ""
        warnings = try container.decodeIfPresent([String].self, forKey: .warnings) ?? []
    }

    private static func nonNegativeInt(
        _ container: KeyedDecodingContainer<CodingKeys>,
        _ key: CodingKeys
    ) -> Int {
        guard let raw = try? container.decodeIfPresent(Int64.self, forKey: key) else { return 0 }
        return max(0, Int(clamping: raw))
    }

    var reasonKind: ClaimQuoteCheckReason {
        ClaimQuoteCheckReason.kind(raw: reason)
    }

    var reasonLabel: String {
        let kind = reasonKind
        guard kind == .unknown else { return kind.label }
        return claimHumanized(reason, fallback: "Unknown reason")
    }

    var outcomeLabel: String {
        if let found {
            return found ? "Found" : "Not found"
        }
        return checked ? "Undetermined" : "Not checked"
    }

    var outcomeDetail: String {
        if let found {
            return found
                ? "The exact quote text was found in a local source chunk."
                : "The scanned local source chunks do not contain the exact quote text."
        }
        return checked
            ? "No conclusion was recorded; a truncated scan is not a negative result."
            : "The daemon did not run a quote scan for this claim."
    }

    var scanLabel: String {
        "\(scannedChars) chars · \(chunksScanned)/\(totalChunks) chunks"
    }

    var firstChunkLabel: String {
        firstChunkNo.map { "Chunk \($0)" } ?? "No matching chunk"
    }
}

enum ClaimHistoryEventKind: String, Sendable {
    case created
    case verified
    case superseded
    case supersedes
    case archived
    case unknown

    static func kind(raw: String) -> ClaimHistoryEventKind {
        let normalized = raw.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        return ClaimHistoryEventKind(rawValue: normalized) ?? .unknown
    }

    var label: String {
        switch self {
        case .created: "Created"
        case .verified: "Verified"
        case .superseded: "Superseded"
        case .supersedes: "Supersedes"
        case .archived: "Archived"
        case .unknown: "Unknown event"
        }
    }

    var detail: String {
        switch self {
        case .created: "The claim was recorded."
        case .verified: "An operator verification was recorded."
        case .superseded: "This claim was replaced by another claim."
        case .supersedes: "This claim replaced an older claim."
        case .archived: "The claim was archived."
        case .unknown: "The daemon returned an event kind this client does not recognize."
        }
    }
}

/// One metadata-only audit event from `claim.history`. Payload values are
/// compacted before display; the backend never includes statement or source
/// content here.
struct ProjectClaimHistoryEvent: Codable, Hashable, Identifiable, Sendable {
    let id: Int
    let claimID: String
    let projectID: String
    let kind: String
    let payload: JSONValue
    let createdAt: String

    enum CodingKeys: String, CodingKey {
        case id
        case claimID = "claim_id"
        case projectID = "project_id"
        case kind
        case payload
        case createdAt = "created_at"
    }

    init(
        id: Int = 0,
        claimID: String = "",
        projectID: String = "",
        kind: String = "",
        payload: JSONValue = .object([:]),
        createdAt: String = ""
    ) {
        self.id = max(0, id)
        self.claimID = claimID
        self.projectID = projectID
        self.kind = kind
        self.payload = payload
        self.createdAt = createdAt
    }

    init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        if let raw = try? container.decodeIfPresent(Int64.self, forKey: .id) {
            id = max(0, Int(clamping: raw))
        } else {
            id = 0
        }
        claimID = try container.decodeIfPresent(String.self, forKey: .claimID) ?? ""
        projectID = try container.decodeIfPresent(String.self, forKey: .projectID) ?? ""
        kind = try container.decodeIfPresent(String.self, forKey: .kind) ?? ""
        payload =
            try container.decodeIfPresent(JSONValue.self, forKey: .payload)
                ?? .object([:])
        createdAt = try container.decodeIfPresent(String.self, forKey: .createdAt) ?? ""
    }

    var kindKind: ClaimHistoryEventKind {
        ClaimHistoryEventKind.kind(raw: kind)
    }

    var kindLabel: String {
        let kind = kindKind
        guard kind == .unknown else { return kind.label }
        return claimHumanized(self.kind, fallback: "Unknown event")
    }

    var timeLabel: String {
        let trimmed = createdAt.trimmingCharacters(in: .whitespacesAndNewlines)
        return trimmed.isEmpty ? "Unknown time" : trimmed
    }

    func metadataSummary(maxCharacters: Int = 220) -> String {
        guard case let .object(values) = payload else {
            if case .null = payload {
                return "no metadata"
            }
            return payload.shortDescription
        }
        guard !values.isEmpty else { return "no metadata" }
        let parts = values.keys.sorted().map { key in
            "\(key)=\(Self.compactValue(values[key] ?? .null))"
        }
        return Self.clipped(parts.joined(separator: " · "), maxCharacters: maxCharacters)
    }

    private static func compactValue(_ value: JSONValue) -> String {
        switch value {
        case .null:
            return "null"
        case let .bool(value):
            return value ? "true" : "false"
        case let .number(value):
            return value.isFinite ? JSONValue.number(value).shortDescription : "number"
        case let .string(value):
            let collapsed = value
                .split(whereSeparator: \.isWhitespace)
                .joined(separator: " ")
            return collapsed.isEmpty ? "\"\"" : clipped(collapsed, maxCharacters: 80)
        case let .array(values):
            return "\(values.count) items"
        case let .object(values):
            return "\(values.count) keys"
        }
    }

    private static func clipped(_ value: String, maxCharacters: Int) -> String {
        let limit = max(1, maxCharacters)
        guard value.count > limit else { return value }
        return String(value.prefix(limit)).trimmingCharacters(in: .whitespacesAndNewlines) + "…"
    }
}

struct ProjectClaimHistoryResult: Codable, Hashable, Sendable {
    let claimID: String
    let projectID: String
    let events: [ProjectClaimHistoryEvent]
    let truncated: Bool

    enum CodingKeys: String, CodingKey {
        case claimID = "claim_id"
        case projectID = "project_id"
        case events
        case truncated
    }

    init(
        claimID: String = "",
        projectID: String = "",
        events: [ProjectClaimHistoryEvent] = [],
        truncated: Bool = false
    ) {
        self.claimID = claimID
        self.projectID = projectID
        self.events = events
        self.truncated = truncated
    }

    init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        claimID = try container.decodeIfPresent(String.self, forKey: .claimID) ?? ""
        projectID = try container.decodeIfPresent(String.self, forKey: .projectID) ?? ""
        events = try container.decodeIfPresent([ProjectClaimHistoryEvent].self, forKey: .events) ?? []
        truncated = try container.decodeIfPresent(Bool.self, forKey: .truncated) ?? false
    }

    /// Newest first by the daemon's monotonic event id, capped at the caller's
    /// display bound. Negative or duplicate ids stay stable enough for display.
    func newestFirst(limit: Int = ClaimHistoryRequestLimit.detailLimit) -> [ProjectClaimHistoryEvent] {
        let bounded = ClaimHistoryRequestLimit.clamp(limit)
        return Array(events.sorted { left, right in
            if left.id != right.id {
                return left.id > right.id
            }
            return left.createdAt > right.createdAt
        }.prefix(bounded))
    }
}

/// The daemon clamps `claim.history` to 1...200. The detail sheet reads at most
/// 50 rows and never claims offset paging.
enum ClaimHistoryRequestLimit {
    static let minimum = 1
    static let maximum = 200
    static let detailLimit = 50

    static func clamp(_ raw: Int) -> Int {
        min(max(raw, minimum), maximum)
    }
}

/// Read-only detail sheet identity. The row is the claim snapshot the operator
/// selected; check and history results live in AppModel next to it.
struct ProjectClaimDetailSelection: Identifiable, Hashable, Sendable {
    let claim: ProjectClaim

    var id: String {
        claim.id
    }
}

/// Read-only quote presence and audit history. The app never calls
/// claim.create, claim.verify, claim.supersede, or claim.archive.
protocol ClaimDetailRPC: Sendable {
    func claimCheck(claimID: String) async throws -> ProjectClaimCheckResult
    func claimHistory(claimID: String, limit: Int) async throws -> ProjectClaimHistoryResult
}

extension CoreClient: ClaimDetailRPC {}

private func claimHumanized(_ raw: String, fallback: String) -> String {
    let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
    guard !trimmed.isEmpty else { return fallback }
    return trimmed
        .replacingOccurrences(of: "_", with: " ")
        .replacingOccurrences(of: "-", with: " ")
        .capitalized
}
