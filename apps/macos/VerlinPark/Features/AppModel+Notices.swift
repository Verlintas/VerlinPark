import AppKit

extension AppModel {
    private static let noticesKey = "verlinpark.notices"

    func recordNotice(for event: Event) {
        let directory = sessionDirectory[event.sessionId]
        let fallbackProject = event.sessionId == selectedSessionID ? selectedProjectID : nil
        let goal = directory?.goal ?? String(event.sessionId.prefix(8))
        switch event.type {
        case "question.requested":
            guard let question = try? event.payload.decode(Question.self) else { return }
            addNotice(
                id: "question-\(question.id)",
                event: event,
                projectId: directory?.projectId ?? fallbackProject,
                kind: "question",
                title: "Input needed · \(goal)",
                detail: question.question,
                createdAt: event.createdAt
            )
        case "approval.requested", "approval.created":
            guard let approval = try? event.payload.decode(Approval.self) else { return }
            // The daemon sets `notify=false` for rows inside the same
            // session/tool/risk coalescing window. Older events have no field
            // and remain notifiable.
            let notify = event.payload.objectValue?["notify"]?.boolValue ?? true
            guard notify else { return }
            addNotice(
                id: "approval-\(approval.id)",
                event: event,
                projectId: directory?.projectId ?? fallbackProject,
                kind: "approval",
                title: "Approval needed · \(goal)",
                detail: Self.approvalNoticeDetail(
                    tool: approval.tool,
                    agent: approval.agentName ?? approval.agentRole ?? "agent",
                    risk: approval.approvalRisk,
                    input: approval.input
                ),
                createdAt: event.createdAt,
                approvalRisk: approval.approvalRisk
            )
        case "plan_task.finished":
            let status = event.payload.objectValue?["task_status"]?.stringValue ?? ""
            guard status == "failed" || status == "blocked" else { return }
            let task = event.payload.objectValue?["task_id"]?.stringValue ?? "task"
            addNotice(
                id: "task-\(event.sessionId)-\(task)-\(status)-\(event.seq)",
                event: event,
                projectId: directory?.projectId ?? fallbackProject,
                kind: "task",
                title: "Plan task \(status) · \(task)",
                detail: goal,
                createdAt: event.createdAt
            )
        case "integrator.finished":
            let status = event.payload.objectValue?["status"]?.stringValue ?? ""
            guard status == "failed" || status == "conflict" else { return }
            addNotice(
                id: "integrator-\(event.sessionId)-\(status)-\(event.seq)",
                event: event,
                projectId: directory?.projectId ?? fallbackProject,
                kind: "integration",
                title: "Integration \(status)",
                detail: goal,
                createdAt: event.createdAt
            )
        case "session.updated":
            let status = event.payload.objectValue?["status"]?.stringValue ?? ""
            guard status == "failed" || status == "cancelled" else { return }
            addNotice(
                id: "session-\(event.sessionId)-\(status)",
                event: event,
                projectId: directory?.projectId ?? fallbackProject,
                kind: "session",
                title: "Session \(status)",
                detail: goal,
                createdAt: event.createdAt
            )
        case "session.delivery_gate":
            let payload = event.payload.objectValue
            guard payload?["passed"]?.boolValue == false else { return }
            let finalized = payload?["finalized"]?.boolValue ?? false
            let reasons = (payload?["reasons"]?.arrayValue ?? [])
                .compactMap(\.stringValue)
            let remaining = (payload?["remaining_tasks"]?.arrayValue ?? [])
                .compactMap(\.stringValue)
            let detail = (reasons.isEmpty ? remaining : reasons)
                .prefix(3)
                .joined(separator: "; ")
            addNotice(
                id: "delivery-\(event.sessionId)-\(event.seq)",
                event: event,
                projectId: directory?.projectId ?? fallbackProject,
                kind: "session",
                title: finalized
                    ? "Delivery gate not passed · \(goal)"
                    : "Delivery gate pending · \(goal)",
                detail: detail.isEmpty
                    ? "The runtime has not observed a completed, merged delivery."
                    : detail,
                createdAt: event.createdAt
            )
        default:
            break
        }
    }

    /// Bounded notification summary: tool, agent, risk, and a redacted target.
    /// Commands and query strings routinely embed credentials and full paths or
    /// URLs can carry tokens, so they are never copied into persisted notices
    /// or notification banners. Only a URL host or a path's final component is
    /// included; the live request is available in the in-app Inbox.
    static func approvalNoticeDetail(
        tool: String,
        agent: String,
        risk: String?,
        input: JSONValue
    ) -> String {
        let riskLabel = NotificationApprovalPolicy.riskLabel(risk: risk)
        var parts = [tool, agent, riskLabel]
        if let target = approvalNoticeTarget(input: input), !target.isEmpty {
            parts.append(target)
        }
        return parts.joined(separator: " · ")
    }

    /// Redacted, bounded target summary for persistent notices. Never returns
    /// raw commands, queries, full URLs, or full paths.
    static func approvalNoticeTarget(input: JSONValue) -> String? {
        let object = input.objectValue
        if let rawPath = object?["path"]?.stringValue, !rawPath.isEmpty {
            let name = (rawPath as NSString).lastPathComponent
            let cleaned = name
                .split(whereSeparator: \.isNewline)
                .first
                .map(String.init)?
                .trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
            if !cleaned.isEmpty {
                return String(cleaned.prefix(80))
            }
        }
        if let rawURL = object?["url"]?.stringValue, !rawURL.isEmpty {
            if let url = URL(string: rawURL), let host = url.host, !host.isEmpty {
                return String(host.prefix(120))
            }
            return "remote URL"
        }
        // `command` and `query` are intentionally omitted.
        return nil
    }

    static let redactedApprovalNoticeDetail =
        "Approval details are available in the in-app approval inbox."

    private func addNotice(
        id: String,
        event: Event,
        projectId: String?,
        kind: String,
        title: String,
        detail: String,
        createdAt: String,
        approvalRisk: String? = nil
    ) {
        guard !notices.contains(where: { $0.id == id }) else { return }
        let notice = AppNotice(
            id: id,
            sessionId: event.sessionId,
            projectId: projectId,
            kind: kind,
            title: title,
            detail: detail,
            createdAt: createdAt,
            isRead: false,
            approvalRisk: approvalRisk
        )
        notices.insert(notice, at: 0)
        if notices.count > 100 {
            notices.removeLast(notices.count - 100)
        }
        saveNotices()
        updateDockBadge()
        SystemNotifier.shared.notify(
            notice: notice,
            sessionGoal: sessionDirectory[event.sessionId]?.goal
        )
    }

    func loadNotices() {
        guard let data = UserDefaults.standard.data(forKey: Self.noticesKey),
              let decoded = try? JSONDecoder().decode([AppNotice].self, from: data)
        else { return }
        var migrated = false
        let sanitized = decoded.prefix(100).map { notice -> AppNotice in
            guard notice.kind == "approval",
                  notice.detail != Self.redactedApprovalNoticeDetail
            else { return notice }
            // Older builds persisted raw command/path/url/query text in
            // UserDefaults. Scrub those historical approval details on load.
            migrated = true
            return AppNotice(
                id: notice.id,
                sessionId: notice.sessionId,
                projectId: notice.projectId,
                kind: notice.kind,
                title: notice.title,
                detail: Self.redactedApprovalNoticeDetail,
                createdAt: notice.createdAt,
                isRead: notice.isRead,
                approvalRisk: notice.approvalRisk
            )
        }
        notices = Array(sanitized)
        if migrated {
            saveNotices()
        }
        updateDockBadge()
    }

    func saveNotices() {
        guard let data = try? JSONEncoder().encode(notices) else { return }
        UserDefaults.standard.set(data, forKey: Self.noticesKey)
    }

    private func updateDockBadge() {
        NSApp.dockTile.badgeLabel = unreadNoticeCount > 0 ? "\(unreadNoticeCount)" : nil
    }

    func openNotice(_ notice: AppNotice) async {
        markNoticeRead(notice.id)
        guard let projectID = notice.projectId ?? sessionDirectory[notice.sessionId]?.projectId
        else {
            await refreshSessionDirectory()
            if let projectID = sessionDirectory[notice.sessionId]?.projectId {
                await openSession(sessionID: notice.sessionId, projectID: projectID)
            }
            return
        }
        await openSession(sessionID: notice.sessionId, projectID: projectID)
    }

    func markNoticeRead(_ id: String) {
        guard let index = notices.firstIndex(where: { $0.id == id }) else { return }
        notices[index].isRead = true
        saveNotices()
        updateDockBadge()
    }

    func markAllNoticesRead() {
        for index in notices.indices {
            notices[index].isRead = true
        }
        saveNotices()
        updateDockBadge()
    }

    func clearNotices() {
        notices = []
        saveNotices()
        updateDockBadge()
    }

    func clearReadNotices() {
        notices.removeAll { $0.isRead }
        saveNotices()
        updateDockBadge()
    }

    func removeNotice(_ id: String) {
        notices.removeAll { $0.id == id }
        saveNotices()
        updateDockBadge()
    }
}
