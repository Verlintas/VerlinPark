import AppKit
import UserNotifications

enum SystemNotificationPreference {
    static let key = "verlinpark.systemNotifications"
}

/// Local macOS notifications for the same events that feed the in-app Rail.
/// Notifications are posted only while VerlinPark is in the background, so the
/// foreground UX stays in the app and does not duplicate the Rail.
@MainActor
final class SystemNotifier: NSObject, UNUserNotificationCenterDelegate {
    static let shared = SystemNotifier()

    var onOpenSession: ((String) -> Void)?
    var onResolveApproval: ((String, Bool) -> Void)?
    /// High-risk approvals must be reviewed in the app, where risk, tool, and
    /// target are visible. This callback selects the Inbox instead of
    /// resolving the request from a notification action.
    var onReviewApproval: ((String) -> Void)?
    private var requestedAuthorization = false
    private var configuredCategories = false
    nonisolated static let pendingApprovalReviewKey = "verlinpark.pendingApprovalReview"
    nonisolated static let pendingApprovalDecisionKey = "verlinpark.pendingApprovalDecision"
    nonisolated static let pendingOpenSessionKey = "verlinpark.pendingOpenSession"

    nonisolated static func approvalID(from noticeID: String) -> String? {
        guard noticeID.hasPrefix("approval-") else { return nil }
        let id = String(noticeID.dropFirst("approval-".count))
        return id.isEmpty ? nil : id
    }

    /// Persists an inline Approve/Deny action when the app has not wired its
    /// approval callback yet (for example when the action launched the app).
    nonisolated static func recordPendingDecision(
        approvalID: String,
        approved: Bool,
        defaults: UserDefaults = .standard
    ) {
        var pending = defaults.dictionary(forKey: pendingApprovalDecisionKey) ?? [:]
        pending[approvalID] = approved
        defaults.set(pending, forKey: pendingApprovalDecisionKey)
    }

    /// Returns and clears persisted inline decisions. Sorted for deterministic
    /// replay order.
    nonisolated static func takePendingDecisions(
        defaults: UserDefaults = .standard
    ) -> [(approvalID: String, approved: Bool)] {
        let raw = defaults.dictionary(forKey: pendingApprovalDecisionKey) ?? [:]
        defaults.removeObject(forKey: pendingApprovalDecisionKey)
        var decisions: [(String, Bool)] = []
        for (key, value) in raw {
            if let approved = value as? Bool {
                decisions.append((key, approved))
            }
        }
        return decisions
            .sorted { $0.0 < $1.0 }
            .map { (approvalID: $0.0, approved: $0.1) }
    }

    nonisolated static func recordPendingOpenSession(
        _ sessionID: String,
        defaults: UserDefaults = .standard
    ) {
        defaults.set(sessionID, forKey: pendingOpenSessionKey)
    }

    nonisolated static func takePendingOpenSession(
        defaults: UserDefaults = .standard
    ) -> String? {
        defer { defaults.removeObject(forKey: pendingOpenSessionKey) }
        guard let value = defaults.string(forKey: pendingOpenSessionKey),
              !value.isEmpty
        else { return nil }
        return value
    }

    func requestAuthorization() {
        let center = UNUserNotificationCenter.current()
        center.delegate = self
        if !configuredCategories {
            let approve = UNNotificationAction(
                identifier: "verlinpark.approve",
                title: "Approve",
                options: []
            )
            let deny = UNNotificationAction(
                identifier: "verlinpark.deny",
                title: "Deny",
                options: [.destructive]
            )
            let review = UNNotificationAction(
                identifier: "verlinpark.review",
                title: "Review in VerlinPark",
                options: [.foreground]
            )
            center.setNotificationCategories([
                UNNotificationCategory(
                    identifier: NotificationApprovalPolicy.inlineCategory,
                    actions: [approve, deny],
                    intentIdentifiers: [],
                    options: []
                ),
                // No Approve/Deny action here: the request only opens the app.
                UNNotificationCategory(
                    identifier: NotificationApprovalPolicy.reviewCategory,
                    actions: [review],
                    intentIdentifiers: [],
                    options: []
                ),
            ])
            configuredCategories = true
        }
        guard !requestedAuthorization else { return }
        requestedAuthorization = true
        center.requestAuthorization(options: [.alert, .sound]) { _, error in
            if let error {
                NSLog("VerlinPark notification authorization failed: %@", error.localizedDescription)
            }
        }
    }

    func notify(notice: AppNotice, sessionGoal: String?) {
        let enabled =
            UserDefaults.standard.object(forKey: SystemNotificationPreference.key) as? Bool
                ?? true
        guard enabled, !NSApp.isActive else { return }
        requestAuthorization()
        let content = UNMutableNotificationContent()
        content.title = notice.title
        if let sessionGoal, !sessionGoal.isEmpty {
            content.subtitle = String(sessionGoal.prefix(120))
        }
        content.sound = .default
        content.userInfo = ["session_id": notice.sessionId]
        if let approvalID = Self.approvalID(from: notice.id) {
            let risk = notice.approvalRisk
            // Approval banners never include the target/command/URL/query; the
            // operator reviews the live request in the app.
            content.body = "Approval requested. Review the request in VerlinPark."
            content.categoryIdentifier = NotificationApprovalPolicy.categoryIdentifier(risk: risk)
            content.userInfo["approval_id"] = approvalID
            content.userInfo["approval_risk"] = risk ?? ""
        } else {
            content.body = notice.detail
        }
        let request = UNNotificationRequest(
            identifier: "verlinpark-\(notice.id)",
            content: content,
            trigger: nil
        )
        UNUserNotificationCenter.current().add(request)
    }

    nonisolated func userNotificationCenter(
        _: UNUserNotificationCenter,
        willPresent _: UNNotification,
        withCompletionHandler completionHandler: @escaping (UNNotificationPresentationOptions) -> Void
    ) {
        completionHandler([])
    }

    nonisolated func userNotificationCenter(
        _: UNUserNotificationCenter,
        didReceive response: UNNotificationResponse,
        withCompletionHandler completionHandler: @escaping () -> Void
    ) {
        let userInfo = response.notification.request.content.userInfo
        let sessionID = userInfo["session_id"] as? String
        let approvalID = userInfo["approval_id"] as? String
        let risk = userInfo["approval_risk"] as? String
        let action = response.actionIdentifier
        Task { @MainActor in
            if action == "verlinpark.approve" || action == "verlinpark.deny",
               let approvalID
            {
                // Re-check at action time so a stale or misregistered category
                // can never approve a high-risk request blindly.
                guard NotificationApprovalPolicy.allowsInlineResolution(risk: risk) else {
                    NSApp.activate(ignoringOtherApps: true)
                    self.routeToReview(approvalID)
                    return
                }
                let approved = action == "verlinpark.approve"
                if let onResolveApproval = self.onResolveApproval {
                    onResolveApproval(approvalID, approved)
                } else {
                    // Callback not wired yet (action launched the app). Persist
                    // the decision and replay it from AppModel.start().
                    Self.recordPendingDecision(approvalID: approvalID, approved: approved)
                }
                return
            }
            NSApp.activate(ignoringOtherApps: true)
            if action == "verlinpark.review", let approvalID {
                self.routeToReview(approvalID)
                return
            }
            if let approvalID,
               !NotificationApprovalPolicy.allowsInlineResolution(risk: risk)
            {
                self.routeToReview(approvalID)
                return
            }
            if let sessionID {
                if let onOpenSession = self.onOpenSession {
                    onOpenSession(sessionID)
                } else {
                    Self.recordPendingOpenSession(sessionID)
                }
            }
        }
        completionHandler()
    }

    /// A notification action can arrive before `AppModel.start` wires the
    /// callback (for example when the action launches the app). Persist the
    /// request so the first connected app session opens the Inbox.
    private func routeToReview(_ approvalID: String) {
        if let onReviewApproval {
            onReviewApproval(approvalID)
        } else {
            UserDefaults.standard.set(approvalID, forKey: Self.pendingApprovalReviewKey)
        }
    }
}
