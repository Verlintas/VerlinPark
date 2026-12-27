import Foundation

extension AppModel {
    func loadPendingApprovals() async {
        approvalCenterBusy = true
        defer { approvalCenterBusy = false }
        do {
            let queue = try await core.approvalQueue(sessionID: nil, projectID: nil)
            let allSessions = try await core.listSessions(projectID: nil)
            pendingApprovals = queue.approvals
            approvalSelection = approvalSelection.intersection(Set(queue.approvals.map(\.id)))
            approvalSessionGoals = Dictionary(
                allSessions.map { ($0.id, $0.goal) },
                uniquingKeysWith: { first, _ in first }
            )
            approvalProjectIDs = Dictionary(
                allSessions.map { ($0.id, $0.projectId) },
                uniquingKeysWith: { first, _ in first }
            )
            approvalCenterStatus = pendingApprovals.isEmpty ? "No pending approvals." : nil
        } catch {
            approvalCenterStatus = error.localizedDescription
        }
    }

    func resolveGlobalApproval(_ id: String, approved: Bool) async {
        approvalCenterBusy = true
        defer { approvalCenterBusy = false }
        do {
            let resolved = try await core.resolveApproval(id: id, approved: approved)
            if resolved {
                pendingApprovals.removeAll { $0.id == id }
                approvalSelection.remove(id)
            }
            approvalCenterStatus = pendingApprovals.isEmpty ? "No pending approvals." : nil
        } catch {
            approvalCenterStatus = error.localizedDescription
            handle(error)
        }
    }

    func toggleApprovalSelection(_ id: String) {
        if approvalSelection.contains(id) {
            approvalSelection.remove(id)
        } else {
            approvalSelection.insert(id)
        }
    }

    func selectAllPendingApprovals() {
        approvalSelection = Set(pendingApprovals.map(\.id))
    }

    func clearApprovalSelection() {
        approvalSelection.removeAll()
    }

    func resolveSelectedApprovals(approved: Bool) async {
        let ids = pendingApprovals
            .map(\.id)
            .filter { approvalSelection.contains($0) }
        guard !ids.isEmpty else {
            approvalBatchStatus = "Select at least one approval."
            return
        }
        approvalBatchBusy = true
        defer { approvalBatchBusy = false }
        do {
            let result = try await core.resolveApprovals(ids.map { ($0, approved) })
            let resolved = Set(
                result.results
                    .filter(\.resolved)
                    .map(\.approvalId)
            )
            pendingApprovals.removeAll { resolved.contains($0.id) }
            approvalSelection.subtract(resolved)
            let failures = result.results.filter { !$0.resolved }
            if failures.isEmpty {
                approvalBatchStatus = "\(result.resolvedCount) resolved."
            } else {
                let labels = failures.prefix(3).map { item in
                    "\(item.approvalId.prefix(8)): \(item.message ?? item.code ?? "failed")"
                }
                approvalBatchStatus =
                    "\(result.resolvedCount) resolved, \(result.failedCount) failed — "
                        + labels.joined(separator: " · ")
            }
            if pendingApprovals.isEmpty {
                approvalCenterStatus = "No pending approvals."
            }
        } catch {
            approvalBatchStatus = error.localizedDescription
            handle(error)
        }
    }

    func loadApprovalTemplates(projectID: String) async {
        approvalTemplateBusy = true
        defer { approvalTemplateBusy = false }
        do {
            approvalTemplates = try await core.listApprovalTemplates(projectID: projectID)
            approvalTemplateStatus = approvalTemplates.isEmpty ? "No templates." : nil
        } catch {
            approvalTemplateStatus = error.localizedDescription
        }
    }

    func createApprovalTemplateFromApproval(
        _ approval: Approval,
        name: String,
        maxUses: Int,
        expiresAt: String?
    ) async {
        approvalTemplateBusy = true
        defer { approvalTemplateBusy = false }
        do {
            let template = try await core.createApprovalTemplateFromApproval(
                approvalID: approval.id,
                name: name.isEmpty ? nil : name,
                maxUses: maxUses,
                expiresAt: expiresAt
            )
            approvalTemplates.insert(template, at: 0)
            approvalTemplateStatus = "Created \(template.name)."
            if let projectID = approvalProjectIDs[approval.sessionId] {
                await loadApprovalTemplates(projectID: projectID)
            }
        } catch {
            approvalTemplateStatus = error.localizedDescription
            handle(error)
        }
    }

    func deleteApprovalTemplate(_ template: ApprovalTemplate) async {
        approvalTemplateBusy = true
        defer { approvalTemplateBusy = false }
        do {
            let deleted = try await core.deleteApprovalTemplate(id: template.id)
            if deleted {
                approvalTemplates.removeAll { $0.id == template.id }
            }
            approvalTemplateStatus = deleted ? "Deleted \(template.name)." : "Template was already gone."
        } catch {
            approvalTemplateStatus = error.localizedDescription
            handle(error)
        }
    }

    func loadAttentionPolicy(projectID: String) async {
        attentionPolicyBusy = true
        defer { attentionPolicyBusy = false }
        do {
            attentionPolicy = try await core.attentionPolicy(projectID: projectID).policy
            attentionPolicyStatus = nil
        } catch {
            attentionPolicyStatus = error.localizedDescription
        }
    }

    func saveAttentionPolicy(_ policy: AttentionPolicy, projectID: String) async {
        attentionPolicyBusy = true
        defer { attentionPolicyBusy = false }
        do {
            attentionPolicy = try await core.setAttentionPolicy(
                projectID: projectID,
                policy: policy
            ).policy
            attentionPolicyStatus = "Attention policy saved."
            await loadPendingApprovals()
        } catch {
            attentionPolicyStatus = error.localizedDescription
            handle(error)
        }
    }
}
