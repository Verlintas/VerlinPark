import Foundation

enum CoreError: LocalizedError, Sendable {
    case invalidURL
    case notConnected
    case disconnected
    case rpc(code: Int, message: String, data: JSONValue?)
    case daemonNotFound(String)
    case timeout

    var errorDescription: String? {
        switch self {
        case .invalidURL:
            "Invalid daemon WebSocket URL."
        case .notConnected:
            "Not connected to the VerlinPark daemon."
        case .disconnected:
            "The daemon connection was closed."
        case let .rpc(_, message, _):
            message
        case let .daemonNotFound(details):
            details
        case .timeout:
            "The daemon did not respond in time."
        }
    }

    /// Stable Q3 error code carried in `error.data.code`, when present.
    var typedCode: String? {
        guard case let .rpc(_, _, data) = self, let data else { return nil }
        return data.objectValue?["code"]?.stringValue
    }

    /// Bounded hint carried in `error.data.hint`, when present.
    var typedHint: String? {
        guard case let .rpc(_, _, data) = self, let data else { return nil }
        return data.objectValue?["hint"]?.stringValue
    }
}

/// Bounded RPC timeout classes. Reads stay short so a hung daemon is visible
/// quickly; merge/land/PR/probe/replay operations legitimately take longer and
/// get a larger bounded budget instead of a false 30s failure.
enum RPCTimeouts {
    static let short: Duration = .seconds(15)
    static let standard: Duration = .seconds(30)
    static let long: Duration = .seconds(120)
    static let extended: Duration = .seconds(300)

    static func timeout(for method: String) -> Duration {
        switch method {
        case "ping", "server.info", "agent.info", "project.list", "session.list",
             "event.list", "approval.queue", "approval.list", "question.list":
            short
        case "agent.inspect":
            standard
        case "session.land", "session.pr", "forge.preflight":
            .seconds(180)
        case "agent.probe", "mcp.server.probe", "acp.agent.probe", "mcp.call",
             "remote.test.status", "remote.bootstrap.status",
             "remote.integration.status", "remote.integration.cleanup",
             "session.compact", "session.cache.warm", "session.transcript",
             "session.usage_csv", "test_cache.impact", "program.tick":
            long
        case "session.replay", "orchestration.replay", "session.diagnosis", "session.review",
             "merge_queue.resolve", "merge_queue.retry",
             "session.fork", "session.fork.merge", "session.checkpoint.restore",
             "session.context.restore", "session.checkpoint",
             "project.cleanup_worktrees", "memory.embeddings.rebuild",
             "memory.embeddings.index.rebuild", "source.embedding.reindex",
             "source.embedding.index_rebuild", "source.import", "source.reindex",
             "artifact.archive.extract", "artifact.materialize", "media.transcode",
             "update.download":
            extended
        case "agent.configure", "agent.message.send", "session.prompt", "session.steer",
             "session.defer", "session.commit", "session.discard", "session.plan_resume":
            .seconds(60)
        default:
            standard
        }
    }
}

actor CoreClient {
    private var urlSession: URLSession?
    private var socket: URLSessionWebSocketTask?
    private var pending: [String: CheckedContinuation<JSONValue, Error>] = [:]
    private var requestTimeouts: [String: Task<Void, Never>] = [:]
    private var eventGate = EventStreamGate()
    private var connectionEpoch = ConnectionEpoch()
    private var receiveTask: Task<Void, Never>?
    private var isConnected = false
    private var consecutiveTimeouts = 0
    private var disconnectHandler: (@Sendable (Error) -> Void)?
    private var eventGapHandler: (@Sendable (EventGap) -> Void)?

    func connect(to discovery: Discovery) async throws {
        disconnect()

        guard let url = URL(string: "ws://127.0.0.1:\(discovery.port)/ws") else {
            throw CoreError.invalidURL
        }

        let configuration = URLSessionConfiguration.ephemeral
        configuration.waitsForConnectivity = false
        let session = URLSession(configuration: configuration)
        let socket = session.webSocketTask(with: url)
        urlSession = session
        self.socket = socket
        socket.resume()
        let generation = connectionEpoch.advance()
        isConnected = true
        receiveTask = Task { [weak self] in
            await self?.receiveLoop(generation: generation, socket: socket)
        }

        do {
            let authResult = try await request(
                method: "auth",
                params: [
                    "token": .string(discovery.token),
                    "protocol": .number(1),
                ]
            )
            guard try authResult.decode(AuthResult.self).ok else {
                throw CoreError.rpc(
                    code: -32001,
                    message: "authentication failed",
                    data: nil
                )
            }
            _ = try await request(method: "event.subscribe", params: [:])
        } catch {
            // A failed auth/subscribe must not leave the receive task and
            // socket alive while reporting a failed connection.
            disconnect()
            throw error
        }
    }

    func disconnect() {
        // Advance before cancelling: the cancelled receive loop may still
        // deliver a close/error, and that path must be stale rather than
        // reporting a failure or scheduling a reconnect.
        connectionEpoch.advance()
        isConnected = false
        consecutiveTimeouts = 0
        socket?.cancel(with: .goingAway, reason: nil)
        socket = nil
        urlSession?.invalidateAndCancel()
        urlSession = nil
        receiveTask?.cancel()
        receiveTask = nil
        failAll(CoreError.disconnected)
        eventGate.finishCurrent()
    }

    func events() -> AsyncStream<Event> {
        AsyncStream { continuation in
            let installation = self.eventGate.install(continuation)
            for event in installation.buffered {
                continuation.yield(event)
            }
            continuation.onTermination = { @Sendable _ in
                Task {
                    await self.clearEventContinuation(generation: installation.generation)
                }
            }
        }
    }

    func setDisconnectHandler(_ handler: @escaping @Sendable (Error) -> Void) {
        disconnectHandler = handler
    }

    /// Read-only connection state for the AppModel connect state machine.
    var connectionIsEstablished: Bool {
        isConnected
    }

    /// Additive `event.gap` signal. Unknown/malformed gap payloads are dropped
    /// before reaching this callback.
    func setEventGapHandler(_ handler: @escaping @Sendable (EventGap) -> Void) {
        eventGapHandler = handler
    }

    func ping() async throws -> JSONValue {
        try await request(method: "ping", params: [:])
    }

    func serverInfo() async throws -> ServerInfo {
        try await request(method: "server.info", params: [:]).decode(ServerInfo.self)
    }

    func listProjects() async throws -> [Project] {
        try await request(method: "project.list", params: [:])
            .decode(ProjectListResult.self)
            .projects
    }

    func taskSchedulerPolicy(projectID: String) async throws -> TaskSchedulerPolicy {
        try await request(
            method: "project.task_scheduler.get",
            params: ["project_id": .string(projectID)]
        )
        .decode(TaskSchedulerPolicyResult.self)
        .policy
    }

    func setTaskSchedulerPolicy(
        projectID: String,
        policy: TaskSchedulerPolicy
    ) async throws -> TaskSchedulerPolicy {
        try await request(
            method: "project.task_scheduler.set",
            params: [
                "project_id": .string(projectID),
                "policy": .object([
                    "enabled": .bool(policy.enabled),
                    "cooldown_secs": .number(Double(policy.cooldownSecs)),
                    "dispatch_tasks": .bool(policy.dispatchTasks),
                    "include_intake": .bool(policy.includeIntake),
                    "max_intake_parallel": .number(Double(policy.maxIntakeParallel)),
                ]),
            ]
        )
        .decode(TaskSchedulerPolicyResult.self)
        .policy
    }

    func scalingPolicy(projectID: String) async throws -> ScalingPolicy {
        try await request(
            method: "scaling.policy.get",
            params: ["project_id": .string(projectID)]
        )
        .decode(ScalingPolicyResult.self)
        .policy
    }

    func setScalingPolicy(
        projectID: String,
        policy: ScalingPolicy
    ) async throws -> ScalingPolicy {
        try await request(
            method: "scaling.policy.set",
            params: [
                "project_id": .string(projectID),
                "policy": policy.jsonValue,
            ]
        )
        .decode(ScalingPolicyResult.self)
        .policy
    }

    func scalingStatus(
        projectID: String?,
        sessionID: String? = nil,
        limit: Int = 100
    ) async throws -> ScalingStatusResult {
        try await request(
            method: "scaling.status",
            params: [
                "project_id": projectID.map(JSONValue.string) ?? .null,
                "session_id": sessionID.map(JSONValue.string) ?? .null,
                "limit": .number(Double(limit)),
            ]
        )
        .decode(ScalingStatusResult.self)
    }

    func scalingPreview(sessionID: String) async throws -> ScalingPreviewResult {
        try await request(
            method: "scaling.preview",
            params: ["session_id": .string(sessionID)]
        )
        .decode(ScalingPreviewResult.self)
    }

    func intakeTasks(
        projectID: String?,
        status: String? = nil,
        limit: Int = 100
    ) async throws -> IntakeListResult {
        try await request(
            method: "intake.list",
            params: [
                "project_id": projectID.map(JSONValue.string) ?? .null,
                "status": status.map(JSONValue.string) ?? .null,
                "limit": .number(Double(limit)),
            ]
        )
        .decode(IntakeListResult.self)
    }

    func createIntakeTask(
        projectID: String,
        title: String,
        instructions: String,
        profile: String,
        kind: String?,
        priority: Int,
        writeScope: [String],
        acceptance: [String],
        deps: [String],
        tokenBudget: UInt64?,
        costBudgetUsd: Double?,
        timeBudgetSecs: UInt64?,
        maxAttempts: UInt32,
        labels: [String]
    ) async throws -> IntakeTask {
        try await request(
            method: "intake.create",
            params: [
                "project_id": .string(projectID),
                "title": .string(title),
                "instructions": .string(instructions),
                "profile": .string(profile),
                "kind": kind.map(JSONValue.string) ?? .null,
                "priority": .number(Double(priority)),
                "write_scope": .array(writeScope.map(JSONValue.string)),
                "acceptance": .array(acceptance.map(JSONValue.string)),
                "deps": .array(deps.map(JSONValue.string)),
                "token_budget": tokenBudget.map { .number(Double($0)) } ?? .null,
                "cost_budget_usd": costBudgetUsd.map { .number($0) } ?? .null,
                "time_budget_secs": timeBudgetSecs.map { .number(Double($0)) } ?? .null,
                "max_attempts": .number(Double(maxAttempts)),
                "labels": .array(labels.map(JSONValue.string)),
                "origin": .string("app"),
            ]
        )
        .decode(IntakeTask.self)
    }

    func updateIntakeTask(
        id: String,
        title: String,
        instructions: String,
        profile: String,
        kind: String?,
        priority: Int,
        writeScope: [String],
        acceptance: [String],
        deps: [String],
        tokenBudget: UInt64?,
        costBudgetUsd: Double?,
        timeBudgetSecs: UInt64?,
        maxAttempts: UInt32,
        labels: [String]
    ) async throws -> IntakeTask {
        try await request(
            method: "intake.update",
            params: [
                "id": .string(id),
                "title": .string(title),
                "instructions": .string(instructions),
                "profile": .string(profile),
                "kind": kind.map(JSONValue.string) ?? .null,
                "priority": .number(Double(priority)),
                "write_scope": .array(writeScope.map(JSONValue.string)),
                "acceptance": .array(acceptance.map(JSONValue.string)),
                "deps": .array(deps.map(JSONValue.string)),
                "token_budget": tokenBudget.map { .number(Double($0)) } ?? .null,
                "cost_budget_usd": costBudgetUsd.map { .number($0) } ?? .null,
                "time_budget_secs": timeBudgetSecs.map { .number(Double($0)) } ?? .null,
                "max_attempts": .number(Double(maxAttempts)),
                "labels": .array(labels.map(JSONValue.string)),
            ]
        )
        .decode(IntakeTask.self)
    }

    func dispatchIntakeTask(id: String) async throws -> IntakeDispatchResult {
        try await request(method: "intake.dispatch", params: ["id": .string(id)])
            .decode(IntakeDispatchResult.self)
    }

    func cancelIntakeTask(id: String) async throws -> IntakeTask {
        try await request(method: "intake.cancel", params: ["id": .string(id)])
            .decode(IntakeTask.self)
    }

    func retryIntakeTask(id: String) async throws -> IntakeTask {
        try await request(method: "intake.retry", params: ["id": .string(id)])
            .decode(IntakeTask.self)
    }

    func deleteIntakeTask(id: String) async throws -> IntakeDeleteResult {
        try await request(method: "intake.delete", params: ["id": .string(id)])
            .decode(IntakeDeleteResult.self)
    }

    func programs(
        projectID: String?,
        status: String? = nil,
        limit: Int = 100
    ) async throws -> ProgramListResult {
        try await request(
            method: "program.list",
            params: [
                "project_id": projectID.map(JSONValue.string) ?? .null,
                "status": status.map(JSONValue.string) ?? .null,
                "limit": .number(Double(limit)),
            ]
        )
        .decode(ProgramListResult.self)
    }

    func programStatus(id: String, eventLimit: Int = 50) async throws -> ProgramStatusResult {
        try await request(
            method: "program.status",
            params: [
                "program_id": .string(id),
                "event_limit": .number(Double(eventLimit)),
            ]
        )
        .decode(ProgramStatusResult.self)
    }

    func createProgram(
        projectID: String,
        goal: String,
        policy: ProgramPolicy,
        tokenBudget: UInt64?,
        costBudgetUsd: Double?,
        activate: Bool
    ) async throws -> ProjectProgram {
        try await request(
            method: "program.create",
            params: [
                "project_id": .string(projectID),
                "goal": .string(goal),
                "policy": policy.jsonValue,
                "token_budget": tokenBudget.map { .number(Double($0)) } ?? .null,
                "cost_budget_usd": costBudgetUsd.map { .number($0) } ?? .null,
                "activate": .bool(activate),
            ]
        )
        .decode(ProgramResult.self)
        .program
    }

    func updateProgram(
        id: String,
        goal: String,
        policy: ProgramPolicy,
        tokenBudget: UInt64?,
        costBudgetUsd: Double?
    ) async throws -> ProjectProgram {
        try await request(
            method: "program.update",
            params: [
                "program_id": .string(id),
                "goal": .string(goal),
                "policy": policy.jsonValue,
                "token_budget": tokenBudget.map { .number(Double($0)) } ?? .null,
                "cost_budget_usd": costBudgetUsd.map { .number($0) } ?? .null,
            ]
        )
        .decode(ProgramResult.self)
        .program
    }

    func pauseProgram(id: String, reason: String? = nil) async throws -> ProjectProgram {
        try await request(
            method: "program.pause",
            params: [
                "program_id": .string(id),
                "reason": reason.map(JSONValue.string) ?? .null,
            ]
        )
        .decode(ProgramResult.self)
        .program
    }

    func resumeProgram(id: String) async throws -> ProjectProgram {
        try await request(method: "program.resume", params: ["program_id": .string(id)])
            .decode(ProgramResult.self)
            .program
    }

    func cancelProgram(id: String, reason: String) async throws -> ProjectProgram {
        try await request(
            method: "program.cancel",
            params: [
                "program_id": .string(id),
                "reason": .string(reason),
            ]
        )
        .decode(ProgramResult.self)
        .program
    }

    func deleteProgram(id: String) async throws -> Bool {
        try await request(method: "program.delete", params: ["program_id": .string(id)])
            .decode(ProgramDeleteResult.self)
            .deleted
    }

    func createProgramMilestone(
        programID: String,
        key: String?,
        title: String,
        objective: String,
        acceptance: [String],
        deps: [String],
        priority: Int,
        maxAttempts: UInt32,
        profile: String,
        writeScope: [String],
        tokenBudget: UInt64?,
        costBudgetUsd: Double?
    ) async throws -> ProgramMilestone {
        try await request(
            method: "program.milestone.create",
            params: [
                "program_id": .string(programID),
                "key": key.map(JSONValue.string) ?? .null,
                "title": .string(title),
                "objective": .string(objective),
                "acceptance": .array(acceptance.map(JSONValue.string)),
                "deps": .array(deps.map(JSONValue.string)),
                "priority": .number(Double(priority)),
                "max_attempts": .number(Double(maxAttempts)),
                "profile": .string(profile),
                "write_scope": .array(writeScope.map(JSONValue.string)),
                "token_budget": tokenBudget.map { .number(Double($0)) } ?? .null,
                "cost_budget_usd": costBudgetUsd.map { .number($0) } ?? .null,
            ]
        )
        .decode(ProgramMilestoneResult.self)
        .milestone
    }

    func retryProgramMilestone(id: String) async throws -> ProgramMilestone {
        try await request(
            method: "program.milestone.retry",
            params: ["milestone_id": .string(id)]
        )
        .decode(ProgramMilestoneResult.self)
        .milestone
    }

    func skipProgramMilestone(id: String, reason: String? = nil) async throws -> ProgramMilestone {
        try await request(
            method: "program.milestone.skip",
            params: [
                "milestone_id": .string(id),
                "reason": reason.map(JSONValue.string) ?? .null,
            ]
        )
        .decode(ProgramMilestoneResult.self)
        .milestone
    }

    func startProgramMilestone(id: String) async throws -> ProgramMilestone {
        try await request(
            method: "program.milestone.start",
            params: ["milestone_id": .string(id)]
        )
        .decode(ProgramMilestoneResult.self)
        .milestone
    }

    func programTick(projectID: String?) async throws -> ProgramTickResult {
        try await request(
            method: "program.tick",
            params: ["project_id": projectID.map(JSONValue.string) ?? .null]
        )
        .decode(ProgramTickResult.self)
    }

    func replayProgram(id: String, repair: Bool = false) async throws -> ProgramReplayResult {
        try await request(
            method: "program.replay",
            params: [
                "program_id": .string(id),
                "repair": .bool(repair),
            ]
        )
        .decode(ProgramReplayResult.self)
    }

    func shellPolicy(projectID: String) async throws -> ShellPolicy {
        let params: [String: JSONValue] = ["project_id": .string(projectID)]
        return try await request(method: "project.shell_policy.get", params: params)
            .decode(ShellPolicyResult.self)
            .policy
    }

    func setShellPolicy(projectID: String, policy: ShellPolicy) async throws -> ShellPolicy {
        let params: [String: JSONValue] = [
            "project_id": .string(projectID),
            "policy": .object([
                "network": .string(policy.network),
                "read_deny": .array(policy.readDeny.map(JSONValue.string)),
                "restrict_home": .bool(policy.restrictHome),
                "read_jail": .bool(policy.readJail),
            ]),
        ]
        return try await request(method: "project.shell_policy.set", params: params)
            .decode(ShellPolicyResult.self)
            .policy
    }

    func integrationPolicy(projectID: String) async throws -> IntegrationPolicy {
        let params: [String: JSONValue] = ["project_id": .string(projectID)]
        return try await request(method: "project.integration_policy.get", params: params)
            .decode(IntegrationPolicyResult.self)
            .policy
    }

    func setIntegrationPolicy(
        projectID: String,
        policy: IntegrationPolicy
    ) async throws -> IntegrationPolicy {
        var policyValue: [String: JSONValue] = [
            "auto_resolve": .bool(policy.autoResolve),
            "max_auto_attempts": .number(Double(policy.maxAutoAttempts)),
        ]
        if let tokens = policy.maxResolveTokens {
            policyValue["max_resolve_tokens"] = .number(Double(tokens))
        } else {
            policyValue["max_resolve_tokens"] = .null
        }
        let params: [String: JSONValue] = [
            "project_id": .string(projectID),
            "policy": .object(policyValue),
        ]
        return try await request(method: "project.integration_policy.set", params: params)
            .decode(IntegrationPolicyResult.self)
            .policy
    }

    func daemonAgentStatus() async throws -> DaemonAgentStatus {
        try await request(method: "daemon.agent.status", params: [:])
            .decode(DaemonAgentStatus.self)
    }

    func guiTimelineAudit(projectID: String, limit: Int = 50) async throws -> GuiTimelineAuditResult {
        try await request(
            method: "gui.timeline.audit",
            params: [
                "project_id": .string(projectID),
                "limit": .number(Double(limit)),
            ]
        )
        .decode(GuiTimelineAuditResult.self)
    }

    func guiTimelineRetention(
        projectID: String,
        olderThanDays: Int? = nil
    ) async throws -> GuiTimelineRetentionResult {
        var params: [String: JSONValue] = ["project_id": .string(projectID)]
        if let olderThanDays {
            params["older_than_days"] = .number(Double(olderThanDays))
        }
        return try await request(method: "gui.timeline.retention", params: params)
            .decode(GuiTimelineRetentionResult.self)
    }

    func guiTimelinePrune(
        projectID: String,
        olderThanDays: Int?,
        limit: Int = 1000,
        dryRun: Bool,
        confirm: Bool = false
    ) async throws -> GuiTimelinePruneResult {
        var params: [String: JSONValue] = [
            "project_id": .string(projectID),
            "limit": .number(Double(limit)),
            "dry_run": .bool(dryRun),
            "confirm": .bool(confirm),
        ]
        if let olderThanDays {
            params["older_than_days"] = .number(Double(olderThanDays))
        }
        return try await request(method: "gui.timeline.prune", params: params)
            .decode(GuiTimelinePruneResult.self)
    }

    func guiStatus(projectID: String?) async throws -> GuiStatusResult {
        var params: [String: JSONValue] = [:]
        if let projectID {
            params["project_id"] = .string(projectID)
        }
        return try await request(method: "gui.status", params: params)
            .decode(GuiStatusResult.self)
    }

    func guiTimeline(sessionID: String?, limit: Int = 100) async throws -> GuiTimelineResult {
        var params: [String: JSONValue] = ["limit": .number(Double(limit))]
        if let sessionID {
            params["session_id"] = .string(sessionID)
        }
        return try await request(method: "gui.timeline", params: params)
            .decode(GuiTimelineResult.self)
    }

    func releaseComputerLease(leaseID: String) async throws -> Bool {
        try await request(
            method: "computer.leases.release",
            params: ["lease_id": .string(leaseID)]
        )
        .decode(ComputerLeaseReleaseResult.self)
        .released
    }

    func guiPolicy(projectID: String) async throws -> GuiPolicy {
        let params: [String: JSONValue] = ["project_id": .string(projectID)]
        return try await request(method: "gui.policy.get", params: params)
            .decode(GuiPolicyResult.self)
            .policy
    }

    func setGuiPolicy(projectID: String, policy: GuiPolicy) async throws -> GuiPolicy {
        let params: [String: JSONValue] = [
            "project_id": .string(projectID),
            "policy": .object([
                "grace_secs": .number(Double(policy.graceSecs)),
                "wait_ms": .number(Double(policy.waitMs)),
                "status_ttl_secs": .number(Double(policy.statusTtlSecs)),
                "sensitive_mode": .string(policy.sensitiveMode.rawValue),
                "sensitive_bundles": .array(policy.sensitiveBundles.map(JSONValue.string)),
                "sensitive_titles": .array(policy.sensitiveTitles.map(JSONValue.string)),
            ]),
        ]
        return try await request(method: "gui.policy.set", params: params)
            .decode(GuiPolicyResult.self)
            .policy
    }

    func addProject(root: String, name: String?) async throws -> Project {
        let params: [String: JSONValue] = [
            "root": .string(root),
            "name": name.map(JSONValue.string) ?? .null,
        ]
        return try await request(method: "project.add", params: params)
            .decode(Project.self)
    }

    /// Remove an empty project entry. The daemon refuses when the project has
    /// sessions, identities, workspaces, or intake tasks.
    func removeProject(projectID: String) async throws {
        _ = try await request(
            method: "project.remove",
            params: [
                "project_id": .string(projectID),
                "confirm": .bool(true),
            ]
        )
    }

    func listSessions(projectID: String?) async throws -> [Session] {
        let params: [String: JSONValue] = [
            "project_id": projectID.map(JSONValue.string) ?? .null,
        ]
        return try await request(method: "session.list", params: params)
            .decode(SessionListResult.self)
            .sessions
    }

    func createSession(
        projectID: String,
        goal: String,
        tokenBudget: Int?,
        costBudgetUSD: Double? = nil,
        timeBudgetSecs: Int? = nil,
        priority: Int = 0,
        unlimited: Bool = false,
        budgetMode: BudgetMode? = nil,
        autoBudget: AutoBudgetPolicy? = nil
    ) async throws -> Session {
        var params: [String: JSONValue] = [
            "project_id": .string(projectID),
            "goal": .string(goal),
            "priority": .number(Double(priority)),
            "unlimited": .bool(unlimited),
        ]
        if let budgetMode {
            params["budget_mode"] = .string(budgetMode.rawValue)
        }
        if let autoBudget {
            params["auto_budget"] = try jsonValue(autoBudget)
        }
        if !unlimited, !(budgetMode?.isAuto ?? false) {
            if let tokenBudget, tokenBudget > 0 {
                params["token_budget"] = .number(Double(tokenBudget))
            }
            if let costBudgetUSD, costBudgetUSD > 0 {
                params["cost_budget_usd"] = .number(costBudgetUSD)
            }
            if let timeBudgetSecs, timeBudgetSecs > 0 {
                params["time_budget_secs"] = .number(Double(timeBudgetSecs))
            }
        }
        return try await request(method: "session.create", params: params)
            .decode(Session.self)
    }

    func setSessionUnlimited(
        sessionID: String,
        unlimited: Bool
    ) async throws -> SetSessionBudgetResult {
        try await request(
            method: "session.budget.set",
            params: [
                "session_id": .string(sessionID),
                "unlimited": .bool(unlimited),
            ]
        )
        .decode(SetSessionBudgetResult.self)
    }

    // MARK: Auto budget

    func sessionBudget(sessionID: String) async throws -> SessionBudgetStatus {
        try await request(
            method: "session.budget.get",
            params: ["session_id": .string(sessionID)]
        )
        .decode(SessionBudgetStatus.self)
    }

    func sessionBudgetForecast(
        sessionID: String
    ) async throws -> SessionBudgetForecastResult {
        try await request(
            method: "session.budget.forecast",
            params: ["session_id": .string(sessionID)]
        )
        .decode(SessionBudgetForecastResult.self)
    }

    func setSessionBudget(
        _ params: SetSessionBudgetParams
    ) async throws -> SetSessionBudgetResult {
        try await request(
            method: "session.budget.set",
            params: params.requestObject()
        )
        .decode(SetSessionBudgetResult.self)
    }

    func projectAutoBudget(projectID: String) async throws -> AutoBudgetPolicyResult {
        try await request(
            method: "project.auto_budget.get",
            params: ["project_id": .string(projectID)]
        )
        .decode(AutoBudgetPolicyResult.self)
    }

    func setProjectAutoBudget(
        projectID: String,
        policy: AutoBudgetPolicy
    ) async throws -> AutoBudgetPolicyResult {
        try await request(
            method: "project.auto_budget.set",
            params: [
                "project_id": .string(projectID),
                "policy": jsonValue(policy),
            ]
        )
        .decode(AutoBudgetPolicyResult.self)
    }

    /// Read-only project Run Contract defaults. `updated_at` is absent when the
    /// daemon is reporting built-in defaults rather than an explicit policy.
    func projectRunPolicy(projectID: String) async throws -> ProjectRunPolicyResultView {
        try await request(
            method: "project.run_policy.get",
            params: ["project_id": .string(projectID)]
        )
        .decode(ProjectRunPolicyResultView.self)
    }

    /// Explicit operator save. The daemon validates the policy and returns the
    /// authoritative result; the client never assumes the save succeeded.
    func setProjectRunPolicy(
        projectID: String,
        policy: ProjectRunPolicyView
    ) async throws -> ProjectRunPolicyResultView {
        try await request(
            method: "project.run_policy.set",
            params: [
                "project_id": .string(projectID),
                "policy": jsonValue(policy),
            ]
        )
        .decode(ProjectRunPolicyResultView.self)
    }

    /// Read-only project CUSTOS tier, policy, marker state, and gate matrix.
    func projectCustosStatus(projectID: String) async throws -> ProjectCustosStatusView {
        try await request(
            method: "project.custos.status",
            params: ["project_id": .string(projectID)]
        )
        .decode(ProjectCustosStatusView.self)
    }

    func projectCustosPolicy(projectID: String) async throws -> ProjectCustosPolicyResultView {
        try await request(
            method: "project.custos_policy.get",
            params: ["project_id": .string(projectID)]
        )
        .decode(ProjectCustosPolicyResultView.self)
    }

    /// Explicit operator save. The app never relaxes the gate locally; it
    /// refreshes the daemon-reported status after this call.
    func setProjectCustosPolicy(
        projectID: String,
        policy: ProjectCustosPolicyView
    ) async throws -> ProjectCustosPolicyResultView {
        try await request(
            method: "project.custos_policy.set",
            params: [
                "project_id": .string(projectID),
                "policy": jsonValue(policy),
            ]
        )
        .decode(ProjectCustosPolicyResultView.self)
    }

    /// Read-only daemon-wide CUSTOS receipt mirror status. `verify` returns the
    /// same shape but is not called here; this card never mutates or repairs.
    func custosReceiptsStatus() async throws -> CustosReceiptMirrorStatusView {
        try await request(method: "custos.receipts.status", params: [:])
            .decode(CustosReceiptMirrorStatusView.self)
    }

    /// Bounded newest-first receipts. The daemon caps the limit at 500 and
    /// rejects unknown status filters; the card asks for a small read window.
    func custosReceiptsList(
        limit: Int = 20,
        status: String? = nil
    ) async throws -> [CustosActionReceiptView] {
        var params: [String: JSONValue] = [
            "limit": .number(Double(max(1, min(500, limit)))),
        ]
        if let status, !status.isEmpty {
            params["status"] = .string(status)
        }
        return try await request(method: "custos.receipts.list", params: params)
            .decode(CustosReceiptListResultView.self)
            .receipts
    }

    /// Bounded imported evidence bundles, newest first. This is a read-only
    /// list; import and prune stay explicit CLI operations. The daemon clamps
    /// the limit to 1…500.
    func custosReceiptsImportedList(
        limit: Int = CustosImportedReceiptWindow.limit
    ) async throws -> [CustosImportedReceiptBundleView] {
        try await request(
            method: "custos.receipts.imported.list",
            params: [
                "limit": .number(Double(CustosImportedReceiptWindow.clamp(limit))),
            ]
        )
        .decode(CustosImportedReceiptBundleListResultView.self)
        .bundles
    }

    func checkpointSession(sessionID: String, label: String?) async throws -> SessionCheckpoint {
        try await request(
            method: "session.checkpoint",
            params: [
                "session_id": .string(sessionID),
                "label": label.map(JSONValue.string) ?? .null,
            ]
        )
        .decode(SessionCheckpoint.self)
    }

    func listCheckpoints(sessionID: String) async throws -> [SessionCheckpoint] {
        try await request(
            method: "session.checkpoints",
            params: ["session_id": .string(sessionID)]
        )
        .decode(SessionCheckpointListResult.self)
        .checkpoints
    }

    func restoreCheckpoint(
        sessionID: String,
        checkpointID: String
    ) async throws -> SessionCheckpointRestoreResult {
        try await request(
            method: "session.checkpoint.restore",
            params: [
                "session_id": .string(sessionID),
                "checkpoint_id": .string(checkpointID),
            ]
        )
        .decode(SessionCheckpointRestoreResult.self)
    }

    func checkpointDiff(
        sessionID: String,
        checkpointID: String
    ) async throws -> SessionCheckpointDiffResult {
        try await request(
            method: "session.checkpoint.diff",
            params: [
                "session_id": .string(sessionID),
                "checkpoint_id": .string(checkpointID),
            ]
        )
        .decode(SessionCheckpointDiffResult.self)
    }

    func checkpointStats(sessionID: String) async throws -> SessionCheckpointStatsResult {
        try await request(
            method: "session.checkpoint.stats",
            params: ["session_id": .string(sessionID)]
        )
        .decode(SessionCheckpointStatsResult.self)
    }

    func deleteCheckpoint(
        sessionID: String,
        checkpointID: String
    ) async throws -> SessionCheckpointDeleteResult {
        try await request(
            method: "session.checkpoint.delete",
            params: [
                "session_id": .string(sessionID),
                "checkpoint_id": .string(checkpointID),
            ]
        )
        .decode(SessionCheckpointDeleteResult.self)
    }

    func pruneCheckpoints(
        sessionID: String,
        olderThanDays: Int?,
        keepLatest: Int?,
        dryRun: Bool
    ) async throws -> SessionCheckpointPruneResult {
        try await request(
            method: "session.checkpoint.prune",
            params: [
                "session_id": .string(sessionID),
                "older_than_days": olderThanDays.map { .number(Double($0)) } ?? .null,
                "keep_latest": keepLatest.map { .number(Double($0)) } ?? .null,
                "dry_run": .bool(dryRun),
            ]
        )
        .decode(SessionCheckpointPruneResult.self)
    }

    func mergeFork(
        sourceSessionID: String,
        forkSessionID: String
    ) async throws -> SessionMergeForkResult {
        try await request(
            method: "session.fork.merge",
            params: [
                "source_session_id": .string(sourceSessionID),
                "fork_session_id": .string(forkSessionID),
            ]
        )
        .decode(SessionMergeForkResult.self)
    }

    func downloadUpdate(repo: String? = nil) async throws -> UpdateDownloadResult {
        try await request(
            method: "update.download",
            params: ["repo": repo.map(JSONValue.string) ?? .null]
        )
        .decode(UpdateDownloadResult.self)
    }

    func checkForUpdates(repo: String? = nil) async throws -> UpdateCheckResult {
        try await request(
            method: "update.check",
            params: ["repo": repo.map(JSONValue.string) ?? .null]
        )
        .decode(UpdateCheckResult.self)
    }

    func backupStatus() async throws -> BackupStatusResult {
        try await request(method: "backup.status", params: [:])
            .decode(BackupStatusResult.self)
    }

    func listModelPresets() async throws -> [ModelPreset] {
        try await request(method: "model.preset.list", params: [:])
            .decode(ModelPresetListResult.self)
            .presets
    }

    func createModelPreset(
        name: String,
        provider: String,
        model: String,
        contextWindow: Int?,
        inputPrice: Double?,
        outputPrice: Double?,
        notes: String
    ) async throws -> ModelPreset {
        try await request(
            method: "model.preset.create",
            params: [
                "name": .string(name),
                "provider": .string(provider),
                "model": .string(model),
                "context_window": contextWindow.map { .number(Double($0)) } ?? .null,
                "input_usd_per_million": inputPrice.map(JSONValue.number) ?? .null,
                "output_usd_per_million": outputPrice.map(JSONValue.number) ?? .null,
                "notes": .string(notes),
            ]
        )
        .decode(ModelPreset.self)
    }

    func updateModelPreset(
        id: String,
        name: String,
        provider: String,
        model: String,
        contextWindow: Int?,
        inputPrice: Double?,
        outputPrice: Double?,
        notes: String
    ) async throws -> ModelPreset {
        try await request(
            method: "model.preset.update",
            params: [
                "id": .string(id),
                "name": .string(name),
                "provider": .string(provider),
                "model": .string(model),
                "context_window": contextWindow.map { .number(Double($0)) } ?? .null,
                "input_usd_per_million": inputPrice.map(JSONValue.number) ?? .null,
                "output_usd_per_million": outputPrice.map(JSONValue.number) ?? .null,
                "notes": .string(notes),
            ]
        )
        .decode(ModelPreset.self)
    }

    func deleteModelPreset(id: String) async throws -> DeleteModelPresetResult {
        try await request(method: "model.preset.delete", params: ["id": .string(id)])
            .decode(DeleteModelPresetResult.self)
    }

    func dashboardSnapshot(projectID: String?) async throws -> DashboardResult {
        try await request(
            method: "dashboard.snapshot",
            params: ["project_id": projectID.map(JSONValue.string) ?? .null]
        )
        .decode(DashboardResult.self)
    }

    func projectForkForest(projectID: String) async throws -> ProjectForkForestResult {
        try await request(
            method: "project.fork.forest",
            params: ["project_id": .string(projectID)]
        )
        .decode(ProjectForkForestResult.self)
    }

    func auditProjectForks(projectID: String) async throws -> ForkAuditResult {
        try await request(
            method: "project.fork.audit",
            params: ["project_id": .string(projectID)]
        )
        .decode(ForkAuditResult.self)
    }

    func repairProjectForks(projectID: String) async throws -> ForkRepairResult {
        try await request(
            method: "project.fork.repair",
            params: ["project_id": .string(projectID)]
        )
        .decode(ForkRepairResult.self)
    }

    func sessionForkTree(sessionID: String) async throws -> SessionForkTreeResult {
        try await request(
            method: "session.fork.tree",
            params: ["session_id": .string(sessionID)]
        )
        .decode(SessionForkTreeResult.self)
    }

    func sessionLineage(sessionID: String) async throws -> SessionLineageResult {
        try await request(
            method: "session.lineage",
            params: ["session_id": .string(sessionID)]
        )
        .decode(SessionLineageResult.self)
    }

    func compareSessions(
        sessionID: String,
        otherSessionID: String
    ) async throws -> SessionCompareResult {
        try await request(
            method: "session.compare",
            params: [
                "session_id": .string(sessionID),
                "other_session_id": .string(otherSessionID),
            ]
        )
        .decode(SessionCompareResult.self)
    }

    func forkSession(
        sessionID: String,
        checkpointID: String?,
        goal: String?
    ) async throws -> SessionForkResult {
        try await request(
            method: "session.fork",
            params: [
                "session_id": .string(sessionID),
                "checkpoint_id": checkpointID.map(JSONValue.string) ?? .null,
                "goal": goal.map(JSONValue.string) ?? .null,
            ]
        )
        .decode(SessionForkResult.self)
    }

    func compactSession(sessionID: String) async throws -> SessionCompactResult {
        try await request(
            method: "session.compact",
            params: ["session_id": .string(sessionID)]
        )
        .decode(SessionCompactResult.self)
    }

    func contextStatus(sessionID: String) async throws -> SessionContextStatus {
        try await request(
            method: "session.context",
            params: ["session_id": .string(sessionID)]
        )
        .decode(SessionContextStatus.self)
    }

    func contextCheckpoints(
        sessionID: String,
        limit: Int? = nil
    ) async throws -> ContextCheckpointListResult {
        try await request(
            method: "session.context.checkpoints",
            params: [
                "session_id": .string(sessionID),
                "limit": limit.map { .number(Double($0)) } ?? .null,
            ]
        )
        .decode(ContextCheckpointListResult.self)
    }

    func contextCheckpointDetail(
        sessionID: String,
        checkpointID: String
    ) async throws -> ContextCheckpointDetailResult {
        try await request(
            method: "session.context.checkpoint.detail",
            params: [
                "session_id": .string(sessionID),
                "checkpoint_id": .string(checkpointID),
            ]
        )
        .decode(ContextCheckpointDetailResult.self)
    }

    func createContextCheckpoint(
        sessionID: String,
        label: String?
    ) async throws -> ContextCheckpoint {
        try await request(
            method: "session.context.checkpoint",
            params: [
                "session_id": .string(sessionID),
                "label": label.map(JSONValue.string) ?? .null,
            ]
        )
        .decode(ContextCheckpoint.self)
    }

    func restoreContextCheckpoint(
        sessionID: String,
        checkpointID: String,
        force: Bool
    ) async throws -> ContextRestoreResult {
        try await request(
            method: "session.context.restore",
            params: [
                "session_id": .string(sessionID),
                "checkpoint_id": .string(checkpointID),
                "force": .bool(force),
            ]
        )
        .decode(ContextRestoreResult.self)
    }

    func deleteContextCheckpoint(
        sessionID: String,
        checkpointID: String
    ) async throws -> ContextCheckpointDeleteResult {
        try await request(
            method: "session.context.checkpoint.delete",
            params: [
                "session_id": .string(sessionID),
                "checkpoint_id": .string(checkpointID),
            ]
        )
        .decode(ContextCheckpointDeleteResult.self)
    }

    func pruneContextCheckpoints(
        sessionID: String,
        olderThanDays: Int?,
        keepLatest: Int?,
        dryRun: Bool
    ) async throws -> ContextCheckpointPruneResult {
        try await request(
            method: "session.context.checkpoint.prune",
            params: [
                "session_id": .string(sessionID),
                "older_than_days": olderThanDays.map { .number(Double($0)) } ?? .null,
                "keep_latest": keepLatest.map { .number(Double($0)) } ?? .null,
                "dry_run": .bool(dryRun),
            ]
        )
        .decode(ContextCheckpointPruneResult.self)
    }

    func contextCheckpointPolicy(projectID: String) async throws -> ContextCheckpointPolicyResult {
        try await request(
            method: "session.context.policy",
            params: ["project_id": .string(projectID)]
        )
        .decode(ContextCheckpointPolicyResult.self)
    }

    func setContextCheckpointPolicy(
        projectID: String,
        policy: ContextCheckpointPolicy
    ) async throws -> ContextCheckpointPolicyResult {
        try await request(
            method: "session.context.policy.set",
            params: [
                "project_id": .string(projectID),
                "policy": .object([
                    "enabled": .bool(policy.enabled),
                    "max_checkpoints": .number(Double(policy.maxCheckpoints)),
                    "max_age_days": .number(Double(policy.maxAgeDays)),
                ]),
            ]
        )
        .decode(ContextCheckpointPolicyResult.self)
    }

    func sessionProgress(
        sessionID: String,
        planRevision: Int? = nil,
        limit: Int = 64
    ) async throws -> ProgressLedger {
        var params: [String: JSONValue] = [
            "session_id": .string(sessionID),
            "limit": .number(Double(max(1, min(256, limit)))),
        ]
        if let planRevision {
            params["plan_revision"] = .number(Double(max(0, planRevision)))
        }
        return try await request(method: "session.progress", params: params)
            .decode(ProgressLedger.self)
    }

    func reportProgress(
        sessionID: String,
        round: JSONValue
    ) async throws -> ProgressLedger {
        try await request(
            method: "session.progress.report",
            params: ["session_id": .string(sessionID), "round": round]
        )
        .decode(ProgressLedger.self)
    }

    func a2aStatus() async throws -> A2AStatus {
        try await request(method: "a2a.status", params: [:]).decode(A2AStatus.self)
    }

    func a2aTasks(limit: Int = 50, state: String? = nil) async throws -> A2ATaskListResult {
        var params: [String: JSONValue] = [
            "limit": .number(Double(max(1, min(200, limit)))),
        ]
        if let state, !state.isEmpty {
            params["state"] = .string(state)
        }
        return try await request(method: "a2a.tasks", params: params)
            .decode(A2ATaskListResult.self)
    }

    func a2aStart(approved: Bool, policy: A2APolicy) async throws -> A2AStartResult {
        try await request(
            method: "a2a.start",
            params: ["approved": .bool(approved), "policy": policy.jsonValue]
        )
        .decode(A2AStartResult.self)
    }

    func a2aStop(reason: String? = nil) async throws -> A2AStatus {
        var params: [String: JSONValue] = [:]
        if let reason, !reason.isEmpty {
            params["reason"] = .string(reason)
        }
        return try await request(method: "a2a.stop", params: params)
            .decode(A2AStatus.self)
    }

    func sessionCache(sessionID: String) async throws -> SessionCacheStatus {
        try await request(
            method: "session.cache",
            params: ["session_id": .string(sessionID)]
        )
        .decode(SessionCacheStatus.self)
    }

    func sessionCacheCalls(
        sessionID: String,
        limit: Int = 20,
        role: String? = nil,
        missReason: String? = nil,
        includeWarm: Bool = false
    ) async throws -> SessionCacheCallsResult {
        var params: [String: JSONValue] = [
            "session_id": .string(sessionID),
            "limit": .number(Double(max(1, min(100, limit)))),
            "include_warm": .bool(includeWarm),
        ]
        if let role {
            params["role"] = .string(role)
        }
        if let missReason {
            params["miss_reason"] = .string(missReason)
        }
        return try await request(method: "session.cache.calls", params: params)
            .decode(SessionCacheCallsResult.self)
    }

    func sessionInstructions(
        sessionID: String,
        agentID: String? = nil
    ) async throws -> SessionInstructionsReport {
        var params: [String: JSONValue] = ["session_id": .string(sessionID)]
        if let agentID {
            params["agent_id"] = .string(agentID)
        }
        return try await request(
            method: "session.instructions",
            params: params
        )
        .decode(SessionInstructionsReport.self)
    }

    func sessionContract(
        sessionID: String,
        taskID: String? = nil
    ) async throws -> SessionContractReport {
        var params: [String: JSONValue] = ["session_id": .string(sessionID)]
        if let taskID {
            params["task_id"] = .string(taskID)
        }
        return try await request(
            method: "session.contract",
            params: params
        )
        .decode(SessionContractReport.self)
    }

    func sessionEffects(
        sessionID: String,
        taskID: String? = nil,
        limit: Int = 100,
        includeSettled: Bool = true
    ) async throws -> SessionEffectsReport {
        var params: [String: JSONValue] = [
            "session_id": .string(sessionID),
            "limit": .number(Double(limit)),
            "include_settled": .bool(includeSettled),
        ]
        if let taskID {
            params["task_id"] = .string(taskID)
        }
        return try await request(method: "session.effects", params: params)
            .decode(SessionEffectsReport.self)
    }

    func sessionResources(sessionID: String) async throws -> ResourceSnapshotView {
        try await request(
            method: "session.resources",
            params: ["session_id": .string(sessionID)]
        )
        .decode(ResourceSnapshotView.self)
    }

    func sessionReadiness(sessionID: String) async throws -> ReadinessSnapshotView {
        try await request(
            method: "session.readiness",
            params: ["session_id": .string(sessionID)]
        )
        .decode(ReadinessSnapshotView.self)
    }

    /// Read-only R3 allocation preview: envelopes, feasibility, task forecasts,
    /// recommendations, metareasoning, and calibration. Nothing here mutates a
    /// budget, task envelope, model, or route.
    func sessionAllocation(sessionID: String) async throws -> AllocationPreviewView {
        try await request(
            method: "session.allocation",
            params: ["session_id": .string(sessionID)]
        )
        .decode(AllocationPreviewView.self)
    }

    /// Read-only R4 trade-off/quality view: profile frontier, delivery review,
    /// and calibrated confidence. The client never selects a profile.
    func sessionTradeoffs(sessionID: String) async throws -> TradeoffView {
        try await request(
            method: "session.tradeoffs",
            params: ["session_id": .string(sessionID)]
        )
        .decode(TradeoffView.self)
    }

    /// Read-only `session.review` evidence packet. The patch body is never
    /// requested (`include_patch` is always false); the packet is bounded
    /// evidence, not an approval, Verifier verdict, merge, or shipping record.
    func sessionReview(sessionID: String) async throws -> SessionReviewResultView {
        try await request(
            method: "session.review",
            params: [
                "session_id": .string(sessionID),
                "include_patch": .bool(false),
            ]
        )
        .decode(SessionReviewResultView.self)
    }

    func sessionDelivery(sessionID: String) async throws -> SessionDeliveryResultView {
        try await request(
            method: "session.delivery",
            params: ["session_id": .string(sessionID)]
        )
        .decode(SessionDeliveryResultView.self)
    }

    /// One explicit partial-delivery record. The daemon refuses a non-confirm
    /// request, running/queued or imported sessions, empty deliveries, and
    /// already-complete merged sessions. This never commits, merges, approves,
    /// or resumes anything.
    func recordPartialDelivery(
        sessionID: String,
        summary: String?,
        remainingWork: [String],
        recordedBy: String?
    ) async throws -> PartialDeliveryResultView {
        var params: [String: JSONValue] = [
            "session_id": .string(sessionID),
            "confirm": .bool(true),
            "remaining_work": .array(remainingWork.map { .string($0) }),
        ]
        params["summary"] = summary.map { .string($0) } ?? .null
        params["recorded_by"] = recordedBy.map { .string($0) } ?? .null
        return try await request(method: "session.delivery.partial", params: params)
            .decode(PartialDeliveryResultView.self)
    }

    /// One explicit additive top-up. The daemon clamps to existing hard caps
    /// and never selects Unlimited. `resume` only asks the daemon to resume a
    /// paused/failed/cancelled session after the increment; it does not bypass
    /// approvals, verification, or integration.
    func topUpSessionResources(
        sessionID: String,
        addTokens: UInt64?,
        addCostUSD: Double?,
        addTimeSecs: UInt64?,
        resume: Bool,
        reason: String? = nil
    ) async throws -> TopUpSessionResourcesResult {
        var params: [String: JSONValue] = [
            "session_id": .string(sessionID),
            "resume": .bool(resume),
        ]
        if let addTokens {
            params["add_tokens"] = .number(Double(addTokens))
        }
        if let addCostUSD {
            params["add_cost_usd"] = .number(addCostUSD)
        }
        if let addTimeSecs {
            params["add_time_secs"] = .number(Double(addTimeSecs))
        }
        if let reason, !reason.isEmpty {
            params["reason"] = .string(String(reason.prefix(200)))
        }
        return try await request(method: "session.resources.top_up", params: params)
            .decode(TopUpSessionResourcesResult.self)
    }

    /// Read-only eligibility/status for the completion-reserve rescue. `active`
    /// and `eligible` are daemon authority; this client never infers either.
    func rescueStatus(sessionID: String) async throws -> RescueStatusView {
        try await request(
            method: "session.rescue.status",
            params: ["session_id": .string(sessionID)]
        )
        .decode(RescueStatusView.self)
    }

    /// One explicit rescue grant. `confirm` is always true and the daemon
    /// revalidates eligibility. This never adds budget, removes a cap, or
    /// resumes the session automatically.
    func grantRescue(
        sessionID: String,
        reason: String?,
        recordedBy: String?
    ) async throws -> RescueResultView {
        var params: [String: JSONValue] = [
            "session_id": .string(sessionID),
            "confirm": .bool(true),
        ]
        params["reason"] = RescueGrantView.normalizedReason(reason).map { .string($0) } ?? .null
        params["recorded_by"] =
            RescueGrantView.normalizedRecordedBy(recordedBy).map { .string($0) } ?? .null
        return try await request(method: "session.rescue", params: params)
            .decode(RescueResultView.self)
    }

    func runContract(sessionID: String) async throws -> RunContractView {
        try await request(
            method: "session.run_contract.get",
            params: ["session_id": .string(sessionID)]
        )
        .decode(RunContractView.self)
    }

    func setRunContract(
        sessionID: String,
        profile: RunProfile,
        completionReserveRatio: Double? = nil,
        attentionCap: UInt32? = nil
    ) async throws -> RunContractView {
        var params: [String: JSONValue] = [
            "session_id": .string(sessionID),
            "profile": .string(profile.rawValue),
        ]
        if let completionReserveRatio {
            params["completion_reserve_ratio"] = .number(completionReserveRatio)
        }
        if let attentionCap {
            params["attention_cap"] = .number(Double(attentionCap))
        }
        return try await request(method: "session.run_contract.set", params: params)
            .decode(RunContractView.self)
    }

    func sessionGates(
        sessionID: String,
        state: String? = nil,
        limit: Int = 100
    ) async throws -> SessionGatesReport {
        var params: [String: JSONValue] = [
            "session_id": .string(sessionID),
            "limit": .number(Double(limit)),
        ]
        if let state {
            params["state"] = .string(state)
        }
        return try await request(method: "gate.list", params: params)
            .decode(SessionGatesReport.self)
    }

    /// Compare the stored plan/run runtime snapshot with the current daemon.
    func sessionCompatibility(
        sessionID: String,
        runID: String? = nil
    ) async throws -> CompatibilityReportView {
        var params: [String: JSONValue] = ["session_id": .string(sessionID)]
        if let runID {
            params["run_id"] = .string(runID)
        }
        return try await request(method: "session.compatibility", params: params)
            .decode(CompatibilityReportView.self)
    }

    /// Read-only failure attribution and bounded provenance diagnosis. The
    /// daemon owns the graph and earliest-claim decision; this method never
    /// retries, cancels, merges, or reassigns anything.
    func sessionDiagnosis(
        sessionID: String,
        targetTaskID: String? = nil,
        limit: Int? = nil,
        includeGraph: Bool = false
    ) async throws -> SessionDiagnosisReport {
        var params: [String: JSONValue] = [
            "session_id": .string(sessionID),
            "include_graph": .bool(includeGraph),
            "record": .bool(false),
        ]
        if let targetTaskID {
            params["target_task_id"] = .string(targetTaskID)
        }
        if let limit {
            params["limit"] = .number(Double(limit))
        }
        return try await request(method: "session.diagnosis", params: params)
            .decode(SessionDiagnosisReport.self)
    }

    /// Bounded ledger of explicitly recorded diagnosis snapshots.
    func sessionAttributions(
        sessionID: String,
        limit: Int? = nil
    ) async throws -> SessionAttributionsReport {
        var params: [String: JSONValue] = ["session_id": .string(sessionID)]
        if let limit {
            params["limit"] = .number(Double(limit))
        }
        return try await request(method: "session.attributions", params: params)
            .decode(SessionAttributionsReport.self)
    }

    /// Explicit approval-classified plan migration. The daemon revalidates the
    /// stored plan; the client sends only the acknowledgement and reason.
    func migratePlan(
        sessionID: String,
        reason: String? = nil,
        expectedRevision: Int? = nil,
        approvedBy: String? = nil
    ) async throws -> PlanMigrateResultView {
        var params: [String: JSONValue] = [
            "session_id": .string(sessionID),
            "approved": .bool(true),
        ]
        if let reason {
            params["reason"] = .string(reason)
        }
        if let expectedRevision {
            params["expected_revision"] = .number(Double(expectedRevision))
        }
        if let approvedBy {
            params["approved_by"] = .string(approvedBy)
        }
        return try await request(method: "plan.migrate", params: params)
            .decode(PlanMigrateResultView.self)
    }

    /// Read-only deterministic controller replay. Never used as verification or
    /// merge evidence.
    func orchestrationReplay(
        sessionID: String,
        limit: Int = 200
    ) async throws -> ControllerReplayReportView {
        let params: [String: JSONValue] = [
            "session_id": .string(sessionID),
            "limit": .number(Double(limit)),
        ]
        return try await request(method: "orchestration.replay", params: params)
            .decode(ControllerReplayReportView.self)
    }

    func reconcileEffect(
        effectID: String,
        sessionID: String? = nil,
        decision: String,
        sha256: String? = nil,
        commit: String? = nil,
        externalID: String? = nil,
        httpStatus: Int? = nil,
        note: String? = nil,
        operatorName: String? = nil
    ) async throws -> EffectReconcileResponse {
        var evidence: [String: JSONValue] = [:]
        if let sha256 {
            evidence["sha256"] = .string(sha256)
        }
        if let commit {
            evidence["commit"] = .string(commit)
        }
        if let externalID {
            evidence["external_id"] = .string(externalID)
        }
        if let httpStatus {
            evidence["http_status"] = .number(Double(httpStatus))
        }
        if let note {
            evidence["note"] = .string(note)
        }
        var params: [String: JSONValue] = [
            "effect_id": .string(effectID),
            "decision": .string(decision),
            "evidence": .object(evidence),
        ]
        if let sessionID {
            params["session_id"] = .string(sessionID)
        }
        if let operatorName {
            params["operator"] = .string(operatorName)
        }
        return try await request(method: "effect.reconcile", params: params)
            .decode(EffectReconcileResponse.self)
    }

    func effectPolicy(projectID: String) async throws -> SessionEffectPolicySummary {
        let response = try await request(
            method: "project.effect_policy.get",
            params: ["project_id": .string(projectID)]
        )
        return try response.decode(EffectPolicyEnvelope.self).policy
    }

    func otelStatus(projectID: String, sessionID: String?) async throws -> OtelStatusReport {
        var params: [String: JSONValue] = ["project_id": .string(projectID)]
        if let sessionID {
            params["session_id"] = .string(sessionID)
        }
        return try await request(method: "telemetry.otel.status", params: params)
            .decode(OtelStatusReport.self)
    }

    func otelPolicy(projectID: String) async throws -> OtelPolicyEnvelope {
        try await request(
            method: "project.otel_policy.get",
            params: ["project_id": .string(projectID)]
        )
        .decode(OtelPolicyEnvelope.self)
    }

    func setOtelPolicy(projectID: String, policy: OtelPolicy) async throws -> OtelPolicyEnvelope {
        let encoded = try JSONEncoder().encode(policy)
        let value = try JSONDecoder().decode(JSONValue.self, from: encoded)
        return try await request(
            method: "project.otel_policy.set",
            params: ["project_id": .string(projectID), "policy": value]
        )
        .decode(OtelPolicyEnvelope.self)
    }

    func exportOtel(
        sessionID: String,
        limit: Int = 200,
        offset: Int? = nil
    ) async throws -> OtelExportResult {
        var params: [String: JSONValue] = [
            "session_id": .string(sessionID),
            "limit": .number(Double(limit)),
        ]
        if let offset {
            params["offset"] = .number(Double(offset))
        }
        return try await request(
            method: "telemetry.otel.export",
            params: params
        )
        .decode(OtelExportResult.self)
    }

    func testOtel(projectID: String) async throws -> OtelTestResult {
        try await request(
            method: "telemetry.otel.test",
            params: ["project_id": .string(projectID)]
        )
        .decode(OtelTestResult.self)
    }

    func setSessionPromptLayout(
        sessionID: String,
        layout: Int
    ) async throws -> SessionInstructionsReport {
        _ = try await request(
            method: "session.prompt_layout.set",
            params: [
                "session_id": .string(sessionID),
                "prompt_layout": .number(Double(layout)),
            ]
        )
        return try await sessionInstructions(sessionID: sessionID)
    }

    func budgetGovernor(
        sessionID: String,
        limit: Int = 20
    ) async throws -> GovernorSessionStatus {
        try await request(
            method: "session.budget.governor",
            params: [
                "session_id": .string(sessionID),
                "limit": .number(Double(limit)),
            ]
        )
        .decode(GovernorSessionStatus.self)
    }

    func governorPreview(
        sessionID: String,
        remainingTokens: Int? = nil,
        limit: Int = 20
    ) async throws -> GovernorSessionStatus {
        var params: [String: JSONValue] = [
            "session_id": .string(sessionID),
            "limit": .number(Double(limit)),
        ]
        if let remainingTokens {
            params["remaining_tokens"] = .number(Double(remainingTokens))
        }
        return try await request(method: "governor.preview", params: params)
            .decode(GovernorSessionStatus.self)
    }

    func criticalPathPolicy(projectID: String) async throws -> CriticalPathPolicy {
        try await request(
            method: "critical_path.policy.get",
            params: ["project_id": .string(projectID)]
        )
        .decode(CriticalPathPolicyResult.self)
        .policy
    }

    func setCriticalPathPolicy(
        projectID: String,
        policy: CriticalPathPolicy
    ) async throws -> CriticalPathPolicy {
        try await request(
            method: "critical_path.policy.set",
            params: [
                "project_id": .string(projectID),
                "policy": policy.jsonValue(),
            ]
        )
        .decode(CriticalPathPolicyResult.self)
        .policy
    }

    func toolActivity(
        sessionID: String,
        limit: Int = 50
    ) async throws -> ToolActivityResult {
        try await request(
            method: "session.tool_activity",
            params: [
                "session_id": .string(sessionID),
                "limit": .number(Double(limit)),
            ]
        )
        .decode(ToolActivityResult.self)
    }

    /// Explicit, operator-triggered warm of the stable prompt prefix. This
    /// makes one provider call and is never invoked by a refresh path.
    func warmSessionCache(sessionID: String, role: String? = nil) async throws
        -> SessionCacheWarmResult
    {
        var params: [String: JSONValue] = ["session_id": .string(sessionID)]
        if let role {
            params["role"] = .string(role)
        }
        return try await request(method: "session.cache.warm", params: params)
            .decode(SessionCacheWarmResult.self)
    }

    func cachePolicy(projectID: String) async throws -> SessionCachePolicy {
        try await request(
            method: "project.cache_policy.get",
            params: ["project_id": .string(projectID)]
        )
        .decode(ProjectCachePolicyResult.self)
        .policy
    }

    func cachePlan(sessionID: String, roles: [String] = []) async throws
        -> SessionCachePlanResult
    {
        try await request(
            method: "session.cache.plan",
            params: [
                "session_id": .string(sessionID),
                "roles": .array(roles.map(JSONValue.string)),
            ]
        )
        .decode(SessionCachePlanResult.self)
    }

    func cacheAudit(sessionID: String) async throws -> SessionCacheAuditResult {
        try await request(
            method: "session.cache.audit",
            params: ["session_id": .string(sessionID)]
        )
        .decode(SessionCacheAuditResult.self)
    }

    func toolOutputPolicy(projectID: String) async throws -> ToolOutputPolicy {
        let params: [String: JSONValue] = ["project_id": .string(projectID)]
        return try await request(method: "tool_output.policy.get", params: params)
            .decode(ToolOutputPolicyResult.self)
            .policy
    }

    func toolOutputStatus(
        projectID: String?,
        sessionID: String?
    ) async throws -> ToolOutputStatus {
        var params: [String: JSONValue] = [:]
        if let projectID {
            params["project_id"] = .string(projectID)
        }
        if let sessionID {
            params["session_id"] = .string(sessionID)
        }
        return try await request(method: "tool_output.status", params: params)
            .decode(ToolOutputStatus.self)
    }

    func setToolOutputPolicy(
        projectID: String,
        policy: ToolOutputPolicy
    ) async throws -> ToolOutputPolicy {
        var value: [String: JSONValue] = [
            "enabled": .bool(policy.enabled),
            "spill_threshold_bytes": .number(Double(policy.spillThresholdBytes)),
            "preview_bytes": .number(Double(policy.previewBytes)),
            "max_total_bytes_per_turn": .number(Double(policy.maxTotalBytesPerTurn)),
            "retention_secs": .number(Double(policy.retentionSecs)),
            "max_entries": .number(Double(policy.maxEntries)),
        ]
        if let thresholds = policy.toolThresholds, !thresholds.isEmpty {
            value["tool_thresholds"] = .object(
                thresholds.mapValues { .number(Double($0)) }
            )
        }
        let params: [String: JSONValue] = [
            "project_id": .string(projectID),
            "policy": .object(value),
        ]
        return try await request(method: "tool_output.policy.set", params: params)
            .decode(ToolOutputPolicyResult.self)
            .policy
    }

    func auditToolOutputs(
        projectID: String?,
        verifyHashes: Bool,
        cleanOrphans: Bool
    ) async throws -> ToolOutputAuditResult {
        var params: [String: JSONValue] = [
            "verify_hashes": .bool(verifyHashes),
            "clean_orphans": .bool(cleanOrphans),
        ]
        if let projectID {
            params["project_id"] = .string(projectID)
        }
        return try await request(method: "tool_output.audit", params: params)
            .decode(ToolOutputAuditResult.self)
    }

    func testCacheScopePreview(projectID: String) async throws -> TestCacheScopePreview {
        try await request(
            method: "test_cache.scope.preview",
            params: ["project_id": .string(projectID)]
        )
        .decode(TestCacheScopePreview.self)
    }

    func testCacheStats(projectID: String) async throws -> TestCacheStats {
        try await request(
            method: "test_cache.stats",
            params: ["project_id": .string(projectID)]
        )
        .decode(TestCacheStats.self)
    }

    func testCachePolicy(projectID: String) async throws -> TestCachePolicy {
        try await request(
            method: "test_cache.policy.get",
            params: ["project_id": .string(projectID)]
        )
        .decode(TestCachePolicyResult.self)
        .policy
    }

    func setTestCachePolicy(
        projectID: String,
        policy: TestCachePolicy
    ) async throws -> TestCachePolicy {
        let value: [String: JSONValue] = [
            "enabled": .bool(policy.enabled),
            "max_entries": .number(Double(policy.maxEntries)),
            "retention_days": .number(Double(policy.retentionDays)),
            "max_output_bytes": .number(Double(policy.maxOutputBytes)),
            "reuse_lint": .bool(policy.reuseLint),
            "include_integration": .bool(policy.includeIntegration),
            "failed_retention_secs": .number(Double(policy.failedRetentionSecs)),
        ]
        let params: [String: JSONValue] = [
            "project_id": .string(projectID),
            "policy": .object(value),
        ]
        return try await request(method: "test_cache.policy.set", params: params)
            .decode(TestCachePolicyResult.self)
            .policy
    }

    func testCacheEntries(
        projectID: String,
        sessionID: String? = nil,
        kind: String? = nil,
        status: String? = nil,
        includeExpired: Bool = false,
        limit: Int = 100
    ) async throws -> TestCacheEntriesResult {
        var params: [String: JSONValue] = [
            "project_id": .string(projectID),
            "include_expired": .bool(includeExpired),
            "limit": .number(Double(limit)),
        ]
        if let sessionID {
            params["session_id"] = .string(sessionID)
        }
        if let kind {
            params["kind"] = .string(kind)
        }
        if let status {
            params["status"] = .string(status)
        }
        return try await request(method: "test_cache.entries", params: params)
            .decode(TestCacheEntriesResult.self)
    }

    func pruneTestCache(
        projectID: String,
        olderThanSecs: Int? = nil,
        expiredOnly: Bool = false,
        kind: String? = nil,
        dryRun: Bool = false
    ) async throws -> TestCachePruneResult {
        var params: [String: JSONValue] = [
            "project_id": .string(projectID),
            "expired_only": .bool(expiredOnly),
            "dry_run": .bool(dryRun),
        ]
        if let olderThanSecs {
            params["older_than_secs"] = .number(Double(olderThanSecs))
        }
        if let kind {
            params["kind"] = .string(kind)
        }
        return try await request(method: "test_cache.prune", params: params)
            .decode(TestCachePruneResult.self)
    }

    func clearTestCache(
        projectID: String,
        sessionID: String? = nil,
        kind: String? = nil,
        confirm: Bool
    ) async throws -> TestCacheClearResult {
        var params: [String: JSONValue] = [
            "project_id": .string(projectID),
            "confirm": .bool(confirm),
        ]
        if let sessionID {
            params["session_id"] = .string(sessionID)
        }
        if let kind {
            params["kind"] = .string(kind)
        }
        return try await request(method: "test_cache.clear", params: params)
            .decode(TestCacheClearResult.self)
    }

    func testImpact(
        sessionID: String,
        changedPaths: [String],
        limit: Int = 32,
        includeHistory: Bool = true
    ) async throws -> TestCacheImpactResult {
        let params: [String: JSONValue] = [
            "session_id": .string(sessionID),
            "changed_paths": .array(changedPaths.map(JSONValue.string)),
            "limit": .number(Double(limit)),
            "include_history": .bool(includeHistory),
        ]
        return try await request(method: "test_cache.impact", params: params)
            .decode(TestCacheImpactResult.self)
    }

    func resumePlan(sessionID: String) async throws -> Bool {
        let params: [String: JSONValue] = ["session_id": .string(sessionID)]
        return try await request(method: "session.plan_resume", params: params)
            .decode(SessionPlanResumeResult.self)
            .started
    }

    func transcript(sessionID: String) async throws -> SessionTranscriptResult {
        try await request(
            method: "session.transcript",
            params: ["session_id": .string(sessionID)]
        )
        .decode(SessionTranscriptResult.self)
    }

    func search(query: String, projectID: String?, limit: Int = 50) async throws -> SearchResult {
        let params: [String: JSONValue] = [
            "query": .string(query),
            "project_id": projectID.map(JSONValue.string) ?? .null,
            "limit": .number(Double(limit)),
        ]
        return try await request(method: "session.search", params: params)
            .decode(SearchResult.self)
    }

    func listEvents(
        sessionID: String,
        since: UInt64 = 0,
        limit: UInt32 = 500
    ) async throws -> [Event] {
        let params: [String: JSONValue] = [
            "session_id": .string(sessionID),
            "since_seq": .number(Double(since)),
            "limit": .number(Double(limit)),
        ]
        return try await request(method: "event.list", params: params)
            .decode(EventListResult.self)
            .events
    }

    func discardSession(sessionID: String) async throws {
        let params: [String: JSONValue] = ["session_id": .string(sessionID)]
        _ = try await request(method: "session.discard", params: params)
    }

    func commitSession(sessionID: String, message: String) async throws -> SessionCommit {
        let params: [String: JSONValue] = [
            "session_id": .string(sessionID),
            "message": .string(message),
        ]
        return try await request(method: "session.commit", params: params)
            .decode(SessionCommit.self)
    }

    func getTeamPlan(sessionID: String) async throws -> TeamPlan? {
        let params: [String: JSONValue] = ["session_id": .string(sessionID)]
        return try await request(method: "team_plan.get", params: params)
            .decode(TeamPlanResult.self)
            .plan
    }

    func listAgents(sessionID: String) async throws -> [AgentRecord] {
        let params: [String: JSONValue] = ["session_id": .string(sessionID)]
        return try await request(method: "agent.list", params: params)
            .decode(AgentListResult.self)
            .agents
    }

    /// Bounded read-only Collab Agent Inspector projection. No run, request,
    /// wake, retry, or approval is triggered by reading this snapshot.
    func agentInspect(
        sessionID: String,
        agentID: String,
        timelineLimit: Int? = nil
    ) async throws -> AgentInspectResult {
        var params: [String: JSONValue] = [
            "session_id": .string(sessionID),
            "agent_id": .string(agentID),
        ]
        if let timelineLimit {
            params["timeline_limit"] = .number(Double(timelineLimit))
        }
        return try await request(method: "agent.inspect", params: params)
            .decode(AgentInspectResult.self)
    }

    /// Direct operator-to-agent delivery. The daemon chooses steering for a
    /// live run or the agent inbox for an idle identity, and fails closed with
    /// `AGENT_NOT_ACTIVE` for an idle ephemeral agent.
    func sendAgentMessage(
        sessionID: String,
        agentID: String,
        body: String,
        taskID: String? = nil,
        wakeSession: Bool = false,
        operationID: String? = nil
    ) async throws -> AgentMessageSendResult {
        var params: [String: JSONValue] = [
            "session_id": .string(sessionID),
            "agent_id": .string(agentID),
            "body": .string(body),
            "task_id": taskID.map(JSONValue.string) ?? .null,
            "wake_session": .bool(wakeSession),
        ]
        if let operationID, !operationID.isEmpty {
            params["operation_id"] = .string(operationID)
        }
        return try await request(method: "agent.message.send", params: params)
            .decode(AgentMessageSendResult.self)
    }

    /// Read-only project identity roster. S1 deliberately has no hire/assign
    /// action in the client; the full org chart belongs to S7.
    func agentIdentities(projectID: String) async throws -> [AgentIdentity] {
        let params: [String: JSONValue] = ["project_id": .string(projectID)]
        return try await request(method: "agent.identities.list", params: params)
            .decode(AgentIdentitiesResult.self)
            .identities
    }

    /// Bounded project org snapshot. This is a read-only projection; no
    /// assignment, hire, retirement, or repair is triggered by reading it.
    func agentOrgSnapshot(
        projectID: String,
        includeRetired: Bool,
        limit: Int = 200
    ) async throws -> AgentOrgSnapshot {
        let params: [String: JSONValue] = [
            "project_id": .string(projectID),
            "include_retired": .bool(includeRetired),
            "limit": .number(Double(limit)),
        ]
        return try await request(method: "agent.org.snapshot", params: params)
            .decode(AgentOrgSnapshot.self)
    }

    /// Bounded identity detail. Inbox content is metadata by default; a short
    /// known-field summary is opt-in.
    func agentIdentityDetail(
        identityID: String,
        projectID: String? = nil,
        includeInboxContent: Bool = false,
        inboxLimit: Int = 20,
        memoryLimit: Int = 20,
        assignmentLimit: Int = 50
    ) async throws -> AgentIdentityDetail {
        var params: [String: JSONValue] = [
            "identity_id": .string(identityID),
            "include_inbox_content": .bool(includeInboxContent),
            "inbox_limit": .number(Double(inboxLimit)),
            "memory_limit": .number(Double(memoryLimit)),
            "assignment_limit": .number(Double(assignmentLimit)),
        ]
        if let projectID {
            params["project_id"] = .string(projectID)
        }
        return try await request(method: "agent.identity.detail", params: params)
            .decode(AgentIdentityDetail.self)
    }

    // MARK: - S8 team templates

    /// Bounded team-template library. A nil project lists the global library;
    /// imported records without an apply link remain read-only.
    func teamTemplates(
        projectID: String?,
        limit: Int = 50
    ) async throws -> TeamTemplateListResult {
        var params: [String: JSONValue] = ["limit": .number(Double(limit))]
        if let projectID {
            params["project_id"] = .string(projectID)
        }
        return try await request(method: "team.template.list", params: params)
            .decode(TeamTemplateListResult.self)
    }

    /// Read-only preview. No library row, link, identity, or hire request is
    /// created by this call.
    func previewTeamTemplate(
        projectID: String,
        json: String,
        resolutions: [TeamTemplateResolutionRequest] = []
    ) async throws -> TeamTemplateImportResult {
        let params: [String: JSONValue] = try [
            "project_id": .string(projectID),
            "json": .string(json),
            "dry_run": .bool(true),
            "apply": .bool(false),
            "approved": .bool(false),
            "resolutions": jsonValue(resolutions),
        ]
        return try await request(method: "team.template.preview", params: params)
            .decode(TeamTemplateImportResult.self)
    }

    /// Apply requires `approved` explicitly. The daemon still revalidates the
    /// template, target policy, caps, hierarchy, model bindings, and tool names.
    func importTeamTemplate(
        projectID: String,
        json: String,
        apply: Bool,
        approved: Bool,
        operatorName: String? = nil,
        resolutions: [TeamTemplateResolutionRequest] = []
    ) async throws -> TeamTemplateImportResult {
        var params: [String: JSONValue] = try [
            "project_id": .string(projectID),
            "json": .string(json),
            "dry_run": .bool(false),
            "apply": .bool(apply),
            "approved": .bool(approved),
            "resolutions": jsonValue(resolutions),
        ]
        if let operatorName, !operatorName.isEmpty {
            params["operator"] = .string(operatorName)
        }
        return try await request(method: "team.template.import", params: params)
            .decode(TeamTemplateImportResult.self)
    }

    func teamTemplateDiff(
        projectID: String,
        templateID: String
    ) async throws -> TeamTemplateDiffResult {
        let params: [String: JSONValue] = [
            "project_id": .string(projectID),
            "template_id": .string(templateID),
        ]
        return try await request(method: "team.template.diff", params: params)
            .decode(TeamTemplateDiffResult.self)
    }

    func teamTemplateReplay(
        projectID: String,
        repair: Bool
    ) async throws -> TeamTemplateReplayReport {
        let params: [String: JSONValue] = [
            "project_id": .string(projectID),
            "repair": .bool(repair),
        ]
        return try await request(method: "team.template.replay", params: params)
            .decode(TeamTemplateReplayReport.self)
    }

    /// Explicit S6 hire request. `approved` is never synthesized by the client;
    /// the operator chooses it and the daemon still revalidates caps/hierarchy.
    func agentHire(
        projectID: String,
        role: String,
        department: String?,
        component: String?,
        title: String?,
        profile: String?,
        model: String?,
        parentIdentityID: String?,
        approved: Bool,
        operatorName: String? = nil
    ) async throws -> AgentHireResult {
        var params: [String: JSONValue] = [
            "project_id": .string(projectID),
            "role": .string(role),
            "approved": .bool(approved),
        ]
        if let department {
            params["department"] = .string(department)
        }
        if let component {
            params["component"] = .string(component)
        }
        if let title {
            params["title"] = .string(title)
        }
        if let profile {
            params["profile"] = .string(profile)
        }
        if let model {
            params["model"] = .string(model)
        }
        if let parentIdentityID {
            params["parent_identity_id"] = .string(parentIdentityID)
        }
        if let operatorName {
            params["operator"] = .string(operatorName)
        }
        return try await request(method: "agent.hire", params: params)
            .decode(AgentHireResult.self)
    }

    func agentHireApprove(
        requestID: String,
        operatorName: String? = nil
    ) async throws -> AgentHireResult {
        var params: [String: JSONValue] = [
            "request_id": .string(requestID),
            "approval_risk": .string("host_state"),
        ]
        if let operatorName {
            params["operator"] = .string(operatorName)
        }
        return try await request(method: "agent.hire.approve", params: params)
            .decode(AgentHireResult.self)
    }

    func agentHireReject(
        requestID: String,
        reason: String? = nil,
        operatorName: String? = nil
    ) async throws -> AgentHireResult {
        var params: [String: JSONValue] = ["request_id": .string(requestID)]
        if let reason {
            params["reason"] = .string(reason)
        }
        if let operatorName {
            params["operator"] = .string(operatorName)
        }
        return try await request(method: "agent.hire.reject", params: params)
            .decode(AgentHireResult.self)
    }

    func agentPromote(
        identityID: String,
        targetRole: String,
        parentIdentityID: String?,
        title: String?,
        force: Bool,
        operatorName: String? = nil
    ) async throws -> AgentPromoteResult {
        var params: [String: JSONValue] = [
            "identity_id": .string(identityID),
            "target_role": .string(targetRole),
            "approved": .bool(true),
            "force": .bool(force),
        ]
        if let parentIdentityID {
            params["parent_identity_id"] = .string(parentIdentityID)
        }
        if let title {
            params["title"] = .string(title)
        }
        if let operatorName {
            params["operator"] = .string(operatorName)
        }
        return try await request(method: "agent.promote", params: params)
            .decode(AgentPromoteResult.self)
    }

    func agentTransfer(
        identityID: String,
        department: ProjectOrgPatchField,
        component: ProjectOrgPatchField,
        title: ProjectOrgPatchField,
        parentIdentityID: ProjectOrgPatchField,
        force: Bool,
        operatorName: String? = nil
    ) async throws -> AgentTransferResult {
        var params: [String: JSONValue] = [
            "identity_id": .string(identityID),
            "approved": .bool(true),
            "force": .bool(force),
        ]
        Self.applyPatch(department, key: "department", to: &params)
        Self.applyPatch(component, key: "component", to: &params)
        Self.applyPatch(title, key: "title", to: &params)
        Self.applyPatch(parentIdentityID, key: "parent_identity_id", to: &params)
        if let operatorName {
            params["operator"] = .string(operatorName)
        }
        return try await request(method: "agent.transfer", params: params)
            .decode(AgentTransferResult.self)
    }

    func agentRetire(
        identityID: String,
        successorID: String?,
        proposalID: String?,
        approved: Bool,
        force: Bool,
        reason: String?,
        operatorName: String? = nil
    ) async throws -> AgentRetireResult {
        var params: [String: JSONValue] = [
            "identity_id": .string(identityID),
            "approved": .bool(approved),
            "force": .bool(force),
        ]
        if let successorID {
            params["successor_id"] = .string(successorID)
        }
        if let proposalID {
            params["proposal_id"] = .string(proposalID)
        }
        if let reason {
            params["reason"] = .string(reason)
        }
        if let operatorName {
            params["operator"] = .string(operatorName)
        }
        return try await request(method: "agent.retire", params: params)
            .decode(AgentRetireResult.self)
    }

    func agentRetirementPropose(identityID: String) async throws
        -> AgentRetirementProposeResult
    {
        let params: [String: JSONValue] = ["identity_id": .string(identityID)]
        return try await request(method: "agent.retirement.propose", params: params)
            .decode(AgentRetirementProposeResult.self)
    }

    func agentRetirementApprove(proposalID: String) async throws
        -> AgentRetirementDecisionResult
    {
        let params: [String: JSONValue] = ["proposal_id": .string(proposalID)]
        return try await request(method: "agent.retirement.approve", params: params)
            .decode(AgentRetirementDecisionResult.self)
    }

    func agentRetirementReject(proposalID: String, reason: String? = nil) async throws
        -> AgentRetirementDecisionResult
    {
        var params: [String: JSONValue] = ["proposal_id": .string(proposalID)]
        if let reason {
            params["reason"] = .string(reason)
        }
        return try await request(method: "agent.retirement.reject", params: params)
            .decode(AgentRetirementDecisionResult.self)
    }

    private static func applyPatch(
        _ field: ProjectOrgPatchField,
        key: String,
        to params: inout [String: JSONValue]
    ) {
        switch field {
        case .unchanged:
            break
        case .clear:
            params[key] = .null
        case let .value(value):
            params[key] = .string(value)
        }
    }

    /// Read-only derived performance ledger. No mutation is exposed.
    func agentPerformanceSummary(projectID: String) async throws
        -> AgentPerformanceSummaryResult
    {
        let params: [String: JSONValue] = [
            "project_id": .string(projectID),
            "limit": .number(100),
        ]
        return try await request(method: "agent.performance.summary", params: params)
            .decode(AgentPerformanceSummaryResult.self)
    }

    /// Read-only deterministic retirement candidates.
    func agentRetirementCandidates(projectID: String) async throws
        -> AgentRetirementCandidatesResult
    {
        let params: [String: JSONValue] = ["project_id": .string(projectID)]
        return try await request(method: "agent.retirement.candidates", params: params)
            .decode(AgentRetirementCandidatesResult.self)
    }

    /// Read-only retirement proposal ledger.
    func agentRetirementProposals(projectID: String) async throws
        -> [AgentRetirementProposal]
    {
        let params: [String: JSONValue] = [
            "project_id": .string(projectID),
            "limit": .number(100),
        ]
        return try await request(method: "agent.retirement.proposals", params: params)
            .decode(AgentRetirementProposalListResult.self)
            .proposals
    }

    /// Read-only identity/department/project memory. No mutation action is
    /// exposed from the client in S5.
    func agentMemories(projectID: String) async throws -> AgentMemoryListResult {
        let params: [String: JSONValue] = [
            "project_id": .string(projectID),
            "limit": .number(100),
        ]
        return try await request(method: "agent.memory.list", params: params)
            .decode(AgentMemoryListResult.self)
    }

    /// Read-only session assignments and lease metadata. The client never
    /// renews or releases a lease; those are explicit operator/CLI actions.
    func sessionAssignments(sessionID: String) async throws
        -> [AgentAssignment]
    {
        let params: [String: JSONValue] = ["session_id": .string(sessionID)]
        return try await request(method: "session.assignments", params: params)
            .decode(SessionAssignmentsResult.self)
            .assignments
    }

    /// Read-only project Worker workspace metadata. No attach/land/archive
    /// action is exposed from a view; those are explicit operator/CLI actions.
    func agentWorkspaces(projectID: String) async throws -> AgentWorkspaceListResult {
        let params: [String: JSONValue] = [
            "project_id": .string(projectID),
            "limit": .number(100),
        ]
        return try await request(method: "agent.workspace.list", params: params)
            .decode(AgentWorkspaceListResult.self)
    }

    /// Read-only session workspace bindings.
    func sessionWorkspaces(sessionID: String) async throws -> [SessionWorkerWorkspace] {
        let params: [String: JSONValue] = ["session_id": .string(sessionID)]
        return try await request(method: "session.workspace", params: params)
            .decode(SessionWorkspaceResult.self)
            .bindings
    }

    /// Read-only project inbox metadata. Pull-based delivery is unchanged by
    /// this call; the app does not mark messages read from the dashboard.
    func agentInbox(projectID: String, limit: Int = 50) async throws -> AgentInboxListResult {
        var params: [String: JSONValue] = [
            "project_id": .string(projectID),
            "limit": .number(Double(limit)),
        ]
        params["unread_only"] = .bool(false)
        return try await request(method: "agent.inbox.list", params: params)
            .decode(AgentInboxListResult.self)
    }

    func listMailbox(
        sessionID: String,
        agentID: String? = nil,
        unreadOnly: Bool = false
    ) async throws -> [AgentMessage] {
        var params: [String: JSONValue] = [
            "session_id": .string(sessionID),
            "unread_only": .bool(unreadOnly),
        ]
        if let agentID {
            params["agent_id"] = .string(agentID)
        }
        return try await request(method: "mailbox.list", params: params)
            .decode(MailboxListResult.self)
            .messages
    }

    func markMessageRead(messageID: String) async throws -> AgentMessage {
        let params: [String: JSONValue] = ["message_id": .string(messageID)]
        return try await request(method: "mailbox.read", params: params)
            .decode(AgentMessageResult.self)
            .message
    }

    func listArtifacts(sessionID: String) async throws -> [Artifact] {
        let params: [String: JSONValue] = ["session_id": .string(sessionID)]
        return try await request(method: "artifact.list", params: params)
            .decode(ArtifactListResult.self)
            .artifacts
    }

    func sessionCitations(
        sessionID: String,
        messageID: String? = nil
    ) async throws -> SessionCitationsResult {
        try await request(
            method: "session.citations",
            params: [
                "session_id": .string(sessionID),
                "message_id": messageID.map(JSONValue.string) ?? .null,
            ]
        )
        .decode(SessionCitationsResult.self)
    }

    func artifactDiff(
        artifactID: String,
        fromVersion: Int,
        toVersion: Int? = nil,
        context: Int = 3
    ) async throws -> ArtifactDiffResult {
        try await request(
            method: "artifact.diff",
            params: [
                "artifact_id": .string(artifactID),
                "from_version": .number(Double(fromVersion)),
                "to_version": toVersion.map { .number(Double($0)) } ?? .null,
                "context": .number(Double(context)),
            ]
        )
        .decode(ArtifactDiffResult.self)
    }

    func artifactVersions(artifactID: String) async throws -> ArtifactVersionsResult {
        try await request(
            method: "artifact.versions",
            params: ["artifact_id": .string(artifactID)]
        )
        .decode(ArtifactVersionsResult.self)
    }

    func artifactArchiveList(
        artifactID: String,
        maxEntries: Int? = nil
    ) async throws -> ArtifactArchiveListResult {
        var params: [String: JSONValue] = ["artifact_id": .string(artifactID)]
        if let maxEntries {
            params["max_entries"] = .number(Double(maxEntries))
        }
        return try await request(method: "artifact.archive.list", params: params)
            .decode(ArtifactArchiveListResult.self)
    }

    func artifactArchiveExtract(
        artifactID: String,
        entries: [String],
        all: Bool = false,
        maxEntries: Int? = nil,
        includePreviews: Bool = true
    ) async throws -> ArtifactArchiveExtractResult {
        var params: [String: JSONValue] = [
            "artifact_id": .string(artifactID),
            "entries": .array(entries.map(JSONValue.string)),
            "all": .bool(all),
            "include_previews": .bool(includePreviews),
        ]
        if let maxEntries {
            params["max_entries"] = .number(Double(maxEntries))
        }
        return try await request(method: "artifact.archive.extract", params: params)
            .decode(ArtifactArchiveExtractResult.self)
    }

    func mediaInfo(artifactID: String) async throws -> MediaInfoResult {
        try await request(
            method: "media.info",
            params: ["artifact_id": .string(artifactID)]
        )
        .decode(MediaInfoResult.self)
    }

    func mediaTranscode(
        artifactID: String,
        format: String,
        maxDurationSecs: Int,
        maxBytes: Int? = nil,
        approved: Bool
    ) async throws -> MediaTranscodeResult {
        var params: [String: JSONValue] = [
            "artifact_id": .string(artifactID),
            "format": .string(format),
            "max_duration_secs": .number(Double(maxDurationSecs)),
            "approved": .bool(approved),
        ]
        if let maxBytes {
            params["max_bytes"] = .number(Double(maxBytes))
        }
        return try await request(method: "media.transcode", params: params)
            .decode(MediaTranscodeResult.self)
    }

    func restoreArtifactVersion(artifactID: String, version: Int) async throws -> Artifact {
        try await request(
            method: "artifact.restore",
            params: [
                "artifact_id": .string(artifactID),
                "version": .number(Double(version)),
            ]
        )
        .decode(ArtifactResult.self)
        .artifact
    }

    func getArtifact(artifactID: String) async throws -> Artifact {
        let params: [String: JSONValue] = ["artifact_id": .string(artifactID)]
        return try await request(method: "artifact.get", params: params)
            .decode(ArtifactResult.self)
            .artifact
    }

    func artifactPolicy(projectID: String) async throws -> ArtifactPolicy {
        let params: [String: JSONValue] = ["project_id": .string(projectID)]
        return try await request(method: "artifact.policy.get", params: params)
            .decode(ArtifactPolicyResult.self)
            .policy
    }

    func setArtifactPolicy(
        projectID: String,
        policy: ArtifactPolicy
    ) async throws -> ArtifactPolicy {
        var value: [String: JSONValue] = ["auto_gc": .bool(policy.autoGc)]
        value["max_bytes"] = policy.maxBytes.map { .number(Double($0)) } ?? .null
        value["max_age_secs"] = policy.maxAgeSecs.map { .number(Double($0)) } ?? .null
        value["max_count"] = policy.maxCount.map { .number(Double($0)) } ?? .null
        let params: [String: JSONValue] = [
            "project_id": .string(projectID),
            "policy": .object(value),
        ]
        return try await request(method: "artifact.policy.set", params: params)
            .decode(ArtifactPolicyResult.self)
            .policy
    }

    func cleanupWorktrees(
        projectID: String,
        olderThanDays: Int,
        dryRun: Bool,
        force: Bool,
        deleteBranches: Bool,
        keepFailed: Bool
    ) async throws -> WorktreeCleanupResult {
        let params: [String: JSONValue] = [
            "project_id": .string(projectID),
            "older_than_secs": .number(Double(olderThanDays) * 86400),
            "dry_run": .bool(dryRun),
            "force": .bool(force),
            "delete_branches": .bool(deleteBranches),
            "keep_failed": .bool(keepFailed),
        ]
        return try await request(method: "project.cleanup_worktrees", params: params)
            .decode(WorktreeCleanupResult.self)
    }

    func checkpointPolicy(projectID: String) async throws -> CheckpointPolicyResult {
        let params: [String: JSONValue] = ["project_id": .string(projectID)]
        return try await request(method: "project.checkpoint_policy.get", params: params)
            .decode(CheckpointPolicyResult.self)
    }

    func setCheckpointPolicy(
        projectID: String,
        policy: CheckpointRetentionPolicy
    ) async throws -> CheckpointPolicyResult {
        let params: [String: JSONValue] = [
            "project_id": .string(projectID),
            "policy": .object([
                "enabled": .bool(policy.enabled),
                "older_than_secs": .number(Double(policy.olderThanSecs)),
                "keep_latest": .number(Double(policy.keepLatest)),
            ]),
        ]
        return try await request(method: "project.checkpoint_policy.set", params: params)
            .decode(CheckpointPolicyResult.self)
    }

    func worktreePolicy(projectID: String) async throws -> WorktreePolicyResult {
        let params: [String: JSONValue] = ["project_id": .string(projectID)]
        return try await request(method: "project.worktree_policy.get", params: params)
            .decode(WorktreePolicyResult.self)
    }

    func setWorktreePolicy(
        projectID: String,
        policy: WorktreeRetentionPolicy
    ) async throws -> WorktreePolicyResult {
        let params: [String: JSONValue] = [
            "project_id": .string(projectID),
            "policy": .object([
                "enabled": .bool(policy.enabled),
                "older_than_secs": .number(Double(policy.olderThanSecs)),
                "delete_branches": .bool(policy.deleteBranches),
                "keep_failed": .bool(policy.keepFailed),
            ]),
        ]
        return try await request(method: "project.worktree_policy.set", params: params)
            .decode(WorktreePolicyResult.self)
    }

    func doctor() async throws -> DoctorReport {
        try await request(method: "server.doctor", params: [:])
            .decode(DoctorReport.self)
    }

    func probeProvider() async throws -> AgentProbeResult {
        try await request(method: "agent.probe", params: [:])
            .decode(AgentProbeResult.self)
    }

    /// One extra provider call that verifies the model emits the expected tool
    /// call. It never executes a local tool.
    func probeProviderTools() async throws -> AgentToolProbeResult {
        try await request(method: "agent.probe.tools", params: [:])
            .decode(AgentToolProbeResult.self)
    }

    func projectBudget(projectID: String) async throws -> ProjectBudgetResult {
        let params: [String: JSONValue] = ["project_id": .string(projectID)]
        return try await request(method: "project.budget.get", params: params)
            .decode(ProjectBudgetResult.self)
    }

    func setProjectBudget(
        projectID: String,
        budget: ProjectBudget
    ) async throws -> ProjectBudgetResult {
        var value: [String: JSONValue] = [:]
        value["token_budget"] = budget.tokenBudget.map { .number(Double($0)) } ?? .null
        value["cost_budget_usd"] = budget.costBudgetUsd.map { .number($0) } ?? .null
        let params: [String: JSONValue] = [
            "project_id": .string(projectID),
            "budget": .object(value),
        ]
        return try await request(method: "project.budget.set", params: params)
            .decode(ProjectBudgetResult.self)
    }

    func mailboxPolicy(projectID: String) async throws -> MailboxPolicy {
        let params: [String: JSONValue] = ["project_id": .string(projectID)]
        return try await request(method: "mailbox.policy.get", params: params)
            .decode(MailboxPolicyResult.self)
            .policy
    }

    func setMailboxPolicy(
        projectID: String,
        policy: MailboxPolicy
    ) async throws -> MailboxPolicy {
        var value: [String: JSONValue] = [
            "delete_unread": .bool(policy.deleteUnread),
            "auto_gc": .bool(policy.autoGc),
        ]
        value["max_age_secs"] = policy.maxAgeSecs.map { .number(Double($0)) } ?? .null
        value["max_count"] = policy.maxCount.map { .number(Double($0)) } ?? .null
        let params: [String: JSONValue] = [
            "project_id": .string(projectID),
            "policy": .object(value),
        ]
        return try await request(method: "mailbox.policy.set", params: params)
            .decode(MailboxPolicyResult.self)
            .policy
    }

    func gcMailbox(projectID: String) async throws -> MailboxGcResult {
        let params: [String: JSONValue] = ["project_id": .string(projectID)]
        return try await request(method: "mailbox.gc", params: params)
            .decode(MailboxGcResult.self)
    }

    func materializeArtifact(artifactID: String) async throws -> ArtifactMaterialization {
        let params: [String: JSONValue] = ["artifact_id": .string(artifactID)]
        return try await request(method: "artifact.materialize", params: params)
            .decode(ArtifactMaterialization.self)
    }

    func gcArtifacts(projectID: String) async throws -> ArtifactGcResult {
        let params: [String: JSONValue] = ["project_id": .string(projectID)]
        return try await request(method: "artifact.gc", params: params)
            .decode(ArtifactGcResult.self)
    }

    func listMergeQueue(sessionID: String) async throws -> [MergeQueueEntry] {
        let params: [String: JSONValue] = ["session_id": .string(sessionID)]
        return try await request(method: "merge_queue.list", params: params)
            .decode(MergeQueueListResult.self)
            .entries
    }

    func remoteBootstrapStatus(projectID: String) async throws -> RemoteBootstrapStatusResult {
        let params: [String: JSONValue] = ["project_id": .string(projectID)]
        return try await request(method: "remote.bootstrap.status", params: params)
            .decode(RemoteBootstrapStatusResult.self)
    }

    func remoteTestStatus(
        projectID: String,
        sessionID: String?,
        entryID: String?,
        limit: Int = 20
    ) async throws -> RemoteTestStatusResult {
        var params: [String: JSONValue] = [
            "project_id": .string(projectID),
            "limit": .number(Double(limit)),
        ]
        if let sessionID {
            params["session_id"] = .string(sessionID)
        }
        if let entryID {
            params["entry_id"] = .string(entryID)
        }
        return try await request(method: "remote.test.status", params: params)
            .decode(RemoteTestStatusResult.self)
    }

    func remoteIntegrationStatus(
        projectID: String,
        sessionID: String?
    ) async throws -> RemoteIntegrationStatusResult {
        var params: [String: JSONValue] = ["project_id": .string(projectID)]
        if let sessionID {
            params["session_id"] = .string(sessionID)
        }
        return try await request(method: "remote.integration.status", params: params)
            .decode(RemoteIntegrationStatusResult.self)
    }

    func cleanupRemoteIntegration(
        projectID: String,
        sessionID: String?,
        entryID: String?,
        force: Bool
    ) async throws -> RemoteIntegrationCleanupResult {
        var params: [String: JSONValue] = [
            "project_id": .string(projectID),
            "force": .bool(force),
        ]
        if let sessionID {
            params["session_id"] = .string(sessionID)
        }
        if let entryID {
            params["entry_id"] = .string(entryID)
        }
        return try await request(method: "remote.integration.cleanup", params: params)
            .decode(RemoteIntegrationCleanupResult.self)
    }

    func remoteIntegrationPolicy(projectID: String) async throws -> RemoteIntegrationPolicyResult {
        let params: [String: JSONValue] = ["project_id": .string(projectID)]
        return try await request(method: "remote.integration.policy.get", params: params)
            .decode(RemoteIntegrationPolicyResult.self)
    }

    func retryMerge(entryID: String) async throws -> MergeQueueEntry {
        let params: [String: JSONValue] = ["entry_id": .string(entryID)]
        return try await request(method: "merge_queue.retry", params: params)
            .decode(MergeQueueRetryResult.self)
            .entry
    }

    func resolveMerge(entryID: String) async throws -> MergeQueueEntry {
        let params: [String: JSONValue] = ["entry_id": .string(entryID)]
        return try await request(method: "merge_queue.resolve", params: params)
            .decode(MergeQueueRetryResult.self)
            .entry
    }

    func landSession(sessionID: String) async throws -> SessionLandResult {
        let params: [String: JSONValue] = ["session_id": .string(sessionID)]
        return try await request(method: "session.land", params: params)
            .decode(SessionLandResult.self)
    }

    func pauseSession(sessionID: String) async throws -> Bool {
        let params: [String: JSONValue] = ["session_id": .string(sessionID)]
        return try await request(method: "session.pause", params: params)
            .decode(SessionPauseResult.self)
            .paused
    }

    func resumeSession(sessionID: String) async throws -> Bool {
        let params: [String: JSONValue] = ["session_id": .string(sessionID)]
        return try await request(method: "session.resume", params: params)
            .decode(SessionResumeResult.self)
            .resumed
    }

    func openPullRequest(sessionID: String) async throws -> PullRequestResult {
        let params: [String: JSONValue] = ["session_id": .string(sessionID)]
        return try await request(method: "session.pr", params: params)
            .decode(PullRequestResult.self)
    }

    func forgeStatus(projectID: String?) async throws -> ForgeStatus {
        var params: [String: JSONValue] = [:]
        if let projectID {
            params["project_id"] = .string(projectID)
        }
        return try await request(method: "forge.status", params: params)
            .decode(ForgeStatus.self)
    }

    func forgePreflight(projectID: String, provider: String? = nil) async throws
        -> ForgePreflightResult
    {
        var params: [String: JSONValue] = ["project_id": .string(projectID)]
        if let provider {
            params["provider"] = .string(provider)
        }
        return try await request(method: "forge.preflight", params: params)
            .decode(ForgePreflightResult.self)
    }

    func sessionTodos(sessionID: String) async throws -> [TodoItem] {
        let params: [String: JSONValue] = ["session_id": .string(sessionID)]
        return try await request(method: "session.todos", params: params)
            .decode(SessionTodosResult.self)
            .items
    }

    func usageLedger(sessionID: String) async throws -> UsageLedgerResult {
        let params: [String: JSONValue] = ["session_id": .string(sessionID)]
        return try await request(method: "session.usage", params: params)
            .decode(UsageLedgerResult.self)
    }

    func listAcpAgents() async throws -> [AcpAgent] {
        try await request(method: "acp.agent.list", params: [:])
            .decode(AcpAgentListResult.self)
            .agents
    }

    func addAcpAgent(
        name: String,
        command: String,
        args: [String],
        env: [String: String],
        autoApprove: Bool,
        timeoutSecs: Int,
        transport: AcpTransport = .stdio,
        endpoint: String? = nil,
        authHeaderEnv: String? = nil,
        headers: [String: String] = [:],
        connectTimeoutSecs: Int = 30,
        allowRemote: Bool = false
    ) async throws -> AcpAgent {
        var params: [String: JSONValue] = [
            "name": .string(name),
            "command": .string(command),
            "args": .array(args.map(JSONValue.string)),
            "env": .object(env.mapValues(JSONValue.string)),
            "enabled": .bool(true),
            "auto_approve": .bool(autoApprove),
            "timeout_secs": .number(Double(timeoutSecs)),
            "transport": .string(transport.rawValue),
            "headers": .object(headers.mapValues(JSONValue.string)),
            "connect_timeout_secs": .number(Double(connectTimeoutSecs)),
            "allow_remote": .bool(allowRemote),
        ]
        if let endpoint {
            params["endpoint"] = .string(endpoint)
        }
        if let authHeaderEnv {
            params["auth_header_env"] = .string(authHeaderEnv)
        }
        return try await request(method: "acp.agent.add", params: params)
            .decode(AcpAgentResult.self)
            .agent
    }

    func updateAcpAgent(
        _ agent: AcpAgent,
        enabled: Bool,
        autoApprove: Bool
    ) async throws -> AcpAgent {
        try await updateAcpAgentSettings(
            id: agent.id,
            name: agent.name,
            command: agent.command,
            args: agent.args,
            env: agent.env,
            transport: agent.transport,
            endpoint: agent.endpoint,
            authHeaderEnv: agent.authHeaderEnv,
            headers: agent.headers,
            connectTimeoutSecs: agent.connectTimeoutSecs,
            allowRemote: agent.allowRemote,
            autoApprove: autoApprove,
            timeoutSecs: agent.timeoutSecs,
            enabled: enabled
        )
    }

    func updateAcpAgentSettings(
        id: String,
        name: String,
        command: String,
        args: [String],
        env: [String: String],
        transport: AcpTransport,
        endpoint: String?,
        authHeaderEnv: String?,
        headers: [String: String],
        connectTimeoutSecs: Int,
        allowRemote: Bool,
        autoApprove: Bool,
        timeoutSecs: Int,
        enabled: Bool
    ) async throws -> AcpAgent {
        var params: [String: JSONValue] = [
            "id": .string(id),
            "name": .string(name),
            "command": .string(command),
            "args": .array(args.map(JSONValue.string)),
            "env": .object(env.mapValues(JSONValue.string)),
            "enabled": .bool(enabled),
            "auto_approve": .bool(autoApprove),
            "timeout_secs": .number(Double(timeoutSecs)),
            "transport": .string(transport.rawValue),
            "headers": .object(headers.mapValues(JSONValue.string)),
            "connect_timeout_secs": .number(Double(connectTimeoutSecs)),
            "allow_remote": .bool(allowRemote),
        ]
        if let endpoint {
            params["endpoint"] = .string(endpoint)
        }
        if let authHeaderEnv {
            params["auth_header_env"] = .string(authHeaderEnv)
        }
        return try await request(method: "acp.agent.update", params: params)
            .decode(AcpAgentResult.self)
            .agent
    }

    func removeAcpAgent(id: String) async throws -> Bool {
        try await request(
            method: "acp.agent.remove",
            params: ["agent_id": .string(id)]
        )
        .decode(AcpRemoveResult.self)
        .removed
    }

    func probeAcpAgent(id: String, projectID: String?) async throws -> AcpProbeResult {
        var params: [String: JSONValue] = ["agent_id": .string(id)]
        if let projectID {
            params["project_id"] = .string(projectID)
        }
        return try await request(method: "acp.agent.probe", params: params)
            .decode(AcpProbeResult.self)
    }

    func listMcpServers() async throws -> [McpServer] {
        try await request(method: "mcp.server.list", params: [:])
            .decode(McpServerListResult.self)
            .servers
    }

    func probeMcpServer(serverID: String) async throws -> McpProbeResult {
        try await request(
            method: "mcp.server.probe",
            params: ["server_id": .string(serverID)]
        )
        .decode(McpProbeResult.self)
    }

    func addMcpServer(
        name: String,
        transport: String,
        command: String,
        args: [String],
        env: [String: String],
        url: String?,
        headers: [String: String]
    ) async throws -> McpServer {
        var params: [String: JSONValue] = [
            "name": .string(name),
            "transport": .string(transport),
            "command": .string(command),
            "args": .array(args.map(JSONValue.string)),
            "env": .object(env.mapValues(JSONValue.string)),
            "headers": .object(headers.mapValues(JSONValue.string)),
            "enabled": .bool(true),
        ]
        if let url {
            params["url"] = .string(url)
        }
        return try await request(method: "mcp.server.add", params: params)
            .decode(McpServerResult.self)
            .server
    }

    func updateMcpServer(
        id: String,
        name: String,
        transport: String,
        command: String,
        args: [String],
        env: [String: String],
        url: String?,
        headers: [String: String],
        enabled: Bool
    ) async throws -> McpServer {
        var params: [String: JSONValue] = [
            "id": .string(id),
            "name": .string(name),
            "transport": .string(transport),
            "command": .string(command),
            "args": .array(args.map(JSONValue.string)),
            "env": .object(env.mapValues(JSONValue.string)),
            "headers": .object(headers.mapValues(JSONValue.string)),
            "enabled": .bool(enabled),
        ]
        if let url {
            params["url"] = .string(url)
        }
        return try await request(method: "mcp.server.update", params: params)
            .decode(McpServerResult.self)
            .server
    }

    func removeMcpServer(id: String) async throws -> Bool {
        try await request(
            method: "mcp.server.remove",
            params: ["server_id": .string(id)]
        )
        .decode(McpRemoveResult.self)
        .removed
    }

    func listMcpTools(serverID: String) async throws -> [McpTool] {
        try await request(
            method: "mcp.tools",
            params: ["server_id": .string(serverID)]
        )
        .decode(McpToolListResult.self)
        .tools
    }

    func listMcpResources(serverID: String) async throws -> McpResourceListResult {
        try await request(
            method: "mcp.resources",
            params: ["server_id": .string(serverID)]
        )
        .decode(McpResourceListResult.self)
    }

    func listMcpPrompts(serverID: String) async throws -> McpPromptListResult {
        try await request(
            method: "mcp.prompts",
            params: ["server_id": .string(serverID)]
        )
        .decode(McpPromptListResult.self)
    }

    func callMcpTool(serverID: String, tool: String, arguments: JSONValue) async throws -> McpCallResult {
        let params: [String: JSONValue] = [
            "server_id": .string(serverID),
            "tool": .string(tool),
            "arguments": arguments,
        ]
        return try await request(method: "mcp.call", params: params)
            .decode(McpCallResult.self)
    }

    func gitLog(sessionID: String, limit: Int = 50) async throws -> GitLogResult {
        try await request(
            method: "git.log",
            params: [
                "session_id": .string(sessionID),
                "limit": .number(Double(limit)),
            ]
        )
        .decode(GitLogResult.self)
    }

    func gitShow(sessionID: String, commit: String) async throws -> GitShowResult {
        try await request(
            method: "git.show",
            params: ["session_id": .string(sessionID), "commit": .string(commit)]
        )
        .decode(GitShowResult.self)
    }

    func workspaceTree(sessionID: String) async throws -> WorkspaceTreeResult {
        try await request(
            method: "workspace.tree",
            params: ["session_id": .string(sessionID)]
        )
        .decode(WorkspaceTreeResult.self)
    }

    func workspaceList(
        sessionID: String,
        path: String,
        offset: Int = 0,
        limit: Int = 500
    ) async throws -> WorkspaceListResult {
        try await request(
            method: "workspace.list",
            params: [
                "session_id": .string(sessionID),
                "path": .string(path),
                "offset": .number(Double(offset)),
                "limit": .number(Double(limit)),
            ]
        )
        .decode(WorkspaceListResult.self)
    }

    func workspaceSearch(
        sessionID: String,
        query: String,
        limit: Int = 300
    ) async throws -> WorkspaceSearchResult {
        try await request(
            method: "workspace.search",
            params: [
                "session_id": .string(sessionID),
                "query": .string(query),
                "limit": .number(Double(limit)),
            ]
        )
        .decode(WorkspaceSearchResult.self)
    }

    func workspaceGrep(
        sessionID: String,
        query: String,
        path: String? = nil,
        caseSensitive: Bool = false,
        maxResults: Int = 200
    ) async throws -> WorkspaceGrepResult {
        try await request(
            method: "workspace.grep",
            params: [
                "session_id": .string(sessionID),
                "query": .string(query),
                "path": path.map(JSONValue.string) ?? .null,
                "case_sensitive": .bool(caseSensitive),
                "max_results": .number(Double(maxResults)),
            ]
        )
        .decode(WorkspaceGrepResult.self)
    }

    func workspaceFile(sessionID: String, path: String) async throws -> WorkspaceFileResult {
        try await request(
            method: "workspace.file",
            params: ["session_id": .string(sessionID), "path": .string(path)]
        )
        .decode(WorkspaceFileResult.self)
    }

    func workspaceWrite(
        sessionID: String,
        path: String,
        content: String,
        expectedSha256: String?
    ) async throws -> WorkspaceWriteResult {
        let params: [String: JSONValue] = [
            "session_id": .string(sessionID),
            "path": .string(path),
            "content": .string(content),
            "expected_sha256": expectedSha256.map(JSONValue.string) ?? .null,
        ]
        return try await request(method: "workspace.write", params: params)
            .decode(WorkspaceWriteResult.self)
    }

    func citationAudit(sessionID: String) async throws -> SessionCitationAuditResult {
        try await request(
            method: "session.citation_audit",
            params: ["session_id": .string(sessionID)]
        )
        .decode(SessionCitationAuditResult.self)
    }

    func skillActivations(sessionID: String) async throws -> SkillActivationsResult {
        try await request(
            method: "skill.activations",
            params: ["session_id": .string(sessionID)]
        )
        .decode(SkillActivationsResult.self)
    }

    func skills(
        projectID: String,
        includeDisabled: Bool = true
    ) async throws -> SkillListResult {
        try await request(
            method: "skill.list",
            params: [
                "project_id": .string(projectID),
                "include_disabled": .bool(includeDisabled),
            ]
        )
        .decode(SkillListResult.self)
    }

    func createSkill(
        projectID: String,
        name: String,
        description: String,
        whenToUse: String,
        version: String?,
        instructions: String,
        toolAllow: [String],
        toolDeny: [String],
        profiles: [String],
        roles: [String]
    ) async throws -> ProjectSkill {
        try await request(
            method: "skill.create",
            params: [
                "project_id": .string(projectID),
                "name": .string(name),
                "description": .string(description),
                "when_to_use": .string(whenToUse),
                "version": version.map(JSONValue.string) ?? .null,
                "instructions": .string(instructions),
                "tool_allow": .array(toolAllow.map(JSONValue.string)),
                "tool_deny": .array(toolDeny.map(JSONValue.string)),
                "profiles": .array(profiles.map(JSONValue.string)),
                "roles": .array(roles.map(JSONValue.string)),
            ]
        )
        .decode(ProjectSkill.self)
    }

    func importSkill(projectID: String, path: String) async throws -> ProjectSkill {
        try await request(
            method: "skill.import",
            params: [
                "project_id": .string(projectID),
                "path": .string(path),
            ]
        )
        .decode(ProjectSkill.self)
    }

    func updateSkill(
        id: String,
        name: String,
        description: String,
        whenToUse: String,
        version: String?,
        instructions: String,
        toolAllow: [String],
        toolDeny: [String],
        profiles: [String],
        roles: [String]
    ) async throws -> ProjectSkill {
        try await request(
            method: "skill.update",
            params: [
                "id": .string(id),
                "name": .string(name),
                "description": .string(description),
                "when_to_use": .string(whenToUse),
                "version": version.map(JSONValue.string) ?? .null,
                "instructions": .string(instructions),
                "tool_allow": .array(toolAllow.map(JSONValue.string)),
                "tool_deny": .array(toolDeny.map(JSONValue.string)),
                "profiles": .array(profiles.map(JSONValue.string)),
                "roles": .array(roles.map(JSONValue.string)),
            ]
        )
        .decode(ProjectSkill.self)
    }

    func setSkillEnabled(id: String, enabled: Bool) async throws -> ProjectSkill {
        try await request(
            method: "skill.set_enabled",
            params: ["id": .string(id), "enabled": .bool(enabled)]
        )
        .decode(ProjectSkill.self)
    }

    func deleteSkill(id: String) async throws -> SkillDeleteResult {
        try await request(method: "skill.delete", params: ["id": .string(id)])
            .decode(SkillDeleteResult.self)
    }

    /// Bounded, read-only project claim evidence. The daemon clamps the limit
    /// to 1...500; the card never creates, verifies, supersedes, or archives.
    func claims(
        projectID: String,
        status: String? = nil,
        keyPrefix: String? = nil,
        limit: Int = 20
    ) async throws -> ProjectClaimListResult {
        var params: [String: JSONValue] = [
            "project_id": .string(projectID),
            "limit": .number(Double(ClaimLedgerRequestLimit.clamp(limit))),
        ]
        if let status, !status.isEmpty {
            params["status"] = .string(status)
        }
        if let keyPrefix, !keyPrefix.isEmpty {
            params["key_prefix"] = .string(keyPrefix)
        }
        return try await request(method: "claim.list", params: params)
            .decode(ProjectClaimListResult.self)
    }

    /// Read-only exact-substring quote presence over local source chunks. This
    /// never fetches a URL, verifies semantic support, or changes the claim.
    func claimCheck(claimID: String) async throws -> ProjectClaimCheckResult {
        try await request(
            method: "claim.check",
            params: ["claim_id": .string(claimID)]
        )
        .decode(ProjectClaimCheckResult.self)
    }

    /// Bounded metadata-only claim audit history. The daemon clamps the limit
    /// to 1...200; the detail sheet asks for at most 50 newest events.
    func claimHistory(
        claimID: String,
        limit: Int = ClaimHistoryRequestLimit.detailLimit
    ) async throws -> ProjectClaimHistoryResult {
        try await request(
            method: "claim.history",
            params: [
                "claim_id": .string(claimID),
                "limit": .number(Double(ClaimHistoryRequestLimit.clamp(limit))),
            ]
        )
        .decode(ProjectClaimHistoryResult.self)
    }

    /// Bounded, read-only same-key grouping. The daemon clamps the group limit
    /// to 1...200; grouping is by operator key, not semantic contradiction
    /// detection, and this call never resolves a claim.
    func claimConflicts(
        projectID: String,
        limit: Int = ClaimConflictsRequestLimit.cardGroupLimit
    ) async throws -> ProjectClaimConflictsResult {
        try await request(
            method: "claim.conflicts",
            params: [
                "project_id": .string(projectID),
                "limit": .number(Double(ClaimConflictsRequestLimit.clamp(limit))),
            ]
        )
        .decode(ProjectClaimConflictsResult.self)
    }

    func sources(
        projectID: String,
        query: String? = nil,
        status: String? = nil,
        limit: Int = 100
    ) async throws -> SourceListResult {
        try await request(
            method: "source.list",
            params: [
                "project_id": .string(projectID),
                "query": query.map(JSONValue.string) ?? .null,
                "status": status.map(JSONValue.string) ?? .null,
                "limit": .number(Double(limit)),
            ]
        )
        .decode(SourceListResult.self)
    }

    func sourceGet(
        sourceID: String,
        offset: Int = 0,
        limit: Int = 20
    ) async throws -> SourceGetResult {
        try await request(
            method: "source.get",
            params: [
                "source_id": .string(sourceID),
                "offset": .number(Double(offset)),
                "limit": .number(Double(limit)),
            ]
        )
        .decode(SourceGetResult.self)
    }

    func addSourceNote(
        projectID: String,
        collection: String? = nil,
        title: String,
        content: String
    ) async throws -> ProjectSource {
        try await request(
            method: "source.add_note",
            params: [
                "project_id": .string(projectID),
                "collection": collection.map(JSONValue.string) ?? .null,
                "title": .string(title),
                "content": .string(content),
            ]
        )
        .decode(ProjectSource.self)
    }

    func addSourceFile(
        projectID: String,
        collection: String? = nil,
        path: String,
        title: String? = nil
    ) async throws -> ProjectSource {
        try await request(
            method: "source.add_file",
            params: [
                "project_id": .string(projectID),
                "collection": collection.map(JSONValue.string) ?? .null,
                "path": .string(path),
                "title": title.map(JSONValue.string) ?? .null,
            ]
        )
        .decode(ProjectSource.self)
    }

    func addSourceURL(
        projectID: String,
        collection: String? = nil,
        url: String,
        title: String? = nil
    ) async throws -> ProjectSource {
        try await request(
            method: "source.add_url",
            params: [
                "project_id": .string(projectID),
                "collection": collection.map(JSONValue.string) ?? .null,
                "url": .string(url),
                "title": title.map(JSONValue.string) ?? .null,
            ]
        )
        .decode(ProjectSource.self)
    }

    func importSources(
        projectID: String,
        collection: String? = nil,
        path: String? = nil,
        maxFiles: Int = 100
    ) async throws -> SourceImportResult {
        try await request(
            method: "source.import",
            params: [
                "project_id": .string(projectID),
                "collection": collection.map(JSONValue.string) ?? .null,
                "path": path.map(JSONValue.string) ?? .null,
                "max_files": .number(Double(maxFiles)),
            ]
        )
        .decode(SourceImportResult.self)
    }

    func deleteSource(sourceID: String) async throws -> SourceDeleteResult {
        try await request(
            method: "source.delete",
            params: ["source_id": .string(sourceID)]
        )
        .decode(SourceDeleteResult.self)
    }

    func refreshSource(sourceID: String) async throws -> SourceReindexResult {
        try await request(
            method: "source.refresh",
            params: ["source_id": .string(sourceID)]
        )
        .decode(SourceReindexResult.self)
    }

    func reindexSource(sourceID: String) async throws -> SourceReindexResult {
        try await request(
            method: "source.reindex",
            params: ["source_id": .string(sourceID)]
        )
        .decode(SourceReindexResult.self)
    }

    func searchSources(
        projectID: String,
        query: String,
        sourceIDs: [String] = [],
        collections: [String] = [],
        labels: [String] = [],
        limit: Int = 8,
        mode: SourceSearchMode? = nil
    ) async throws -> SourceSearchResult {
        try await request(
            method: "source.search",
            params: [
                "project_id": .string(projectID),
                "query": .string(query),
                "source_ids": .array(sourceIDs.map(JSONValue.string)),
                "collections": .array(collections.map(JSONValue.string)),
                "labels": .array(labels.map(JSONValue.string)),
                "limit": .number(Double(limit)),
                "mode": mode?.protocolValue.map { .string($0.rawValue) } ?? .null,
            ]
        )
        .decode(SourceSearchResult.self)
    }

    func sourceEmbeddingStatus(projectID: String) async throws -> SourceEmbeddingStatusResult {
        try await request(
            method: "source.embedding.status",
            params: ["project_id": .string(projectID)]
        )
        .decode(SourceEmbeddingStatusResult.self)
    }

    func reindexSourceEmbeddings(projectID: String) async throws -> SourceEmbeddingReindexResult {
        try await request(
            method: "source.embedding.reindex",
            params: ["project_id": .string(projectID)]
        )
        .decode(SourceEmbeddingReindexResult.self)
    }

    func sourceEmbeddingPolicy(projectID: String) async throws -> SourceEmbeddingPolicyResult {
        try await request(
            method: "source.embedding.policy.get",
            params: ["project_id": .string(projectID)]
        )
        .decode(SourceEmbeddingPolicyResult.self)
    }

    func setSourceEmbeddingPolicy(
        projectID: String,
        policy: SourceEmbeddingPolicy
    ) async throws -> SourceEmbeddingPolicyResult {
        try await request(
            method: "source.embedding.policy.set",
            params: [
                "project_id": .string(projectID),
                "policy": .object(policy.jsonObject()),
            ]
        )
        .decode(SourceEmbeddingPolicyResult.self)
    }

    func sourceRetrievalPolicy(projectID: String) async throws -> SourceRetrievalPolicyResult {
        try await request(
            method: "source.retrieval.policy.get",
            params: ["project_id": .string(projectID)]
        )
        .decode(SourceRetrievalPolicyResult.self)
    }

    func setSourceRetrievalPolicy(
        projectID: String,
        policy: SourceRetrievalPolicy
    ) async throws -> SourceRetrievalPolicyResult {
        try await request(
            method: "source.retrieval.policy.set",
            params: [
                "project_id": .string(projectID),
                "policy": .object(policy.jsonObject()),
            ]
        )
        .decode(SourceRetrievalPolicyResult.self)
    }

    func sourceIndexStatus(projectID: String) async throws -> SourceIndexStatusResult {
        try await request(
            method: "source.embedding.index_status",
            params: ["project_id": .string(projectID)]
        )
        .decode(SourceIndexStatusResult.self)
    }

    func rebuildSourceIndex(projectID: String) async throws -> SourceIndexRebuildResult {
        try await request(
            method: "source.embedding.index_rebuild",
            params: ["project_id": .string(projectID)]
        )
        .decode(SourceIndexRebuildResult.self)
    }

    func sourceCollections(projectID: String) async throws -> SourceCollectionsResult {
        try await request(
            method: "source.collections",
            params: ["project_id": .string(projectID)]
        )
        .decode(SourceCollectionsResult.self)
    }

    func updateSourceMetadata(
        sourceID: String,
        title: String,
        collection: String?,
        labels: [String]
    ) async throws -> ProjectSource {
        try await request(
            method: "source.update",
            params: [
                "source_id": .string(sourceID),
                "title": .string(title),
                "collection": collection.map(JSONValue.string) ?? .null,
                "labels": .array(labels.map(JSONValue.string)),
            ]
        )
        .decode(ProjectSource.self)
    }

    func setSourceCollection(
        sourceID: String,
        collection: String?
    ) async throws -> ProjectSource {
        try await request(
            method: "source.set_collection",
            params: [
                "source_id": .string(sourceID),
                "collection": collection.map(JSONValue.string) ?? .null,
            ]
        )
        .decode(ProjectSource.self)
    }

    func setSourceLabels(sourceID: String, labels: [String]) async throws -> ProjectSource {
        try await request(
            method: "source.set_labels",
            params: [
                "source_id": .string(sourceID),
                "labels": .array(labels.map(JSONValue.string)),
            ]
        )
        .decode(ProjectSource.self)
    }

    func schedulerStatus(projectID: String?) async throws -> SchedulerStatusResult {
        try await request(
            method: "scheduler.status",
            params: ["project_id": projectID.map(JSONValue.string) ?? .null]
        )
        .decode(SchedulerStatusResult.self)
    }

    func taskQueue(projectID: String?, sessionID: String?) async throws -> TaskQueueResult {
        try await request(
            method: "task.queue",
            params: [
                "project_id": projectID.map(JSONValue.string) ?? .null,
                "session_id": sessionID.map(JSONValue.string) ?? .null,
            ]
        )
        .decode(TaskQueueResult.self)
    }

    func orchestrationPolicy(projectID: String) async throws -> OrchestrationPolicy {
        try await request(
            method: "orchestration.policy.get",
            params: ["project_id": .string(projectID)]
        )
        .decode(OrchestrationPolicyResult.self)
        .policy
    }

    func setOrchestrationPolicy(
        projectID: String,
        policy: OrchestrationPolicy
    ) async throws -> OrchestrationPolicy {
        let params: [String: JSONValue] = try [
            "project_id": .string(projectID),
            "policy": jsonValue(policy),
        ]
        return try await request(method: "orchestration.policy.set", params: params)
            .decode(OrchestrationPolicyResult.self)
            .policy
    }

    func orchestrationOverview(
        projectID: String?,
        limit: Int = 20
    ) async throws -> OrchestrationOverviewResult {
        var params: [String: JSONValue] = ["limit": .number(Double(limit))]
        params["project_id"] = projectID.map(JSONValue.string) ?? .null
        return try await request(method: "orchestration.overview", params: params)
            .decode(OrchestrationOverviewResult.self)
    }

    func runtimeLeases() async throws -> RuntimeLeaseListResult {
        try await request(method: "runtime.leases", params: [:])
            .decode(RuntimeLeaseListResult.self)
    }

    func sweepRuntimeLeases() async throws -> Int {
        try await request(method: "runtime.leases.sweep", params: [:])
            .decode(RuntimeLeaseSweepResult.self)
            .removed
    }

    func previewOrchestration(sessionID: String) async throws -> OrchestrationPreviewResult {
        try await request(
            method: "orchestration.preview",
            params: ["session_id": .string(sessionID)]
        )
        .decode(OrchestrationPreviewResult.self)
    }

    func advanceOrchestration(sessionID: String) async throws -> [OrchestrationDecision] {
        try await request(
            method: "orchestration.advance",
            params: ["session_id": .string(sessionID)]
        )
        .decode(OrchestrationAdvanceResult.self)
        .actions
    }

    func orchestrationSnapshot(sessionID: String) async throws -> OrchestrationSnapshot {
        try await request(
            method: "orchestration.snapshot",
            params: ["session_id": .string(sessionID)]
        )
        .decode(OrchestrationSnapshotResult.self)
        .snapshot
    }

    func steerSession(
        sessionID: String,
        body: String,
        agentID: String?,
        taskID: String?,
        operationID: String? = nil
    ) async throws -> SessionSteerResult {
        var params: [String: JSONValue] = [
            "session_id": .string(sessionID),
            "body": .string(body),
            "agent_id": agentID.map(JSONValue.string) ?? .null,
            "task_id": taskID.map(JSONValue.string) ?? .null,
        ]
        if let operationID, !operationID.isEmpty {
            params["operation_id"] = .string(operationID)
        }
        return try await request(method: "session.steer", params: params)
            .decode(SessionSteerResult.self)
    }

    func sessionSteering(
        sessionID: String,
        status: String?,
        limit: Int?
    ) async throws -> SessionSteeringResult {
        try await request(
            method: "session.steering",
            params: [
                "session_id": .string(sessionID),
                "status": status.map(JSONValue.string) ?? .null,
                "limit": limit.map { .number(Double($0)) } ?? .null,
            ]
        )
        .decode(SessionSteeringResult.self)
    }

    func cancelSteering(id: String) async throws -> SessionSteeringCancelResult {
        try await request(
            method: "session.steering.cancel",
            params: ["id": .string(id)]
        )
        .decode(SessionSteeringCancelResult.self)
    }

    func deferSession(
        sessionID: String,
        body: String,
        watchTaskIDs: [String],
        watchMode: String,
        afterSecs: UInt64?,
        deadlineAt: String?,
        operationID: String? = nil
    ) async throws -> SessionDeferResult {
        var params: [String: JSONValue] = [
            "session_id": .string(sessionID),
            "body": .string(body),
            "watch_task_ids": .array(watchTaskIDs.map(JSONValue.string)),
            "watch_mode": .string(watchMode),
            "after_secs": afterSecs.map { .number(Double($0)) } ?? .null,
            "deadline_at": deadlineAt.map(JSONValue.string) ?? .null,
        ]
        if let operationID, !operationID.isEmpty {
            params["operation_id"] = .string(operationID)
        }
        return try await request(method: "session.defer", params: params)
            .decode(SessionDeferResult.self)
    }

    func sessionContinuations(
        sessionID: String,
        status: String?,
        limit: Int?
    ) async throws -> SessionContinuationsResult {
        try await request(
            method: "session.continuations",
            params: [
                "session_id": .string(sessionID),
                "status": status.map(JSONValue.string) ?? .null,
                "limit": limit.map { .number(Double($0)) } ?? .null,
            ]
        )
        .decode(SessionContinuationsResult.self)
    }

    func cancelContinuation(id: String) async throws -> SessionContinuationCancelResult {
        try await request(
            method: "session.continuation.cancel",
            params: ["id": .string(id)]
        )
        .decode(SessionContinuationCancelResult.self)
    }

    func orchestrationRecoveries(
        sessionID: String
    ) async throws -> OrchestrationRecoveriesResult {
        try await request(
            method: "orchestration.recoveries",
            params: ["session_id": .string(sessionID)]
        )
        .decode(OrchestrationRecoveriesResult.self)
    }

    func sessionStalls(sessionID: String) async throws -> SessionStallsResult {
        try await request(
            method: "session.stalls",
            params: ["session_id": .string(sessionID)]
        )
        .decode(SessionStallsResult.self)
    }

    func planRevisions(sessionID: String) async throws -> [PlanRevisionInfo] {
        try await request(
            method: "team_plan.revisions",
            params: ["session_id": .string(sessionID)]
        )
        .decode(PlanRevisionListResult.self)
        .revisions
    }

    func planRevisionDetail(
        sessionID: String,
        revision: Int
    ) async throws -> PlanRevisionDetailResult {
        try await request(
            method: "team_plan.revision",
            params: [
                "session_id": .string(sessionID),
                "revision": .number(Double(revision)),
            ]
        )
        .decode(PlanRevisionDetailResult.self)
    }

    func restoreTeamPlanRevision(
        sessionID: String,
        revision: Int,
        reason: String,
        expectedRevision: Int?
    ) async throws -> ReviseTeamPlanResult {
        var params: [String: JSONValue] = [
            "session_id": .string(sessionID),
            "revision": .number(Double(revision)),
            "reason": .string(reason),
        ]
        params["expected_revision"] = expectedRevision.map { .number(Double($0)) } ?? .null
        return try await request(method: "team_plan.restore", params: params)
            .decode(ReviseTeamPlanResult.self)
    }

    func editPlanTask(
        sessionID: String,
        task: PlanTask,
        reason: String,
        expectedRevision: Int?
    ) async throws -> ReviseTeamPlanResult {
        var params: [String: JSONValue] = try [
            "session_id": .string(sessionID),
            "task": jsonValue(task),
            "reason": .string(reason),
        ]
        params["expected_revision"] = expectedRevision.map { .number(Double($0)) } ?? .null
        return try await request(method: "team_plan.task_edit", params: params)
            .decode(ReviseTeamPlanResult.self)
    }

    func reviseTeamPlan(
        sessionID: String,
        plan: TeamPlan,
        reason: String,
        expectedRevision: Int?
    ) async throws -> ReviseTeamPlanResult {
        var params: [String: JSONValue] = try [
            "session_id": .string(sessionID),
            "plan": jsonValue(plan),
            "reason": .string(reason),
        ]
        params["expected_revision"] = expectedRevision.map { .number(Double($0)) } ?? .null
        return try await request(method: "team_plan.revise", params: params)
            .decode(ReviseTeamPlanResult.self)
    }

    func coordinationNote(
        sessionID: String,
        action: String,
        taskID: String?,
        targetAgentID: String?,
        targetNoteID: String?,
        message: String,
        severity: String
    ) async throws -> String {
        var params: [String: JSONValue] = [
            "session_id": .string(sessionID),
            "action": .string(action),
            "message": .string(message),
            "severity": .string(severity),
        ]
        params["task_id"] = taskID.map(JSONValue.string) ?? .null
        params["target_agent_id"] = targetAgentID.map(JSONValue.string) ?? .null
        params["target_note_id"] = targetNoteID.map(JSONValue.string) ?? .null
        return try await request(method: "coordination.note", params: params)
            .decode(CoordinationNoteResult.self)
            .noteId
    }

    func dispatchTask(sessionID: String) async throws -> Bool {
        try await request(
            method: "task.dispatch",
            params: ["session_id": .string(sessionID)]
        )
        .decode(TaskDispatchResult.self)
        .started
    }

    func retryTask(sessionID: String, taskID: String) async throws -> SchedulerTask {
        try await request(
            method: "task.retry",
            params: ["session_id": .string(sessionID), "task_id": .string(taskID)]
        )
        .decode(TaskActionResult.self)
        .task
    }

    func pauseTask(sessionID: String, taskID: String) async throws -> SchedulerTask {
        try await request(
            method: "task.pause",
            params: ["session_id": .string(sessionID), "task_id": .string(taskID)]
        )
        .decode(TaskActionResult.self)
        .task
    }

    func resumeTask(sessionID: String, taskID: String) async throws -> SchedulerTask {
        try await request(
            method: "task.resume",
            params: ["session_id": .string(sessionID), "task_id": .string(taskID)]
        )
        .decode(TaskActionResult.self)
        .task
    }

    func cancelTask(sessionID: String, taskID: String) async throws -> SchedulerTask {
        try await request(
            method: "task.cancel",
            params: ["session_id": .string(sessionID), "task_id": .string(taskID)]
        )
        .decode(TaskActionResult.self)
        .task
    }

    func skipTask(sessionID: String, taskID: String) async throws -> SchedulerTask {
        try await request(
            method: "task.skip",
            params: ["session_id": .string(sessionID), "task_id": .string(taskID)]
        )
        .decode(TaskActionResult.self)
        .task
    }

    func openTerminal(sessionID: String, cols: Int, rows: Int) async throws -> TerminalOpenResult {
        try await request(
            method: "terminal.open",
            params: [
                "session_id": .string(sessionID),
                "cols": .number(Double(cols)),
                "rows": .number(Double(rows)),
            ]
        )
        .decode(TerminalOpenResult.self)
    }

    func writeTerminal(terminalID: String, data: Data) async throws -> Bool {
        try await request(
            method: "terminal.write",
            params: [
                "terminal_id": .string(terminalID),
                "data": .string(data.base64EncodedString()),
            ]
        )
        .decode(TerminalWriteResult.self)
        .written
    }

    func readTerminal(terminalID: String, afterSeq: UInt64) async throws -> TerminalReadResult {
        try await request(
            method: "terminal.read",
            params: [
                "terminal_id": .string(terminalID),
                "after_seq": .number(Double(afterSeq)),
            ]
        )
        .decode(TerminalReadResult.self)
    }

    func resizeTerminal(terminalID: String, cols: Int, rows: Int) async throws -> Bool {
        try await request(
            method: "terminal.resize",
            params: [
                "terminal_id": .string(terminalID),
                "cols": .number(Double(cols)),
                "rows": .number(Double(rows)),
            ]
        )
        .decode(TerminalResizeResult.self)
        .resized
    }

    func closeTerminal(terminalID: String) async throws -> TerminalCloseResult {
        try await request(
            method: "terminal.close",
            params: ["terminal_id": .string(terminalID)]
        )
        .decode(TerminalCloseResult.self)
    }

    func openConsole(sessionID: String) async throws -> ConsoleOpenResult {
        try await request(
            method: "console.open",
            params: ["session_id": .string(sessionID)]
        )
        .decode(ConsoleOpenResult.self)
    }

    func writeConsole(consoleID: String, data: String) async throws -> Bool {
        try await request(
            method: "console.write",
            params: ["console_id": .string(consoleID), "data": .string(data)]
        )
        .decode(ConsoleWriteResult.self)
        .written
    }

    func readConsole(consoleID: String, afterSeq: UInt64) async throws -> ConsoleReadResult {
        try await request(
            method: "console.read",
            params: [
                "console_id": .string(consoleID),
                "after_seq": .number(Double(afterSeq)),
            ]
        )
        .decode(ConsoleReadResult.self)
    }

    func signalConsole(consoleID: String, signal: String) async throws -> Bool {
        try await request(
            method: "console.signal",
            params: ["console_id": .string(consoleID), "signal": .string(signal)]
        )
        .decode(ConsoleSignalResult.self)
        .signaled
    }

    func closeConsole(consoleID: String) async throws -> ConsoleCloseResult {
        try await request(
            method: "console.close",
            params: ["console_id": .string(consoleID)]
        )
        .decode(ConsoleCloseResult.self)
    }

    func listProcesses(
        sessionID: String,
        includeFinished: Bool = true,
        limit: UInt32 = 50
    ) async throws -> ProcessListResult {
        try await request(
            method: "session.processes",
            params: [
                "session_id": .string(sessionID),
                "include_finished": .bool(includeFinished),
                "limit": .number(Double(limit)),
            ]
        )
        .decode(ProcessListResult.self)
    }

    func processLogs(
        sessionID: String,
        processID: String,
        offset: UInt64 = 0,
        maxBytes: UInt32 = 65536,
        maxLines: UInt32? = nil,
        fromEnd: Bool = false
    ) async throws -> ProcessLogsResult {
        var params: [String: JSONValue] = [
            "session_id": .string(sessionID),
            "process_id": .string(processID),
            "offset": .number(Double(offset)),
            "max_bytes": .number(Double(maxBytes)),
            "from_end": .bool(fromEnd),
        ]
        if let maxLines {
            params["max_lines"] = .number(Double(maxLines))
        }
        return try await request(method: "session.process.logs", params: params)
            .decode(ProcessLogsResult.self)
    }

    func stopProcess(
        sessionID: String,
        processID: String,
        signal: String = "TERM",
        graceSecs: UInt32 = 5
    ) async throws -> ProcessStopResult {
        try await request(
            method: "session.process.stop",
            params: [
                "session_id": .string(sessionID),
                "process_id": .string(processID),
                "signal": .string(signal),
                "grace_secs": .number(Double(graceSecs)),
            ]
        )
        .decode(ProcessStopResult.self)
    }

    func listQuestions(sessionID: String) async throws -> [Question] {
        let params: [String: JSONValue] = ["session_id": .string(sessionID)]
        return try await request(method: "question.list", params: params)
            .decode(QuestionListResult.self)
            .questions
    }

    func listAllQuestions() async throws -> [Question] {
        try await request(method: "question.list", params: [:])
            .decode(QuestionListResult.self)
            .questions
    }

    func answerQuestion(id: String, answer: String) async throws -> Bool {
        let params: [String: JSONValue] = [
            "question_id": .string(id),
            "answer": .string(answer),
        ]
        return try await request(method: "question.answer", params: params)
            .decode(AnswerQuestionResult.self)
            .answered
    }

    func listMemories(
        projectID: String,
        query: String?,
        kind: String?,
        status: String? = nil,
        includeStale: Bool = false,
        limit: Int = 50
    ) async throws -> [MemoryItem] {
        let params: [String: JSONValue] = [
            "project_id": .string(projectID),
            "query": query.map(JSONValue.string) ?? .null,
            "kind": kind.map(JSONValue.string) ?? .null,
            "status": status.map(JSONValue.string) ?? .null,
            "include_stale": .bool(includeStale),
            "limit": .number(Double(limit)),
        ]
        return try await request(method: "memory.list", params: params)
            .decode(MemoryListResult.self)
            .memories
    }

    func memoryUpdate(
        id: String,
        status: String?,
        pinned: Bool?,
        tags: [String]?
    ) async throws -> MemoryItem {
        let params: [String: JSONValue] = [
            "id": .string(id),
            "status": status.map(JSONValue.string) ?? .null,
            "pinned": pinned.map(JSONValue.bool) ?? .null,
            "tags": tags.map { .array($0.map(JSONValue.string)) } ?? .null,
        ]
        return try await request(method: "memory.update", params: params)
            .decode(MemoryUpdateResult.self)
            .memory
    }

    func memoryVerify(id: String) async throws -> MemoryVerifyResult {
        try await request(method: "memory.verify", params: ["id": .string(id)])
            .decode(MemoryVerifyResult.self)
    }

    func memorySweep(
        projectID: String,
        olderThanDays: Int?,
        dryRun: Bool
    ) async throws -> MemorySweepResult {
        let params: [String: JSONValue] = [
            "project_id": .string(projectID),
            "older_than_days": olderThanDays.map { .number(Double($0)) } ?? .null,
            "dry_run": .bool(dryRun),
        ]
        return try await request(method: "memory.sweep", params: params)
            .decode(MemorySweepResult.self)
    }

    func memoryStats(projectID: String) async throws -> MemoryStatsResult {
        try await request(
            method: "memory.stats",
            params: ["project_id": .string(projectID)]
        )
        .decode(MemoryStatsResult.self)
    }

    func memoryConflicts(
        projectID: String,
        status: String?,
        limit: Int
    ) async throws -> [MemoryConflict] {
        let params: [String: JSONValue] = [
            "project_id": .string(projectID),
            "status": status.map(JSONValue.string) ?? .null,
            "limit": .number(Double(limit)),
        ]
        return try await request(method: "memory.conflicts", params: params)
            .decode(MemoryConflictsResult.self)
            .conflicts
    }

    func scanMemoryConflicts(projectID: String) async throws -> MemoryConflictScanResult {
        try await request(
            method: "memory.conflict.scan",
            params: ["project_id": .string(projectID)]
        )
        .decode(MemoryConflictScanResult.self)
    }

    func resolveMemoryConflict(
        id: String,
        action: MemoryConflictResolution,
        note: String?
    ) async throws -> MemoryConflictResolveResult {
        let params: [String: JSONValue] = [
            "id": .string(id),
            "action": .string(action.rawValue),
            "note": note.map(JSONValue.string) ?? .null,
        ]
        return try await request(method: "memory.conflict.resolve", params: params)
            .decode(MemoryConflictResolveResult.self)
    }

    func memoryHealth(projectID: String) async throws -> MemoryHealthResult {
        try await request(
            method: "memory.health",
            params: ["project_id": .string(projectID)]
        )
        .decode(MemoryHealthResult.self)
    }

    func memoryEmbeddingsStatus(projectID: String) async throws -> MemoryEmbeddingsStatusResult {
        try await request(
            method: "memory.embeddings.status",
            params: ["project_id": .string(projectID)]
        )
        .decode(MemoryEmbeddingsStatusResult.self)
    }

    func rebuildMemoryEmbeddings(projectID: String) async throws -> MemoryEmbeddingsRebuildResult {
        try await request(
            method: "memory.embeddings.rebuild",
            params: ["project_id": .string(projectID)]
        )
        .decode(MemoryEmbeddingsRebuildResult.self)
    }

    func testMemoryEmbeddings(
        projectID: String,
        text: String?
    ) async throws -> MemoryEmbeddingsTestResult {
        try await request(
            method: "memory.embeddings.test",
            params: [
                "project_id": .string(projectID),
                "text": text.map(JSONValue.string) ?? .null,
            ]
        )
        .decode(MemoryEmbeddingsTestResult.self)
    }

    func memoryEmbeddingIndexStatus(
        projectID: String
    ) async throws -> MemoryEmbeddingsIndexStatusResult {
        try await request(
            method: "memory.embeddings.index.status",
            params: ["project_id": .string(projectID)]
        )
        .decode(MemoryEmbeddingsIndexStatusResult.self)
    }

    func rebuildMemoryEmbeddingIndex(
        projectID: String
    ) async throws -> MemoryEmbeddingsIndexRebuildResult {
        try await request(
            method: "memory.embeddings.index.rebuild",
            params: ["project_id": .string(projectID)]
        )
        .decode(MemoryEmbeddingsIndexRebuildResult.self)
    }

    func createMemory(
        sessionID: String,
        kind: String,
        title: String,
        body: String,
        tags: [String]
    ) async throws -> MemoryItem {
        let params: [String: JSONValue] = [
            "session_id": .string(sessionID),
            "kind": .string(kind),
            "title": .string(title),
            "body": .string(body),
            "tags": .array(tags.map(JSONValue.string)),
        ]
        return try await request(method: "memory.create", params: params)
            .decode(MemoryCreateResult.self)
            .memory
    }

    func memoryPolicy(projectID: String) async throws -> MemoryPolicy {
        try await request(
            method: "memory.policy.get",
            params: ["project_id": .string(projectID)]
        )
        .decode(MemoryPolicyResult.self)
        .policy
    }

    func setMemoryPolicy(
        projectID: String,
        policy: MemoryPolicy
    ) async throws -> MemoryPolicy {
        // Send every field: the daemon replaces the whole policy object, and
        // omitting v2 fields would silently reset verification TTLs or the
        // staleness sweep whenever retention is saved.
        let body: [String: JSONValue] = [
            "enabled": .bool(policy.enabled),
            "max_items": policy.maxItems.map { .number(Double($0)) } ?? .null,
            "max_age_days": policy.maxAgeDays.map { .number(Double($0)) } ?? .null,
            "task_result_verify_days": policy.taskResultVerifyDays.map { .number(Double($0)) }
                ?? .number(90),
            "default_verify_days": policy.defaultVerifyDays.map { .number(Double($0)) }
                ?? .number(365),
            "auto_supersede": .bool(policy.autoSupersede ?? true),
            "brief_max_chars": policy.briefMaxChars.map { .number(Double($0)) } ?? .number(4000),
            "sweep_stale": .bool(policy.sweepStale ?? false),
            "embedding": policy.embedding.map { .object($0.jsonObject()) } ?? .null,
        ]
        let params: [String: JSONValue] = [
            "project_id": .string(projectID),
            "policy": .object(body),
        ]
        return try await request(method: "memory.policy.set", params: params)
            .decode(MemoryPolicyResult.self)
            .policy
    }

    func deleteMemory(id: String) async throws -> MemoryDeleteResult {
        try await request(method: "memory.delete", params: ["id": .string(id)])
            .decode(MemoryDeleteResult.self)
    }

    func pruneMemories(
        projectID: String,
        olderThanDays: Int?,
        keepLatest: Int?,
        dryRun: Bool
    ) async throws -> MemoryPruneResult {
        let params: [String: JSONValue] = [
            "project_id": .string(projectID),
            "older_than_days": olderThanDays.map { .number(Double($0)) } ?? .null,
            "keep_latest": keepLatest.map { .number(Double($0)) } ?? .null,
            "dry_run": .bool(dryRun),
        ]
        return try await request(method: "memory.prune", params: params)
            .decode(MemoryPruneResult.self)
    }

    func projectUsage(projectID: String) async throws -> ProjectUsageResult {
        let params: [String: JSONValue] = ["project_id": .string(projectID)]
        return try await request(method: "project.usage", params: params)
            .decode(ProjectUsageResult.self)
    }

    func usageCsv(sessionID: String) async throws -> UsageCsvResult {
        let params: [String: JSONValue] = ["session_id": .string(sessionID)]
        return try await request(method: "session.usage_csv", params: params)
            .decode(UsageCsvResult.self)
    }

    func sessionDiff(sessionID: String) async throws -> SessionDiff {
        let params: [String: JSONValue] = ["session_id": .string(sessionID)]
        return try await request(method: "session.diff", params: params)
            .decode(SessionDiff.self)
    }

    func prompt(sessionID: String, content: String, operationID: String? = nil) async throws {
        var params: [String: JSONValue] = [
            "session_id": .string(sessionID),
            "content": .string(content),
        ]
        if let operationID, !operationID.isEmpty {
            params["operation_id"] = .string(operationID)
        }
        _ = try await request(method: "session.prompt", params: params)
    }

    func listApprovalGrants(projectID: String) async throws -> [ApprovalGrant] {
        try await request(
            method: "approval.grants",
            params: ["project_id": .string(projectID)]
        )
        .decode(ApprovalGrantListResult.self)
        .grants
    }

    func createApprovalGrant(
        projectID: String,
        tool: String,
        pathPrefix: String,
        includeChildren: Bool
    ) async throws -> ApprovalGrant {
        try await request(
            method: "approval.grant.create",
            params: [
                "project_id": .string(projectID),
                "tool": .string(tool),
                "path_prefix": .string(pathPrefix),
                "include_children": .bool(includeChildren),
            ]
        )
        .decode(ApprovalGrantCreateResult.self)
        .grant
    }

    func deleteApprovalGrant(id: String) async throws -> Bool {
        try await request(
            method: "approval.grant.delete",
            params: ["id": .string(id)]
        )
        .decode(ApprovalGrantDeleteResult.self)
        .deleted
    }

    func listApprovals(sessionID: String?) async throws -> [Approval] {
        let params: [String: JSONValue] = [
            "session_id": sessionID.map(JSONValue.string) ?? .null,
        ]
        return try await request(method: "approval.list", params: params)
            .decode(ApprovalListResult.self)
            .approvals
    }

    func setSessionPriority(sessionID: String, priority: Int) async throws -> SessionPriorityResult {
        try await request(
            method: "session.priority.set",
            params: [
                "session_id": .string(sessionID),
                "priority": .number(Double(priority)),
            ]
        )
        .decode(SessionPriorityResult.self)
    }

    func preemptSession(sessionID: String, reason: String? = nil) async throws -> SessionPreemptResult {
        var params: [String: JSONValue] = ["session_id": .string(sessionID)]
        if let reason, !reason.isEmpty {
            params["reason"] = .string(reason)
        }
        return try await request(method: "session.preempt", params: params)
            .decode(SessionPreemptResult.self)
    }

    func sessionPreemption(sessionID: String, limit: Int = 100) async throws -> SessionPreemptionResult {
        try await request(
            method: "session.preemption",
            params: [
                "session_id": .string(sessionID),
                "limit": .number(Double(limit)),
            ]
        )
        .decode(SessionPreemptionResult.self)
    }

    func preemptionOverview(projectID: String, limit: Int = 100) async throws -> PreemptionOverviewResult {
        try await request(
            method: "preemption.overview",
            params: [
                "project_id": .string(projectID),
                "limit": .number(Double(limit)),
            ]
        )
        .decode(PreemptionOverviewResult.self)
    }

    func preemptionPolicy(projectID: String) async throws -> PreemptionPolicy {
        try await request(
            method: "project.preemption_policy.get",
            params: ["project_id": .string(projectID)]
        )
        .decode(PreemptionPolicyResult.self)
        .policy
    }

    func setPreemptionPolicy(projectID: String, policy: PreemptionPolicy) async throws -> PreemptionPolicy {
        var object: [String: JSONValue] = [
            "enabled": .bool(policy.enabled),
            "provider_grace_ms": .number(Double(policy.providerGraceMs)),
            "tool_grace_ms": .number(Double(policy.toolGraceMs)),
            "kill_escalation_ms": .number(Double(policy.killEscalationMs)),
            "checkpoint_on_preempt": .bool(policy.checkpointOnPreempt),
        ]
        if let deadline = policy.toolDeadlineSecs {
            object["tool_deadline_secs"] = .number(Double(deadline))
        } else {
            object["tool_deadline_secs"] = .null
        }
        return try await request(
            method: "project.preemption_policy.set",
            params: [
                "project_id": .string(projectID),
                "policy": .object(object),
            ]
        )
        .decode(PreemptionPolicyResult.self)
        .policy
    }

    func cancelSession(sessionID: String) async throws -> Bool {
        let params: [String: JSONValue] = ["session_id": .string(sessionID)]
        return try await request(method: "session.cancel", params: params)
            .decode(CancelResult.self)
            .cancelled
    }

    func resolveApproval(id: String, approved: Bool) async throws -> Bool {
        let params: [String: JSONValue] = [
            "approval_id": .string(id),
            "approved": .bool(approved),
        ]
        return try await request(method: "approval.resolve", params: params)
            .decode(ResolveApprovalResult.self)
            .resolved
    }

    func approvalQueue(sessionID: String?, projectID: String?) async throws -> ApprovalQueueResult {
        try await request(
            method: "approval.queue",
            params: [
                "session_id": sessionID.map(JSONValue.string) ?? .null,
                "project_id": projectID.map(JSONValue.string) ?? .null,
            ]
        )
        .decode(ApprovalQueueResult.self)
    }

    func resolveApprovals(_ decisions: [(String, Bool)]) async throws -> ApprovalBatchResolveResult {
        let payload = decisions.map { id, approved in
            JSONValue.object([
                "approval_id": .string(id),
                "approved": .bool(approved),
            ])
        }
        return try await request(
            method: "approval.batch.resolve",
            params: ["decisions": .array(payload)]
        )
        .decode(ApprovalBatchResolveResult.self)
    }

    func listApprovalTemplates(projectID: String) async throws -> [ApprovalTemplate] {
        try await request(
            method: "approval.templates",
            params: ["project_id": .string(projectID)]
        )
        .decode(ApprovalTemplateListResult.self)
        .templates
    }

    func createApprovalTemplate(
        projectID: String,
        name: String,
        toolPattern: String,
        riskLevels: [String],
        pathGlobs: [String],
        action: String,
        expiresAt: String?,
        maxUses: Int?
    ) async throws -> ApprovalTemplate {
        try await request(
            method: "approval.template.create",
            params: [
                "project_id": .string(projectID),
                "name": .string(name),
                "tool_pattern": .string(toolPattern),
                "risk_levels": .array(riskLevels.map(JSONValue.string)),
                "path_globs": .array(pathGlobs.map(JSONValue.string)),
                "action": .string(action),
                "expires_at": expiresAt.map(JSONValue.string) ?? .null,
                "max_uses": maxUses.map { .number(Double($0)) } ?? .null,
                "created_by": .string("operator"),
            ]
        )
        .decode(ApprovalTemplateResult.self)
        .template
    }

    func updateApprovalTemplate(
        id: String,
        name: String,
        enabled: Bool,
        toolPattern: String,
        riskLevels: [String],
        pathGlobs: [String],
        action: String,
        expiresAt: String?,
        maxUses: Int?
    ) async throws -> ApprovalTemplate {
        try await request(
            method: "approval.template.update",
            params: [
                "id": .string(id),
                "name": .string(name),
                "enabled": .bool(enabled),
                "tool_pattern": .string(toolPattern),
                "risk_levels": .array(riskLevels.map(JSONValue.string)),
                "path_globs": .array(pathGlobs.map(JSONValue.string)),
                "action": .string(action),
                "expires_at": expiresAt.map(JSONValue.string) ?? .null,
                "max_uses": maxUses.map { .number(Double($0)) } ?? .null,
            ]
        )
        .decode(ApprovalTemplateResult.self)
        .template
    }

    func deleteApprovalTemplate(id: String) async throws -> Bool {
        try await request(
            method: "approval.template.delete",
            params: ["id": .string(id)]
        )
        .decode(ApprovalTemplateDeleteResult.self)
        .deleted
    }

    func createApprovalTemplateFromApproval(
        approvalID: String,
        name: String?,
        maxUses: Int,
        expiresAt: String?
    ) async throws -> ApprovalTemplate {
        try await request(
            method: "approval.template.from_approval",
            params: [
                "approval_id": .string(approvalID),
                "name": name.map(JSONValue.string) ?? .null,
                "max_uses": .number(Double(maxUses)),
                "expires_at": expiresAt.map(JSONValue.string) ?? .null,
            ]
        )
        .decode(ApprovalTemplateResult.self)
        .template
    }

    func attentionPolicy(projectID: String) async throws -> ApprovalPolicyResult {
        try await request(
            method: "approval.policy",
            params: ["project_id": .string(projectID)]
        )
        .decode(ApprovalPolicyResult.self)
    }

    func setAttentionPolicy(
        projectID: String,
        policy: AttentionPolicy
    ) async throws -> ApprovalPolicyResult {
        try await request(
            method: "approval.policy.set",
            params: [
                "project_id": .string(projectID),
                "policy": .object(policy.jsonObject),
            ]
        )
        .decode(ApprovalPolicyResult.self)
    }

    func agentInfo() async throws -> AgentInfo {
        try await request(method: "agent.info", params: [:])
            .decode(AgentInfo.self)
    }

    /// Change only the daemon approval mode. This intentionally does not
    /// rebuild the provider, so an env-only provider keeps its credentials.
    func setApprovalMode(_ mode: String) async throws -> AgentInfo {
        try await request(
            method: "agent.approval_mode.set",
            params: ["approval_mode": .string(mode)]
        )
        .decode(AgentInfo.self)
    }

    func configureAgent(
        kind: String,
        baseURL: String,
        model: String,
        roleModels: RoleModels? = nil,
        apiKey: String,
        maxManagers: Int,
        maxWorkers: Int,
        maxLabour: Int,
        autoExpandWorkers: Bool = false,
        contextWindow: Int? = nil,
        maxTurns: Int? = nil,
        approvalMode: String = AgentApprovalMode.smart.rawValue
    ) async throws -> AgentInfo {
        var params: [String: JSONValue] = [
            "provider": .string(kind),
            "base_url": .string(baseURL),
            "model": .string(model),
            "max_managers": .number(Double(maxManagers)),
            "max_workers": .number(Double(maxWorkers)),
            "max_labour": .number(Double(maxLabour)),
            "auto_expand_workers": .bool(autoExpandWorkers),
            "approval_mode": .string(approvalMode),
        ]
        if let roleModels {
            params["role_models"] = Self.roleModelsValue(roleModels)
        }
        if !apiKey.isEmpty {
            params["api_key"] = .string(apiKey)
        }
        if let contextWindow {
            params["context_window"] = .number(Double(contextWindow))
        }
        if let maxTurns {
            params["max_turns"] = .number(Double(maxTurns))
        }
        return try await request(method: "agent.configure", params: params)
            .decode(AgentInfo.self)
    }

    private static func roleModelsValue(_ models: RoleModels) -> JSONValue {
        func value(_ role: RoleModelConfig) -> JSONValue {
            var object: [String: JSONValue] = [:]
            if let model = role.model, !model.isEmpty {
                object["model"] = .string(model)
            }
            if let price = role.inputUsdPerMillion, price > 0 {
                object["input_usd_per_million"] = .number(price)
            }
            if let price = role.outputUsdPerMillion, price > 0 {
                object["output_usd_per_million"] = .number(price)
            }
            if let price = role.cacheReadUsdPerMillion, price > 0 {
                object["cache_read_usd_per_million"] = .number(price)
            }
            if let price = role.cacheWriteUsdPerMillion, price > 0 {
                object["cache_write_usd_per_million"] = .number(price)
            }
            if let contextWindow = role.contextWindow, contextWindow > 0 {
                object["context_window"] = .number(Double(contextWindow))
            }
            return .object(object)
        }
        return .object([
            "leader": value(models.leader),
            "manager": value(models.manager),
            "worker": value(models.worker),
            "verifier": value(models.verifier),
            "labour": value(models.labour),
        ])
    }

    private func jsonValue(_ value: some Encodable) throws -> JSONValue {
        let data = try JSONEncoder().encode(value)
        return try JSONDecoder().decode(JSONValue.self, from: data)
    }

    private func request(
        method: String,
        params: [String: JSONValue],
        timeout: Duration? = nil
    ) async throws -> JSONValue {
        guard isConnected, let socket else {
            throw CoreError.notConnected
        }
        let id = UUID().uuidString
        let payload = JSONValue.object([
            "jsonrpc": .string("2.0"),
            "id": .string(id),
            "method": .string(method),
            "params": .object(params),
        ])
        let data = try JSONEncoder().encode(payload)
        guard let text = String(data: data, encoding: .utf8) else {
            throw CoreError.invalidURL
        }
        let timeout = timeout ?? RPCTimeouts.timeout(for: method)

        return try await withTaskCancellationHandler {
            try await withCheckedThrowingContinuation { continuation in
                pending[id] = continuation
                requestTimeouts[id] = Task { [weak self] in
                    try? await Task.sleep(for: timeout)
                    await self?.timeoutRequest(id)
                }
                Task {
                    do {
                        try await socket.send(.string(text))
                    } catch {
                        self.failRequest(id, error)
                    }
                }
            }
        } onCancel: {
            // A caller that is cancelled (view/session change) should stop
            // waiting promptly. The daemon request itself is not replayed; the
            // operation id is what makes an explicit retry idempotent.
            Task {
                await self.cancelRequest(id)
            }
        }
    }

    private func receiveLoop(
        generation: UInt64,
        socket: URLSessionWebSocketTask
    ) async {
        while isConnected, isCurrentConnection(generation, socket: socket) {
            do {
                let message = try await socket.receive()
                // A reconnect may have happened while `receive` was suspended.
                // Never apply a message from the superseded socket.
                guard isCurrentConnection(generation, socket: socket) else { return }
                switch message {
                case let .string(text):
                    handle(text)
                case let .data(data):
                    if let text = String(data: data, encoding: .utf8) {
                        handle(text)
                    }
                @unknown default:
                    break
                }
            } catch {
                handleReceiveFailure(
                    error,
                    generation: generation,
                    socket: socket
                )
                return
            }
        }
    }

    private func isCurrentConnection(
        _ generation: UInt64,
        socket: URLSessionWebSocketTask
    ) -> Bool {
        connectionEpoch.isCurrent(
            generation,
            socketMatches: self.socket === socket
        )
    }

    /// Reports a real server close exactly once for the current connection.
    /// A failure from an intentionally cancelled or superseded loop is a no-op.
    private func handleReceiveFailure(
        _ error: Error,
        generation: UInt64,
        socket: URLSessionWebSocketTask
    ) {
        guard connectionEpoch.claimFailure(
            candidate: generation,
            socketMatches: self.socket === socket
        ) else {
            return
        }
        isConnected = false
        consecutiveTimeouts = 0
        self.socket = nil
        urlSession?.invalidateAndCancel()
        urlSession = nil
        receiveTask = nil
        eventGate.finishCurrent()
        failAll(error)
        disconnectHandler?(error)
    }

    private func handle(_ text: String) {
        guard
            let data = text.data(using: .utf8),
            let envelope = try? JSONDecoder().decode(RPCEnvelope.self, from: data)
        else {
            return
        }

        if let idValue = envelope.id,
           let id = idValue.stringValue,
           let continuation = pending.removeValue(forKey: id)
        {
            consecutiveTimeouts = 0
            requestTimeouts.removeValue(forKey: id)?.cancel()
            if let error = envelope.error {
                continuation.resume(
                    throwing: CoreError.rpc(
                        code: error.code,
                        message: error.message,
                        data: error.data
                    )
                )
            } else {
                continuation.resume(returning: envelope.result ?? .null)
            }
            return
        }

        if envelope.method == "event.gap" {
            if let gap = EventGap.notification(
                method: envelope.method,
                params: envelope.params
            ) {
                eventGapHandler?(gap)
            }
            return
        }

        if envelope.method == "event.appended",
           let params = envelope.params,
           let event = try? params.decode(Event.self)
        {
            eventGate.enqueue(event)
        }
    }

    private func failRequest(_ id: String, _ error: Error) {
        requestTimeouts.removeValue(forKey: id)?.cancel()
        pending.removeValue(forKey: id)?.resume(throwing: error)
    }

    private func cancelRequest(_ id: String) {
        requestTimeouts.removeValue(forKey: id)?.cancel()
        pending.removeValue(forKey: id)?.resume(throwing: CancellationError())
    }

    private func timeoutRequest(_ id: String) {
        requestTimeouts.removeValue(forKey: id)
        guard let continuation = pending.removeValue(forKey: id) else { return }
        continuation.resume(throwing: CoreError.timeout)
        consecutiveTimeouts += 1
        // Two unanswered calls in a row mean the socket is alive but the
        // daemon is not serving RPCs. Surface it so the app reconnects instead
        // of displaying "connected" indefinitely. No request is replayed.
        if consecutiveTimeouts >= 2 {
            consecutiveTimeouts = 0
            disconnectHandler?(CoreError.timeout)
        }
    }

    private func failAll(_ error: Error) {
        let continuations = pending.values
        pending.removeAll()
        for task in requestTimeouts.values {
            task.cancel()
        }
        requestTimeouts.removeAll()
        consecutiveTimeouts = 0
        for continuation in continuations {
            continuation.resume(throwing: error)
        }
    }

    private func clearEventContinuation(generation: UInt64) {
        eventGate.clear(generation: generation)
    }
}

extension CoreClient: CollabAgentRPC {}

/// Read-only `session.cache.plan` preview. The UI loads it on demand and never
/// calls warm, compact, or any other mutation RPC from this path.
protocol CachePlanRPC: Sendable {
    func cachePlan(sessionID: String, roles: [String]) async throws -> SessionCachePlanResult
}

extension CoreClient: CachePlanRPC {}
