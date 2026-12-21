import SwiftUI

enum DashboardSection: String, CaseIterable, Identifiable {
    case overview
    case inbox
    case team
    case usage
    case git
    case checkpoints
    case storage
    case policies
    case diagnostics

    var id: String {
        rawValue
    }

    var title: String {
        switch self {
        case .overview: L10n.t("Overview")
        case .inbox: L10n.t("Inbox")
        case .team: L10n.t("Team & Tasks")
        case .usage: L10n.t("Usage & Budget")
        case .git: L10n.t("Git & Forks")
        case .checkpoints: L10n.t("Checkpoints")
        case .storage: L10n.t("Storage & Memory")
        case .policies: L10n.t("Policies")
        case .diagnostics: L10n.t("Diagnostics")
        }
    }

    var detail: String {
        switch self {
        case .overview: L10n.t("Workspace, capacity, and pending actions")
        case .inbox: L10n.t("Approvals and blocking questions")
        case .team: L10n.t("Agents, scheduler, and task queue")
        case .usage: L10n.t("Project spend, budget, and per-session usage")
        case .git: L10n.t("Fork lineage, project forest, and merge-back")
        case .checkpoints: L10n.t("Snapshots, retention, and approximate storage")
        case .storage: L10n.t("Artifacts, mailbox, memory, claims, and worktree retention")
        case .policies: L10n.t("Shell, integration, CUSTOS, and safety policy")
        case .diagnostics: L10n.t("Doctor report and runtime checks")
        }
    }

    var icon: String {
        switch self {
        case .overview: "square.grid.2x2"
        case .inbox: "tray.full"
        case .team: "person.3"
        case .usage: "chart.bar.xaxis"
        case .git: "arrow.triangle.branch"
        case .checkpoints: "camera.on.rectangle"
        case .storage: "externaldrive"
        case .policies: "shield.lefthalf.filled"
        case .diagnostics: "stethoscope"
        }
    }

    /// Essentials are the daily surfaces. Everything else is opt-in so a new
    /// install is not confronted with nine dense sections at once.
    var isEssential: Bool {
        switch self {
        case .overview, .inbox, .team, .usage:
            true
        case .git, .checkpoints, .storage, .policies, .diagnostics:
            false
        }
    }
}

struct DashboardView: View {
    @Environment(AppModel.self) private var model
    @Environment(BrandStore.self) private var brand
    @Environment(MemoryMonitor.self) private var memory
    @Environment(\.dismiss) private var dismiss
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var section: DashboardSection = .overview
    @State private var filter = ""
    @State private var hoveredSection: DashboardSection?
    @State private var refreshing = false
    @FocusState private var filterFocused: Bool
    @Namespace private var sectionNamespace
    @AppStorage("verlinpark.dashboard.section") private var storedSection =
        DashboardSection.overview.rawValue
    @AppStorage("verlinpark.dashboard.advanced") private var showAdvanced = false

    var body: some View {
        HStack(spacing: 0) {
            sidebar
            VPHairline(vertical: true)
            VStack(alignment: .leading, spacing: 0) {
                contentHeader
                VPHairline()
                ScrollView {
                    VStack(alignment: .leading, spacing: 12) {
                        sectionContent
                            .id(section)
                            .transition(.vpContent)
                    }
                    .padding(20)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .animation(
                        VPMotion.resolved(VPMotion.smooth, reduceMotion: reduceMotion),
                        value: section
                    )
                }
            }
        }
        .frame(width: 1120, height: 760)
        .tint(VPTheme.accent)
        .background { VPCrystalBackdrop() }
        .onAppear {
            if let requested = model.requestedDashboardSection {
                section = requested
                model.requestedDashboardSection = nil
            } else if let saved = DashboardSection(rawValue: storedSection) {
                section = saved.isEssential || showAdvanced ? saved : .overview
            }
            if section != .overview, section != .team {
                Task { await model.loadDashboardSnapshot() }
            }
            Task { await refreshSection(section) }
        }
        .onChange(of: model.approvalAttentionRequestID) { _, _ in
            guard let requested = model.requestedDashboardSection else { return }
            section = requested
            model.requestedDashboardSection = nil
        }
        .onChange(of: section) { _, newValue in
            storedSection = newValue.rawValue
            Task { await refreshSection(newValue) }
        }
    }

    private var sidebar: some View {
        VStack(alignment: .leading, spacing: 8) {
            VStack(alignment: .leading, spacing: 4) {
                Text("MANAGE DASH")
                    .font(VPTheme.mono(8, weight: .semibold))
                    .tracking(1.2)
                    .foregroundStyle(VPTheme.textTertiary)
                BrandMark(config: brand.config, fontSize: 18, maxWidth: 178)
                Text("agent studio")
                    .font(VPTheme.mono(8))
                    .foregroundStyle(VPTheme.textSecondary)
            }
            .padding(.bottom, 10)

            projectPicker
            sessionPicker

            VPHairline()
                .padding(.vertical, 6)

            HStack(spacing: 6) {
                Image(systemName: "magnifyingglass")
                    .font(.system(size: 9))
                    .foregroundStyle(.tertiary)
                TextField("Filter sections", text: $filter)
                    .textFieldStyle(.plain)
                    .font(.system(size: 9, design: .monospaced))
                    .focused($filterFocused)
            }
            .padding(.horizontal, 7)
            .padding(.vertical, 5)
            .vpFieldSurface(radius: 7, focused: filterFocused)
            .padding(.bottom, 2)
            .help("Filter sections by title or description")
            .accessibilityLabel(L10n.t("Filter Manage Dash sections"))

            if filteredSections.isEmpty {
                Text("No sections match.")
                    .font(.system(size: 9, design: .monospaced))
                    .foregroundStyle(.tertiary)
                    .padding(.horizontal, 8)
                    .padding(.vertical, 6)
            }
            ForEach(Array(filteredSections.enumerated()), id: \.element.id) { index, item in
                Button {
                    section = item
                } label: {
                    HStack(spacing: 8) {
                        Image(systemName: item.icon)
                            .font(.system(size: 11, weight: .semibold))
                            .frame(width: 16)
                            .foregroundStyle(
                                section == item ? VPTheme.accent : VPTheme.textTertiary
                            )
                        Text(item.title)
                            .font(VPTheme.font(11, weight: section == item ? .semibold : .medium))
                        Spacer(minLength: 4)
                        if let badge = badge(for: item), badge > 0 {
                            VPCountBadge(
                                count: badge,
                                tint: item == .inbox ? VPTheme.warning : VPTheme.accent,
                                compact: true
                            )
                        }
                    }
                    .foregroundStyle(
                        section == item ? VPTheme.textPrimary : VPTheme.textSecondary
                    )
                    .padding(.horizontal, 9)
                    .padding(.vertical, 7)
                    .background {
                        if section == item {
                            RoundedRectangle(cornerRadius: 9, style: .continuous)
                                .fill(VPTheme.accent.opacity(0.10))
                                .overlay {
                                    RoundedRectangle(cornerRadius: 9, style: .continuous)
                                        .strokeBorder(VPTheme.accent.opacity(0.20), lineWidth: 1)
                                }
                                .matchedGeometryEffect(
                                    id: "dashboard-section",
                                    in: sectionNamespace
                                )
                        } else if hoveredSection == item {
                            RoundedRectangle(cornerRadius: 9, style: .continuous)
                                .fill(VPTheme.surface)
                        }
                    }
                    .contentShape(Rectangle())
                }
                .buttonStyle(VPPressableButtonStyle(scale: 0.985))
                .accessibilityLabel(item.title)
                .accessibilityValue(section == item ? L10n.t("Selected") : L10n.t("Not selected"))
                .onHover { hovering in
                    if hovering {
                        hoveredSection = item
                    } else if hoveredSection == item {
                        hoveredSection = nil
                    }
                }
                .animation(VPMotion.hover, value: hoveredSection)
                .animation(VPMotion.snap, value: section)
                .keyboardShortcut(
                    KeyEquivalent(Character(String(index + 1))),
                    modifiers: .command
                )
                .help("\(item.detail) · ⌘\(index + 1)")
            }

            Spacer(minLength: 10)
            Toggle(isOn: $showAdvanced) {
                Text("Advanced sections")
                    .font(VPTheme.mono(7.5))
                    .foregroundStyle(VPTheme.textTertiary)
            }
            .toggleStyle(.switch)
            .controlSize(.mini)
            .onChange(of: showAdvanced) { _, enabled in
                if !enabled, !section.isEssential {
                    section = .overview
                }
            }
            Text("⌘1–⌘9 switch sections")
                .font(VPTheme.mono(7.5))
                .foregroundStyle(VPTheme.textTertiary)
                .padding(.bottom, 2)
            connectionFooter
            Button("Done") { dismiss() }
                .buttonStyle(VPPrimaryButtonStyle(tint: VPTheme.accentDeep))
                .keyboardShortcut(.cancelAction)
        }
        .padding(15)
        .frame(width: 224)
        .background(VPTheme.rail)
    }

    private var filteredSections: [DashboardSection] {
        let base = DashboardSection.allCases.filter { showAdvanced || $0.isEssential }
        let query = filter.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !query.isEmpty else { return base }
        return base.filter { item in
            item.title.localizedCaseInsensitiveContains(query)
                || item.detail.localizedCaseInsensitiveContains(query)
        }
    }

    private var projectPicker: some View {
        Picker(
            "Project",
            selection: Binding(
                get: { model.selectedProjectID ?? "" },
                set: { model.selectProject($0.isEmpty ? nil : $0) }
            )
        ) {
            Text("All projects").tag("")
            ForEach(model.projects) { project in
                Text(project.name).tag(project.id)
            }
        }
        .pickerStyle(.menu)
        .controlSize(.small)
        .help("Switch project without closing Manage Dash")
        .accessibilityLabel(L10n.t("Project selector"))
    }

    private var sessionPicker: some View {
        Picker(
            "Session",
            selection: Binding(
                get: { model.selectedSessionID ?? "" },
                set: { model.selectSession($0.isEmpty ? nil : $0) }
            )
        ) {
            Text("No session").tag("")
            ForEach(model.sessions) { session in
                Text(session.goal).tag(session.id)
            }
        }
        .pickerStyle(.menu)
        .controlSize(.small)
        .disabled(model.selectedProjectID == nil)
        .help("Switch session without closing Manage Dash")
        .accessibilityLabel(L10n.t("Session selector"))
    }

    private var connectionFooter: some View {
        HStack(spacing: 6) {
            VPStatusDot(
                color: model.connection == .connected ? VPTheme.success : VPTheme.warning,
                pulsing: model.connection == .connecting,
                size: 6
            )
            Text(L10n.t(model.connection == .connected ? "daemon connected" : "daemon offline"))
                .font(VPTheme.mono(8))
                .foregroundStyle(VPTheme.textTertiary)
            Spacer()
            Text("v0.1")
                .font(VPTheme.mono(8))
                .foregroundStyle(VPTheme.textTertiary.opacity(0.7))
        }
        .padding(.bottom, 4)
    }

    private var contentHeader: some View {
        HStack(alignment: .top, spacing: 12) {
            VStack(alignment: .leading, spacing: 4) {
                HStack(spacing: 8) {
                    Image(systemName: section.icon)
                        .font(.system(size: 12, weight: .semibold))
                        .foregroundStyle(VPTheme.accent)
                        .contentTransition(.symbolEffect(.replace))
                    Text(section.title)
                        .font(VPTheme.font(20, weight: .semibold, rounded: true))
                        .foregroundStyle(VPTheme.textPrimary)
                        .contentTransition(.opacity)
                }
                .animation(VPMotion.snap, value: section)
                Text(section.detail)
                    .font(VPTheme.mono(9))
                    .foregroundStyle(VPTheme.textSecondary)
                HStack(spacing: 8) {
                    if let project = model.selectedProject {
                        Text(project.name)
                            .lineLimit(1)
                        Text("·")
                        Text(project.root)
                            .lineLimit(1)
                            .truncationMode(.middle)
                    } else {
                        Text("No project selected · project-scoped cards are disabled")
                    }
                    if let session = model.selectedSession {
                        Text("·")
                        Text(session.goal)
                            .lineLimit(1)
                    }
                }
                .font(VPTheme.mono(8))
                .foregroundStyle(VPTheme.textTertiary)
            }
            Spacer()
            Button {
                Task {
                    refreshing = true
                    await refreshSection(section)
                    refreshing = false
                }
            } label: {
                Label("Refresh", systemImage: "arrow.clockwise")
                    .font(.system(size: 10, weight: .medium))
                    .padding(.horizontal, 9)
                    .padding(.vertical, 4)
                    .background(VPTheme.surface, in: Capsule())
                    .overlay {
                        Capsule().strokeBorder(VPTheme.hairline, lineWidth: 1)
                    }
                    .rotationEffect(.degrees(refreshing && !reduceMotion ? 360 : 0))
                    .animation(
                        refreshing && !reduceMotion ? VPMotion.spin : VPMotion.snap,
                        value: refreshing
                    )
            }
            .buttonStyle(VPPressableButtonStyle(scale: 0.96))
            .controlSize(.small)
            .keyboardShortcut("r", modifiers: .command)
            .disabled(refreshing)
            .help("Refresh the visible section · ⌘R")
        }
        .padding(.horizontal, 22)
        .padding(.vertical, 17)
        .background(VPTheme.surfaceSunken)
    }

    @ViewBuilder
    private var sectionContent: some View {
        switch section {
        case .overview:
            DashboardOverviewView(section: $section)
        case .inbox:
            ApprovalCenterCard()
            QuestionCenterCard()
        case .team:
            ProjectOrgCard()
            TeamTemplatesCard()
            AgentsCard()
            ProjectIdentitiesCard()
            ProjectAgentPerformanceCard()
            ProjectRetirementCandidatesCard()
            ProjectAgentMemoriesCard()
            ProjectWorkspacesCard()
            CoordinationCard()
            GuiSessionCard()
            ProgramsCard()
            IntakeTasksCard()
            OrchestrationOverviewCard()
            if let status = model.longTaskStatus, !status.isEmpty {
                LongTaskStatusLine(message: status)
            }
            RecoveryCard()
            ContinuationCard()
            SteeringCard()
            TaskStallCard()
            PreemptionCard()
            TaskSchedulerCard()
            ScalingCard()
            OrchestrationPolicyCard()
            RuntimeLeaseCard()
        case .usage:
            if let project = model.selectedProject {
                EfficiencyCard(project: project)
                if model.selectedSessionID != nil {
                    AllocationInsightCard()
                    TradeoffQualityCard()
                    ReviewPacketCard()
                }
                ProgressCard(
                    ledger: model.sessionProgress,
                    style: .expanded,
                    title: model.selectedSession?.goal,
                    isEnabled: model.selectedSession != nil,
                    isLoading: model.progressBusy,
                    errorMessage: model.progressStatus,
                    onRefresh: {
                        Task { await model.loadProgress() }
                    },
                    onReport: nil
                )
                ToolActivityCard()
                ProjectUsageCard(project: project)
                ProjectBudgetCard(project: project)
            } else {
                DashboardNoProjectCard(detail: "Select a project to inspect usage and budgets.")
            }
        case .git:
            ForksCard()
            ProjectForkForestCard()
            if let project = model.selectedProject {
                RemoteIntegrationCard(project: project)
            }
        case .checkpoints:
            CheckpointsCard()
        case .storage:
            if let project = model.selectedProject {
                MemoryCard(project: project)
                ProjectClaimLedgerCard()
                MemoryHealthCard(project: project)
                MemoryPolicyCard(project: project)
                ToolOutputPolicyCard(project: project)
                ArtifactPolicyCard(project: project)
                MailboxPolicyCard(project: project)
                WorktreeCleanupCard(project: project)
            } else {
                DashboardNoProjectCard(detail: "Select a project to inspect storage and retention.")
            }
        case .policies:
            if let project = model.selectedProject {
                ProjectRunPolicyCard(project: project)
                CustosPolicyCard(project: project)
                ShellPolicyCard(project: project)
                ApprovalOptimizerCard(project: project)
                IntegrationPolicyCard(project: project)
                GuiPolicyCard(project: project)
                A2AStatusCard(
                    status: model.a2aStatus,
                    tasks: model.a2aTasks,
                    tasksTruncated: model.a2aTasksTruncated,
                    policy: model.a2aStatus?.policy,
                    isLoading: model.a2aBusy,
                    errorMessage: model.a2aStatusMessage,
                    onStart: {
                        Task { await model.startA2A(approved: true) }
                    },
                    onStop: {
                        Task { await model.stopA2A(reason: "operator stop") }
                    },
                    onRefresh: {
                        Task { await model.loadA2AStatus() }
                    }
                )
            } else {
                DashboardNoProjectCard(detail: "Select a project to edit policies.")
            }
        case .diagnostics:
            CustosReceiptsCard()
            DaemonSupervisionCard()
            DoctorCard()
        }
    }

    private func badge(for section: DashboardSection) -> Int? {
        switch section {
        case .inbox:
            if let summary = model.dashboardSnapshot?.summary {
                summary.pendingApprovals + summary.pendingQuestions
            } else {
                model.pendingApprovals.count + model.pendingQuestions.count
            }
        case .team:
            (model.dashboardSnapshot?.summary.runningTasks
                ?? model.taskQueue?.tasks.count(where: { $0.status == "running" })
                ?? 0)
                + model.intakeTasks.count(where: \.isActive)
                + model.projectOrgPendingActions
        case .git:
            model.dashboardSnapshot?.summary.forkRoots
                ?? model.projectForkForest?.roots.count
                ?? 0
        case .checkpoints:
            model.dashboardSnapshot?.summary.checkpoints ?? model.checkpoints.count
        default:
            nil
        }
    }

    private func refreshSection(_ section: DashboardSection) async {
        switch section {
        case .overview:
            await model.refreshAgentInfo()
            await model.loadProjectUsage()
            await model.loadProjectForkForest()
            await model.loadDashboardSnapshot()
            await model.loadAgents()
            await model.loadPendingApprovals()
            await model.loadPendingQuestions()
        case .inbox:
            await model.loadPendingApprovals()
            await model.loadPendingQuestions()
        case .team:
            await model.loadProjectOrg()
            await model.loadTeamTemplates()
            await model.loadAgents()
            await model.loadGuiStatus()
            await model.loadGuiTimeline()
            await model.loadTaskQueue()
            await model.loadIntakeTasks()
            await model.loadDashboardSnapshot()
            await model.refreshAgentInfo()
            await model.refreshLongTaskState()
        case .usage:
            await model.loadEfficiency()
            await model.loadSessionCachePlan(force: true)
            await model.loadProgress()
            await model.loadProjectBudget()
            if model.selectedSessionID != nil {
                await model.loadSessionAllocation(silent: true)
                await model.loadSessionTradeoffs(silent: true)
            }
        case .git:
            await model.loadProjectForkForest()
            await model.loadLineage()
            await model.loadRemoteIntegrationStatus()
            await model.loadRemoteOperations()
            if model.forkTree != nil {
                await model.loadForkTree()
            }
            await model.loadCheckpoints()
        case .checkpoints:
            await model.loadCheckpoints()
            await model.loadCheckpointPolicy()
            await model.loadCheckpointStats()
        case .storage:
            await model.loadClaimLedger(force: true)
            await model.loadClaimConflicts(force: true)
            await model.loadMemories()
            await model.loadMemoryPolicy()
            await model.loadArtifactPolicy()
            await model.loadMailboxPolicy()
            await model.loadWorktreePolicy()
        case .policies:
            await model.loadProjectRunPolicy()
            await model.loadCustosStatus()
            await model.loadShellPolicy()
            await model.loadIntegrationPolicy()
            await model.loadGuiPolicy()
            await model.loadA2AStatus()
        case .diagnostics:
            await model.reloadCustosReceipts()
            await model.runDoctor()
        }
    }
}
