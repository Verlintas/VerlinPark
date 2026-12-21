import Foundation

// MARK: - Session event loading and transcript projections

extension AppModel {
    func loadEvents() async {
        guard let sessionID = selectedSessionID else {
            events = []
            return
        }
        let generation = selectionGeneration
        do {
            var loaded: [Event] = []
            var since: UInt64 = 0
            var pages = 0
            while true {
                if Task.isCancelled || !isCurrent(sessionID: sessionID, generation: generation) {
                    return
                }
                let page = try await core.listEvents(
                    sessionID: sessionID,
                    since: since,
                    limit: 500
                )
                pages += 1
                loaded.append(contentsOf: page)
                // Keep the newest window. This mirrors the live retention
                // policy, so the first live event no longer collapses a large
                // loaded transcript, and the main-actor merge stays bounded.
                if loaded.count > Self.eventRetentionLimit {
                    loaded.removeFirst(loaded.count - Self.eventRetentionLimit)
                }
                guard page.count == 500, let last = page.last else { break }
                let next = last.seq &+ 1
                guard next > since else { break }
                since = next
                if pages >= 2000 {
                    break
                }
            }
            guard isCurrent(sessionID: sessionID, generation: generation) else { return }
            // Keep events that arrived while the history was loading; dedupe by
            // sequence and restore the canonical order.
            let live = events.filter { $0.sessionId == sessionID }
            var merged = Self.mergeEvents(loaded, live, sessionID: sessionID)
            if merged.count > Self.eventRetentionLimit {
                merged.removeFirst(merged.count - Self.eventRetentionLimit)
            }
            events = merged
            if let maxSeq = events.filter({ $0.sessionId == sessionID }).map(\.seq).max() {
                lastEventSequences[sessionID] = max(
                    lastEventSequences[sessionID] ?? 0,
                    maxSeq
                )
            }
            refreshPlanTaskStatuses()
        } catch {
            if isCurrent(sessionID: sessionID, generation: generation) {
                handle(error)
            }
        }
    }

    /// Dedupes by `(sessionId, seq)`, not `seq` alone, and restricts the result
    /// to `sessionID` when provided. Per-session sequence numbers collide across
    /// sessions, so a global seq key can drop the selected session's events.
    static func mergeEvents(
        _ first: [Event],
        _ second: [Event],
        sessionID: String? = nil
    ) -> [Event] {
        struct EventKey: Hashable {
            let sessionID: String
            let seq: UInt64
        }
        func matches(_ event: Event) -> Bool {
            guard let sessionID else { return true }
            return event.sessionId == sessionID
        }
        var byKey: [EventKey: Event] = [:]
        for event in first where matches(event) {
            byKey[EventKey(sessionID: event.sessionId, seq: event.seq)] = event
        }
        for event in second where matches(event) {
            byKey[EventKey(sessionID: event.sessionId, seq: event.seq)] = event
        }
        return byKey.values.sorted {
            if $0.sessionId != $1.sessionId {
                return $0.sessionId < $1.sessionId
            }
            return $0.seq < $1.seq
        }
    }

    func refreshPlanTaskStatuses() {
        var statuses: [String: String] = [:]
        let sessionID = selectedSessionID
        for event in events {
            if let sessionID, event.sessionId != sessionID {
                continue
            }
            guard let taskID = event.payload.objectValue?["task_id"]?.stringValue,
                  let status = planTaskStatus(for: event)
            else {
                continue
            }
            statuses[taskID] = status
        }
        planTaskStatuses = statuses
    }

    func planTaskStatus(for event: Event) -> String? {
        if let status = event.payload.objectValue?["task_status"]?.stringValue {
            return status
        }
        return switch event.type {
        case "plan_task.started", "plan_task.resumed": "running"
        case "plan_task.skipped": "skipped"
        case "plan_task.blocked": "blocked"
        case "plan_task.unblocked": "pending"
        case "plan_task.cancelled": "cancelled"
        case "plan_task.retried", "plan_task.retry_scheduled": "pending"
        case "plan_task.cancelling": "cancelling"
        case "plan_task.pausing": "pausing"
        case "plan_task.paused": "paused"
        case "plan_task.interrupted": "interrupted"
        default: nil
        }
    }
}
