import Foundation

extension AppModel {
    // MARK: - Daemon-wide CUSTOS receipt evidence

    /// Read-only status plus a bounded newest-first receipt list. A status
    /// failure clears the old status and list rather than presenting prior
    /// evidence as current; a list-only failure still keeps the valid status.
    /// Imported bundles are loaded independently on every explicit refresh, so
    /// neither list failure can erase the other section.
    func loadCustosReceipts(force: Bool = false) async {
        if !force, custosReceiptsLoaded {
            await loadCustosImportedBundles()
            return
        }
        guard !custosReceiptsBusy else { return }
        custosReceiptsBusy = true
        custosReceiptsLoaded = true
        custosReceiptsStatusError = nil
        custosReceiptsListError = nil
        defer { custosReceiptsBusy = false }

        do {
            let status = try await custosReceiptsRPC.custosReceiptsStatus()
            custosReceiptsStatus = status
        } catch {
            custosReceiptsListGeneration &+= 1
            custosReceiptsStatus = nil
            custosReceipts = []
            custosReceiptsListBusy = false
            custosReceiptsStatusError = CustosSetupIssue.from(error)
            await loadCustosImportedBundles(force: force)
            return
        }

        await loadCustosReceiptsList()
        await loadCustosImportedBundles(force: force)
    }

    /// Refreshes only the bounded imported evidence bundles. This call is
    /// deliberately separate from the mirror status and receipt rows: its
    /// failure replaces only the imported section, never the other two.
    func loadCustosImportedBundles(force: Bool = false) async {
        if !force, custosImportedBundlesLoaded {
            return
        }
        guard !custosImportedBundlesBusy else { return }
        custosImportedBundlesBusy = true
        custosImportedBundlesLoaded = true
        custosImportedBundlesGeneration &+= 1
        let generation = custosImportedBundlesGeneration
        custosImportedBundlesError = nil
        defer {
            if generation == custosImportedBundlesGeneration {
                custosImportedBundlesBusy = false
            }
        }

        do {
            let bundles = try await custosReceiptsRPC.custosReceiptsImportedList(
                limit: CustosImportedReceiptWindow.limit
            )
            guard generation == custosImportedBundlesGeneration else { return }
            custosImportedBundles = CustosImportedReceiptBundleView.sortedNewestFirst(
                bundles,
                limit: CustosImportedReceiptWindow.limit
            )
        } catch {
            guard generation == custosImportedBundlesGeneration else { return }
            custosImportedBundles = []
            custosImportedBundlesError = CustosSetupIssue.from(error)
        }
    }

    /// Refreshes only the receipt rows with the selected filter and window.
    /// Status is intentionally not re-requested here, so a list-only failure
    /// cannot erase a valid mirror status.
    func loadCustosReceiptsList() async {
        guard custosReceiptsStatus != nil else { return }
        custosReceiptsListGeneration &+= 1
        let generation = custosReceiptsListGeneration
        let limit = CustosReceiptWindow.clamp(custosReceiptsWindow.limit)
        let filter = custosReceiptsFilter
        custosReceiptsListBusy = true
        custosReceiptsListError = nil
        defer {
            if generation == custosReceiptsListGeneration {
                custosReceiptsListBusy = false
            }
        }

        do {
            let receipts = try await custosReceiptsRPC.custosReceiptsList(
                limit: limit,
                status: filter.wireValue
            )
            guard generation == custosReceiptsListGeneration else { return }
            custosReceipts = Array(receipts.prefix(limit))
        } catch {
            guard generation == custosReceiptsListGeneration else { return }
            custosReceipts = []
            custosReceiptsListError = CustosSetupIssue.from(error)
        }
    }

    /// A filter change clears rows immediately so the previous filter's rows
    /// are not shown as matches while the new bounded list request is in flight.
    func setCustosReceiptsFilter(_ filter: CustosReceiptStatusFilter) async {
        guard custosReceiptsFilter != filter else { return }
        custosReceiptsFilter = filter
        custosReceipts = []
        custosReceiptsListError = nil
        custosReceiptsListGeneration &+= 1
        await loadCustosReceiptsList()
    }

    func setCustosReceiptsWindow(_ window: CustosReceiptWindow) async {
        guard custosReceiptsWindow != window else { return }
        custosReceiptsWindow = window
        await loadCustosReceiptsList()
    }

    func reloadCustosReceiptsList() async {
        await loadCustosReceiptsList()
    }

    func reloadCustosImportedBundles() async {
        await loadCustosImportedBundles(force: true)
    }

    func reloadCustosReceipts() async {
        await loadCustosReceipts(force: true)
    }

    func applyCustosStatus(_ status: ProjectCustosStatusView) {
        custosStatus = status
        custosStatusProjectID = status.projectID
        custosStatusError = nil
        custosStatusMessage = nil
        custosDraft = CustosPolicyDraft(policy: status.policy)
    }

    /// Clears stale save feedback when the operator edits the draft.
    func clearCustosSaveFeedback() {
        custosSaveError = nil
        custosSaveNotice = nil
    }

    /// Explicit save. The draft is validated locally, the daemon is the
    /// authority, and the gate matrix is refreshed from daemon status. A save
    /// that succeeds but cannot refresh status says exactly that.
    @discardableResult
    func saveCustosPolicy() async -> Bool {
        guard !custosSaveBusy else { return false }
        guard let projectID = selectedProjectID else {
            custosSaveError = CustosSetupIssue(
                code: "CUSTOS_PROJECT_REQUIRED",
                message: "Select a project before saving a CUSTOS policy."
            )
            custosSaveNotice = nil
            return false
        }
        guard custosStatusProjectID == projectID,
              let status = custosStatus,
              status.projectID == projectID,
              status.policy != nil
        else {
            custosSaveError = CustosSetupIssue(
                code: "CUSTOS_POLICY_NOT_LOADED",
                message: "CUSTOS status is not loaded for this project; refresh before saving."
            )
            custosSaveNotice = nil
            return false
        }
        if let issue = custosDraft.validationIssue {
            custosSaveError = issue
            custosSaveNotice = nil
            return false
        }
        guard custosDraft.hasChanges else {
            custosSaveError = nil
            custosSaveNotice = "No CUSTOS policy changes to save."
            return true
        }
        guard let policy = custosDraft.makePolicy(now: CustosTimestamp.now()) else {
            custosSaveError = CustosSetupIssue(
                code: "CUSTOS_THRESHOLD_INVALID",
                message: "The CUSTOS policy draft is not valid."
            )
            custosSaveNotice = nil
            return false
        }

        let generation = custosSetupGeneration
        custosSaveBusy = true
        custosSaveError = nil
        custosSaveNotice = nil
        defer {
            if generation == custosSetupGeneration {
                custosSaveBusy = false
            }
        }
        do {
            let result = try await custosSetupRPC.setProjectCustosPolicy(
                projectID: projectID,
                policy: policy
            )
            guard selectedProjectID == projectID, generation == custosSetupGeneration else {
                return false
            }
            guard result.projectID == projectID else {
                custosSaveError = CustosSetupIssue(
                    code: "INVALID_CUSTOS_RESPONSE",
                    message: "The daemon returned a CUSTOS policy for a different project; no local policy was updated."
                )
                return false
            }
            custosStatus = status.replacingPolicy(result.policy, updatedAt: result.updatedAt)
            custosStatusProjectID = projectID
            custosDraft = CustosPolicyDraft(policy: result.policy)
            custosSaveNotice = "Policy saved. Refreshing status…"

            await loadCustosStatus(force: true)
            guard selectedProjectID == projectID, generation == custosSetupGeneration else {
                return false
            }
            if let error = custosStatusError {
                custosSaveNotice = "Policy saved. The daemon accepted the new CUSTOS policy."
                custosStatusMessage = "Policy saved, but status refresh failed: \(error.displayText)"
                return true
            }
            guard let refreshed = custosStatus else {
                custosSaveNotice = "Policy saved. The daemon accepted the new CUSTOS policy."
                custosStatusMessage =
                    "Policy saved, but the daemon did not return refreshed CUSTOS status."
                return true
            }
            custosStatusMessage = nil
            custosSaveNotice = "Policy saved. Gate matrix refreshed from the daemon."
            showToast(
                "CUSTOS policy saved",
                detail: "\(refreshed.tierDisplayLabel) · high-value \(result.policy.highValue ? "on" : "off") · \(result.policy.thresholdLabel) · \(result.policy.observerUnattendedAck ? "Observer acknowledged" : "Observer not acknowledged")",
                kind: .success
            )
            return true
        } catch {
            guard selectedProjectID == projectID, generation == custosSetupGeneration else {
                return false
            }
            custosSaveError = CustosSetupIssue.from(error)
            custosSaveNotice = nil
            return false
        }
    }
}
