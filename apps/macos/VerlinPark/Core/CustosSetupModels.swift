import Foundation

// MARK: - Tier

/// Product tier reported by `project.custos.status`. Unknown wire values are
/// preserved as `unknown`; the UI never upgrades an unrecognized tier to
/// Advanced.
enum CustosTierView: Sendable, Equatable {
    case observer
    case advanced
    case unknown

    init(wireValue: String?) {
        switch wireValue?.trimmingCharacters(in: .whitespacesAndNewlines).lowercased() {
        case "observer":
            self = .observer
        case "advanced":
            self = .advanced
        default:
            self = .unknown
        }
    }
}

extension CustosTierView: Codable {
    init(from decoder: any Decoder) throws {
        let raw = try decoder.singleValueContainer().decode(String.self)
        self = CustosTierView(wireValue: raw)
    }

    func encode(to encoder: any Encoder) throws {
        var container = encoder.singleValueContainer()
        try container.encode(wireValue)
    }

    var wireValue: String {
        switch self {
        case .observer:
            "observer"
        case .advanced:
            "advanced"
        case .unknown:
            "unknown"
        }
    }
}

// MARK: - Gate matrix

enum CustosGateDecisionView: Sendable, Equatable {
    case allow
    case requireObserverAcknowledgement
    case requireAdvanced
    case unknown(String)

    init(wireValue: String?) {
        switch wireValue?.trimmingCharacters(in: .whitespacesAndNewlines).lowercased() {
        case "allow":
            self = .allow
        case "require_observer_acknowledgement":
            self = .requireObserverAcknowledgement
        case "require_advanced":
            self = .requireAdvanced
        case let raw?:
            self = .unknown(raw)
        case nil:
            self = .unknown("")
        }
    }

    var wireValue: String {
        switch self {
        case .allow:
            "allow"
        case .requireObserverAcknowledgement:
            "require_observer_acknowledgement"
        case .requireAdvanced:
            "require_advanced"
        case let .unknown(raw):
            raw
        }
    }
}

/// Presentation severity. The view maps this to color/icon; it never derives
/// an allow from a non-applicable row.
enum CustosGateSeverity: Sendable, Equatable {
    case allowed
    case acknowledgementRequired
    case advancedRequired
    case notApplicable
    case unknown
}

/// One bounded gate-matrix row. `applies == false` means the reason does not
/// apply to this project/action; it must not be rendered as "Allowed".
struct CustosGateRowView: Codable, Sendable, Equatable, Identifiable {
    let reason: String
    let applies: Bool
    let decision: CustosGateDecisionView
    let code: String?
    let message: String

    enum CodingKeys: String, CodingKey {
        case reason
        case applies
        case decision
        case code
        case message
    }

    init(
        reason: String,
        applies: Bool,
        decision: CustosGateDecisionView,
        code: String? = nil,
        message: String = ""
    ) {
        self.reason = reason
        self.applies = applies
        self.decision = decision
        self.code = code
        self.message = message
    }

    init(from decoder: any Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        reason = try container.decodeIfPresent(String.self, forKey: .reason) ?? "unknown"
        applies = try container.decodeIfPresent(Bool.self, forKey: .applies) ?? false
        decision = try CustosGateDecisionView(
            wireValue: container.decodeIfPresent(String.self, forKey: .decision)
        )
        let rawCode = try container.decodeIfPresent(String.self, forKey: .code)
        code = rawCode.flatMap { value in
            let trimmed = value.trimmingCharacters(in: .whitespacesAndNewlines)
            return trimmed.isEmpty ? nil : trimmed
        }
        message = try container.decodeIfPresent(String.self, forKey: .message) ?? ""
    }

    func encode(to encoder: any Encoder) throws {
        var container = encoder.container(keyedBy: CodingKeys.self)
        try container.encode(reason, forKey: .reason)
        try container.encode(applies, forKey: .applies)
        try container.encode(decision.wireValue, forKey: .decision)
        try container.encodeIfPresent(code, forKey: .code)
        try container.encode(message, forKey: .message)
    }

    var id: String {
        reason
    }

    var reasonLabel: String {
        switch reason {
        case "unattended":
            "Unattended"
        case "scheduler_auto_dispatch":
            "Scheduler auto-dispatch"
        case "large_plan":
            "Large plan"
        case "high_value_project":
            "High-value project"
        default:
            Self.humanized(reason)
        }
    }

    var applicationLabel: String {
        applies ? "Yes" : "No"
    }

    /// A non-applicable row is "Not evaluated", never "Allowed".
    var decisionLabel: String {
        guard applies else { return "Not evaluated" }
        switch decision {
        case .allow:
            return "Allowed"
        case .requireObserverAcknowledgement:
            return "Observer acknowledgement required"
        case .requireAdvanced:
            return "Advanced required"
        case let .unknown(raw):
            let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
            return trimmed.isEmpty ? "Unknown decision" : Self.humanized(trimmed).uppercased()
        }
    }

    var codeLabel: String {
        guard applies, let code else { return "--" }
        return code
    }

    var severity: CustosGateSeverity {
        guard applies else { return .notApplicable }
        switch decision {
        case .allow:
            return .allowed
        case .requireObserverAcknowledgement:
            return .acknowledgementRequired
        case .requireAdvanced:
            return .advancedRequired
        case .unknown:
            return .unknown
        }
    }

    var accessibilityLabel: String {
        "\(reasonLabel). Applies \(applicationLabel). \(decisionLabel). Code \(codeLabel)."
    }

    private static func humanized(_ raw: String) -> String {
        let words = raw
            .replacingOccurrences(of: "_", with: " ")
            .split(separator: " ")
            .map { word in
                word.prefix(1).uppercased() + word.dropFirst().lowercased()
            }
        return words.isEmpty ? raw : words.joined(separator: " ")
    }
}

// MARK: - Policy

struct ProjectCustosPolicyView: Codable, Sendable, Equatable {
    let highValue: Bool
    let largePlanThreshold: Int
    let observerUnattendedAck: Bool
    let observerAckAt: String?

    enum CodingKeys: String, CodingKey {
        case highValue = "high_value"
        case largePlanThreshold = "large_plan_threshold"
        case observerUnattendedAck = "observer_unattended_ack"
        case observerAckAt = "observer_ack_at"
    }

    static let builtIn = ProjectCustosPolicyView()

    init(
        highValue: Bool = false,
        largePlanThreshold: Int = 25,
        observerUnattendedAck: Bool = false,
        observerAckAt: String? = nil
    ) {
        self.highValue = highValue
        self.largePlanThreshold = largePlanThreshold
        self.observerUnattendedAck = observerUnattendedAck
        self.observerAckAt = observerAckAt
    }

    init(from decoder: any Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        highValue = try container.decodeIfPresent(Bool.self, forKey: .highValue) ?? false
        largePlanThreshold =
            try container.decodeIfPresent(Int.self, forKey: .largePlanThreshold) ?? 25
        observerUnattendedAck =
            try container.decodeIfPresent(Bool.self, forKey: .observerUnattendedAck) ?? false
        observerAckAt = try container.decodeIfPresent(String.self, forKey: .observerAckAt)
    }

    var acknowledgementTimestamp: String? {
        guard let observerAckAt else { return nil }
        let trimmed = observerAckAt.trimmingCharacters(in: .whitespacesAndNewlines)
        return trimmed.isEmpty ? nil : trimmed
    }

    var observerAcknowledgementLabel: String {
        guard observerUnattendedAck else { return "Not acknowledged" }
        guard let timestamp = acknowledgementTimestamp else { return "Acknowledged" }
        return "Acknowledged \(CustosTimestamp.display(timestamp))"
    }

    var thresholdLabel: String {
        "\(largePlanThreshold) tasks"
    }
}

struct ProjectCustosPolicyResultView: Codable, Sendable, Equatable {
    let projectID: String
    let policy: ProjectCustosPolicyView
    let updatedAt: String?

    enum CodingKeys: String, CodingKey {
        case projectID = "project_id"
        case policy
        case updatedAt = "updated_at"
    }

    init(
        projectID: String,
        policy: ProjectCustosPolicyView,
        updatedAt: String? = nil
    ) {
        self.projectID = projectID
        self.policy = policy
        self.updatedAt = updatedAt
    }

    init(from decoder: any Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        projectID = try container.decodeIfPresent(String.self, forKey: .projectID) ?? ""
        policy = try container.decode(ProjectCustosPolicyView.self, forKey: .policy)
        updatedAt = try container.decodeIfPresent(String.self, forKey: .updatedAt)
    }

    var isExplicit: Bool {
        guard let updatedAt else { return false }
        return !updatedAt.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
    }
}

// MARK: - Status

struct ProjectCustosStatusView: Codable, Sendable, Equatable {
    let projectID: String
    let tier: CustosTierView
    let tierLabel: String
    /// `nil` when the daemon omitted the policy field. The editor stays
    /// disabled rather than inventing a default that could overwrite state.
    let policy: ProjectCustosPolicyView?
    let policyUpdatedAt: String?
    let markerPath: String
    let markerRequireRootOwner: Bool
    let markerPresent: Bool
    let markerValid: Bool
    let markerInstallID: String?
    let markerCreatedAt: String?
    let markerEpoch: Int?
    let gates: [CustosGateRowView]
    let warnings: [String]

    enum CodingKeys: String, CodingKey {
        case projectID = "project_id"
        case tier
        case tierLabel = "tier_label"
        case policy
        case policyUpdatedAt = "policy_updated_at"
        case markerPath = "marker_path"
        case markerRequireRootOwner = "marker_require_root_owner"
        case markerPresent = "marker_present"
        case markerValid = "marker_valid"
        case markerInstallID = "marker_install_id"
        case markerCreatedAt = "marker_created_at"
        case markerEpoch = "marker_epoch"
        case gates
        case warnings
    }

    init(
        projectID: String = "",
        tier: CustosTierView = .unknown,
        tierLabel: String = "",
        policy: ProjectCustosPolicyView? = nil,
        policyUpdatedAt: String? = nil,
        markerPath: String = "",
        markerRequireRootOwner: Bool = false,
        markerPresent: Bool = false,
        markerValid: Bool = false,
        markerInstallID: String? = nil,
        markerCreatedAt: String? = nil,
        markerEpoch: Int? = nil,
        gates: [CustosGateRowView] = [],
        warnings: [String] = []
    ) {
        self.projectID = projectID
        self.tier = tier
        self.tierLabel = tierLabel
        self.policy = policy
        self.policyUpdatedAt = policyUpdatedAt
        self.markerPath = markerPath
        self.markerRequireRootOwner = markerRequireRootOwner
        self.markerPresent = markerPresent
        self.markerValid = markerValid
        self.markerInstallID = markerInstallID
        self.markerCreatedAt = markerCreatedAt
        self.markerEpoch = markerEpoch
        self.gates = gates
        self.warnings = warnings
    }

    init(from decoder: any Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        projectID = try container.decodeIfPresent(String.self, forKey: .projectID) ?? ""
        tier = try CustosTierView(
            wireValue: container.decodeIfPresent(String.self, forKey: .tier)
        )
        tierLabel = try container.decodeIfPresent(String.self, forKey: .tierLabel) ?? ""
        policy = try container.decodeIfPresent(ProjectCustosPolicyView.self, forKey: .policy)
        policyUpdatedAt = try container.decodeIfPresent(String.self, forKey: .policyUpdatedAt)
        markerPath = try container.decodeIfPresent(String.self, forKey: .markerPath) ?? ""
        markerRequireRootOwner =
            try container.decodeIfPresent(Bool.self, forKey: .markerRequireRootOwner) ?? false
        markerPresent = try container.decodeIfPresent(Bool.self, forKey: .markerPresent) ?? false
        markerValid = try container.decodeIfPresent(Bool.self, forKey: .markerValid) ?? false
        markerInstallID = try container.decodeIfPresent(String.self, forKey: .markerInstallID)
        markerCreatedAt = try container.decodeIfPresent(String.self, forKey: .markerCreatedAt)
        markerEpoch = try container.decodeIfPresent(Int.self, forKey: .markerEpoch)
        gates = try container.decodeIfPresent([CustosGateRowView].self, forKey: .gates) ?? []
        warnings = try container.decodeIfPresent([String].self, forKey: .warnings) ?? []
    }

    /// Advanced is only displayed when the daemon also reports a valid
    /// root-owned marker. A contradictory response, or a daemon that does not
    /// require root ownership, is UNKNOWN, not Advanced.
    var advancedReported: Bool {
        tier == .advanced && markerPresent && markerValid && markerRequireRootOwner
    }

    var tierDisplayLabel: String {
        switch tier {
        case .advanced:
            advancedReported ? "ADVANCED" : "UNKNOWN"
        case .observer:
            "OBSERVER"
        case .unknown:
            "UNKNOWN"
        }
    }

    var markerStatusLabel: String {
        if advancedReported {
            return "Valid root-owned marker reported"
        }
        if markerValid, !markerRequireRootOwner {
            return "Marker valid but root ownership not enforced"
        }
        if markerPresent {
            return "Marker present but not valid"
        }
        return "No valid marker reported"
    }

    var markerPathLabel: String {
        let trimmed = markerPath.trimmingCharacters(in: .whitespacesAndNewlines)
        return trimmed.isEmpty ? "not reported" : trimmed
    }

    var markerInstallIDLabel: String? {
        guard let markerInstallID else { return nil }
        let trimmed = markerInstallID.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return nil }
        if trimmed.count <= 26 {
            return trimmed
        }
        return String(trimmed.prefix(23)) + "..."
    }

    var markerCreatedLabel: String? {
        markerCreatedAt.map(CustosTimestamp.display)
    }

    var markerEpochLabel: String? {
        markerEpoch.map(String.init)
    }

    var thresholdLabel: String {
        policy?.thresholdLabel ?? "--"
    }

    var observerAcknowledgementLabel: String {
        policy?.observerAcknowledgementLabel ?? "Unavailable"
    }

    /// Plain-language source of the effective policy. A nil timestamp is never
    /// presented as an explicit save.
    var policySourceLabel: String {
        if let policyUpdatedAt, !policyUpdatedAt.isEmpty {
            return "Explicit policy timestamp: \(CustosTimestamp.display(policyUpdatedAt))"
        }
        return "Built-in defaults; no explicit project CUSTOS policy timestamp was reported."
    }

    /// Plain-language marker state. It never claims Advanced unless the daemon
    /// reported both a valid marker and root ownership enforcement.
    var markerDetail: String {
        if markerValid, !markerRequireRootOwner {
            return "A marker is present and compatible, but this daemon does not require root ownership. "
                + "The app will not claim a root-owned Advanced install."
        }
        if markerPresent, !markerValid {
            return "A marker exists at \(markerPathLabel) but it is not a valid root-owned compatible marker."
        }
        return "No root-owned marker was found at \(markerPathLabel)."
    }

    func replacingPolicy(
        _ policy: ProjectCustosPolicyView,
        updatedAt: String?
    ) -> ProjectCustosStatusView {
        ProjectCustosStatusView(
            projectID: projectID,
            tier: tier,
            tierLabel: tierLabel,
            policy: policy,
            policyUpdatedAt: updatedAt,
            markerPath: markerPath,
            markerRequireRootOwner: markerRequireRootOwner,
            markerPresent: markerPresent,
            markerValid: markerValid,
            markerInstallID: markerInstallID,
            markerCreatedAt: markerCreatedAt,
            markerEpoch: markerEpoch,
            gates: gates,
            warnings: warnings
        )
    }
}

// MARK: - Draft

struct CustosPolicyDraft: Sendable, Equatable {
    var highValue: Bool
    var largePlanThresholdText: String
    var observerUnattendedAck: Bool
    /// The daemon policy this draft was seeded from. It is used only to
    /// preserve an existing acknowledgement timestamp.
    let loadedPolicy: ProjectCustosPolicyView?

    init(policy: ProjectCustosPolicyView? = nil) {
        loadedPolicy = policy
        highValue = policy?.highValue ?? false
        largePlanThresholdText = String(policy?.largePlanThreshold ?? 25)
        observerUnattendedAck = policy?.observerUnattendedAck ?? false
    }

    var largePlanThreshold: Int? {
        let trimmed = largePlanThresholdText.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return nil }
        return Int(trimmed)
    }

    var validationIssue: CustosSetupIssue? {
        guard let value = largePlanThreshold else {
            return CustosSetupIssue(
                code: "CUSTOS_THRESHOLD_INVALID",
                message: "Large-plan threshold must be a whole number between 1 and 1000.",
                hint: "Enter a value such as 25."
            )
        }
        guard (1 ... 1000).contains(value) else {
            return CustosSetupIssue(
                code: "CUSTOS_THRESHOLD_INVALID",
                message: "Large-plan threshold must be between 1 and 1000.",
                hint: "The daemon rejects values outside this range."
            )
        }
        return nil
    }

    var hasChanges: Bool {
        let loadedHighValue = loadedPolicy?.highValue ?? false
        let loadedThreshold = loadedPolicy?.largePlanThreshold ?? 25
        let loadedAck = loadedPolicy?.observerUnattendedAck ?? false
        guard let threshold = largePlanThreshold else { return true }
        return highValue != loadedHighValue
            || threshold != loadedThreshold
            || observerUnattendedAck != loadedAck
    }

    var acknowledgementWillRecordNewTimestamp: Bool {
        guard observerUnattendedAck else { return false }
        guard let loadedPolicy, loadedPolicy.observerUnattendedAck,
              loadedPolicy.acknowledgementTimestamp != nil
        else {
            return true
        }
        return false
    }

    var acknowledgementWillClear: Bool {
        !observerUnattendedAck && (loadedPolicy?.observerUnattendedAck ?? false)
    }

    /// Builds the exact wire policy. The acknowledgement timestamp is supplied
    /// by the caller so tests can verify the recorded value without a clock.
    func makePolicy(now: String) -> ProjectCustosPolicyView? {
        guard validationIssue == nil, let threshold = largePlanThreshold else { return nil }
        let ackAt: String? = if observerUnattendedAck {
            if let loadedPolicy,
               loadedPolicy.observerUnattendedAck,
               let existing = loadedPolicy.acknowledgementTimestamp
            {
                existing
            } else {
                now
            }
        } else {
            nil
        }
        return ProjectCustosPolicyView(
            highValue: highValue,
            largePlanThreshold: threshold,
            observerUnattendedAck: observerUnattendedAck,
            observerAckAt: ackAt
        )
    }
}

// MARK: - Errors

struct CustosSetupIssue: Error, Equatable, Sendable {
    let code: String
    let message: String
    var hint: String?

    init(code: String, message: String, hint: String? = nil) {
        self.code = code
        self.message = message
        self.hint = hint
    }

    var displayText: String {
        let base = "\(code) · \(message)"
        guard let hint, !hint.isEmpty else { return base }
        return "\(base) — \(hint)"
    }

    static func from(_ error: Error) -> CustosSetupIssue {
        if let issue = error as? CustosSetupIssue {
            return issue
        }
        if let core = error as? CoreError {
            switch core {
            case let .rpc(_, message, data):
                return CustosSetupIssue(
                    code: data?.objectValue?["code"]?.stringValue ?? "CUSTOS_REQUEST_FAILED",
                    message: message,
                    hint: data?.objectValue?["hint"]?.stringValue
                )
            case .notConnected, .disconnected:
                return CustosSetupIssue(
                    code: "DAEMON_UNAVAILABLE",
                    message: core.localizedDescription
                )
            case .timeout:
                return CustosSetupIssue(
                    code: "CUSTOS_REQUEST_TIMEOUT",
                    message: core.localizedDescription
                )
            default:
                break
            }
        }
        return CustosSetupIssue(
            code: "CUSTOS_REQUEST_FAILED",
            message: error.localizedDescription
        )
    }
}

// MARK: - Timestamps and copy

enum CustosTimestamp {
    static func now(_ date: Date = Date()) -> String {
        let formatter = ISO8601DateFormatter()
        formatter.formatOptions = [.withInternetDateTime]
        return formatter.string(from: date)
    }

    static func display(_ raw: String) -> String {
        let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return "--" }
        return String(trimmed.replacingOccurrences(of: "T", with: " ").prefix(19))
    }
}

enum CustosAdvancedInstall {
    /// Exact commands for an operator-run install. The app only copies this
    /// string; it never elevates, prompts for a password, or executes it.
    static let command =
        "cargo build --release -p vp-custos-root --bins && "
            + "sudo target/release/custos-install install --yes --source-dir target/release"

    static let commandContext = "Run from the VerlinPark repository root."

    static let noElevation =
        "VerlinPark never auto-elevates, never asks for an administrator password, and cannot "
            + "install root components itself. Copy the command and run it yourself in Terminal."

    static let markerNote =
        "Installation alone does not select Advanced. The daemon reports Advanced only after a "
            + "valid root-owned marker exists; the installer prints the SELFTEST-01 handoff."

    static let advancedReported =
        "The daemon reports a valid root-owned Advanced marker. This app did not verify the root "
            + "signature and cannot manage the CUSTOS ring."

    static let defaultMarkerPath =
        "/Library/Application Support/VerlinParkCustos/public/advanced.json"
}

enum CustosSetupCopy {
    static let observerWarning =
        "CUSTOS Observer is observational only: it can watch, diagnose, and notify, but it cannot "
            + "stop a runaway process or restore corrupted state. High-value work requires CUSTOS "
            + "Advanced. Unattended, scheduler, or large-plan work requires an explicit Observer "
            + "acknowledgement or Advanced."

    static let acknowledgementWarning =
        "An Observer acknowledgement adds no containment, rollback, or recovery. It records that "
            + "you accept running this work with observation only."

    static let advancedNotInstalled =
        "CUSTOS Advanced is not reported as installed with a valid root-owned marker. The app will "
            + "not claim Advanced protection."

    static let unavailable =
        "CUSTOS status is unavailable. No tier, protection, or policy is claimed."

    static let gateMatrixUnavailable = "No gate-matrix rows were reported."
}

// MARK: - Client protocol

/// Three project-scoped CUSTOS RPCs. `CoreClient` is the production
/// implementation; tests inject a fake without starting a daemon.
protocol CustosSetupRPC: Sendable {
    func projectCustosStatus(projectID: String) async throws -> ProjectCustosStatusView
    func projectCustosPolicy(projectID: String) async throws -> ProjectCustosPolicyResultView
    func setProjectCustosPolicy(
        projectID: String,
        policy: ProjectCustosPolicyView
    ) async throws -> ProjectCustosPolicyResultView
}

extension CoreClient: CustosSetupRPC {}
