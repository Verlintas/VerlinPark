import Foundation

extension AppModel {
    // MARK: - Project claim ledger

    /// Bounded read of the selected project's explicit claim evidence. The app
    /// also exposes read-only `claim.check` and `claim.history` in the detail
    /// sheet; create, verify, supersede, and archive stay explicit CLI
    /// operations. The guard pairs the selection generation with a per-load
    /// generation so a response for an old project or filter can never land in
    /// the current card.
    func loadClaimLedger(force: Bool = false) async {
        guard let projectID = selectedProjectID else {
            resetClaimLedgerState()
            return
        }
        if !force {
            if claimLedgerBusy {
                return
            }
            if claimLedgerLoaded, claimLedgerProjectID == projectID {
                return
            }
        }
        let selection = selectionGeneration
        claimLedgerGeneration &+= 1
        let generation = claimLedgerGeneration
        let filter = claimLedgerFilter
        let window = claimLedgerWindow
        claimLedgerBusy = true
        claimLedgerError = nil
        claimLedgerProjectID = projectID
        defer {
            if generation == claimLedgerGeneration, selection == selectionGeneration {
                claimLedgerBusy = false
            }
        }
        do {
            let result = try await claimLedgerRPC.claims(
                projectID: projectID,
                status: filter.wireValue,
                keyPrefix: nil,
                limit: window.limit
            )
            guard generation == claimLedgerGeneration,
                  selection == selectionGeneration,
                  projectID == selectedProjectID
            else {
                return
            }
            claimLedgerEntries = Array(result.claims.prefix(window.limit))
            claimLedgerCounts = result.counts
            claimLedgerGeneratedAt = result.generatedAt.isEmpty ? nil : result.generatedAt
            claimLedgerWarnings = result.warnings
            claimLedgerTruncated = result.truncated
            claimLedgerLoaded = true
        } catch {
            guard generation == claimLedgerGeneration,
                  selection == selectionGeneration,
                  projectID == selectedProjectID
            else {
                return
            }
            claimLedgerEntries = []
            claimLedgerCounts = .empty
            claimLedgerGeneratedAt = nil
            claimLedgerWarnings = []
            claimLedgerTruncated = false
            claimLedgerError = ClaimLedgerErrorSurface.from(error)
            claimLedgerLoaded = true
        }
    }

    func setClaimLedgerFilter(_ filter: ClaimLedgerStatusFilter) async {
        guard filter != claimLedgerFilter else { return }
        claimLedgerFilter = filter
        claimLedgerEntries = []
        claimLedgerError = nil
        claimLedgerWarnings = []
        claimLedgerTruncated = false
        claimLedgerGeneration &+= 1
        await loadClaimLedger(force: true)
    }

    func setClaimLedgerWindow(_ window: ClaimLedgerWindow) async {
        guard window != claimLedgerWindow else { return }
        claimLedgerWindow = window
        await loadClaimLedger(force: true)
    }

    // MARK: - Same-key claim conflicts (read-only)

    /// Bounded read of same-key groups for the selected project. This is a
    /// separate request/state/generation from `claim.list`: a failure reports a
    /// conflict-local error and never clears the ledger rows, counts, filter,
    /// or window. Grouping never resolves, verifies, supersedes, or archives a
    /// claim.
    func loadClaimConflicts(force: Bool = false) async {
        guard let projectID = selectedProjectID else {
            resetClaimConflictsState()
            return
        }
        if !force {
            if claimConflictsBusy {
                return
            }
            if claimConflictsLoaded, claimConflictsProjectID == projectID {
                return
            }
        }
        let selection = selectionGeneration
        claimConflictsGeneration &+= 1
        let generation = claimConflictsGeneration
        claimConflictsBusy = true
        claimConflictsError = nil
        claimConflictsProjectID = projectID
        defer {
            if generation == claimConflictsGeneration, selection == selectionGeneration {
                claimConflictsBusy = false
            }
        }
        do {
            let result = try await claimConflictRPC.claimConflicts(
                projectID: projectID,
                limit: ClaimConflictsRequestLimit.cardGroupLimit
            )
            guard generation == claimConflictsGeneration,
                  selection == selectionGeneration,
                  projectID == selectedProjectID
            else {
                return
            }
            claimConflicts = result
            claimConflictsLoaded = true
        } catch {
            guard generation == claimConflictsGeneration,
                  selection == selectionGeneration,
                  projectID == selectedProjectID
            else {
                return
            }
            claimConflicts = nil
            claimConflictsError = ClaimLedgerErrorSurface.from(error)
            claimConflictsLoaded = true
        }
    }

    // MARK: - Claim detail (read-only)

    /// Opens the read-only detail sheet for a claim in the selected project.
    /// This resets detail state and starts no request; the sheet performs one
    /// explicit history read on open, and the quote check is an explicit
    /// button. A different project's claim is ignored rather than displayed
    /// under the wrong project.
    func openClaimDetail(_ claim: ProjectClaim) {
        guard let projectID = selectedProjectID,
              claim.projectID.isEmpty || claim.projectID == projectID else { return }
        claimDetailGeneration &+= 1
        claimDetailCheckGeneration &+= 1
        claimDetailHistoryGeneration &+= 1
        selectedClaimID = claim.id
        claimDetailProjectID = projectID
        claimDetailSelection = ProjectClaimDetailSelection(claim: claim)
        claimDetailCheck = nil
        claimDetailHistory = nil
        claimDetailCheckBusy = false
        claimDetailHistoryBusy = false
        claimDetailCheckError = nil
        claimDetailHistoryError = nil
        claimDetailCheckLoaded = false
        claimDetailHistoryLoaded = false
    }

    /// Closes the sheet and invalidates any in-flight detail read. The claim
    /// list is deliberately untouched.
    func closeClaimDetail() {
        resetClaimDetailState()
    }

    /// Explicit `claim.check` read. A failure reports a detail-local error and
    /// never clears the claim list or another claim's result.
    func runClaimDetailCheck() async {
        guard let context = claimDetailContext() else { return }
        let selection = selectionGeneration
        let detailGeneration = claimDetailGeneration
        claimDetailCheckGeneration &+= 1
        let generation = claimDetailCheckGeneration
        claimDetailCheckBusy = true
        claimDetailCheckError = nil
        defer {
            if generation == claimDetailCheckGeneration,
               detailGeneration == claimDetailGeneration,
               selection == selectionGeneration
            {
                claimDetailCheckBusy = false
            }
        }
        do {
            let result = try await claimDetailRPC.claimCheck(claimID: context.claimID)
            guard generation == claimDetailCheckGeneration,
                  detailGeneration == claimDetailGeneration,
                  selection == selectionGeneration,
                  context.projectID == selectedProjectID,
                  context.claimID == selectedClaimID
            else {
                return
            }
            claimDetailCheck = result
            claimDetailCheckLoaded = true
        } catch {
            guard generation == claimDetailCheckGeneration,
                  detailGeneration == claimDetailGeneration,
                  selection == selectionGeneration,
                  context.projectID == selectedProjectID,
                  context.claimID == selectedClaimID
            else {
                return
            }
            claimDetailCheck = nil
            claimDetailCheckError = ClaimLedgerErrorSurface.from(error)
            claimDetailCheckLoaded = true
        }
    }

    /// Explicit `claim.history` read, bounded to the sheet's 50-row window.
    /// The sheet calls this once when it opens and on an explicit refresh.
    func loadClaimDetailHistory(force: Bool = false) async {
        guard let context = claimDetailContext() else { return }
        if !force {
            if claimDetailHistoryBusy {
                return
            }
            if claimDetailHistoryLoaded {
                return
            }
        }
        let selection = selectionGeneration
        let detailGeneration = claimDetailGeneration
        claimDetailHistoryGeneration &+= 1
        let generation = claimDetailHistoryGeneration
        claimDetailHistoryBusy = true
        claimDetailHistoryError = nil
        defer {
            if generation == claimDetailHistoryGeneration,
               detailGeneration == claimDetailGeneration,
               selection == selectionGeneration
            {
                claimDetailHistoryBusy = false
            }
        }
        do {
            let result = try await claimDetailRPC.claimHistory(
                claimID: context.claimID,
                limit: ClaimHistoryRequestLimit.detailLimit
            )
            guard generation == claimDetailHistoryGeneration,
                  detailGeneration == claimDetailGeneration,
                  selection == selectionGeneration,
                  context.projectID == selectedProjectID,
                  context.claimID == selectedClaimID
            else {
                return
            }
            claimDetailHistory = ProjectClaimHistoryResult(
                claimID: result.claimID,
                projectID: result.projectID,
                events: result.newestFirst(limit: ClaimHistoryRequestLimit.detailLimit),
                truncated: result.truncated
            )
            claimDetailHistoryLoaded = true
        } catch {
            guard generation == claimDetailHistoryGeneration,
                  detailGeneration == claimDetailGeneration,
                  selection == selectionGeneration,
                  context.projectID == selectedProjectID,
                  context.claimID == selectedClaimID
            else {
                return
            }
            claimDetailHistory = nil
            claimDetailHistoryError = ClaimLedgerErrorSurface.from(error)
            claimDetailHistoryLoaded = true
        }
    }

    /// The selected claim must still belong to the selected project and match
    /// the sheet selection before a detail read may start or land.
    private func claimDetailContext() -> (projectID: String, claimID: String)? {
        guard let projectID = selectedProjectID,
              let claimID = selectedClaimID,
              claimDetailProjectID == projectID,
              claimDetailSelection?.claim.id == claimID
        else {
            return nil
        }
        return (projectID, claimID)
    }

    /// Cleared on project switch and disconnect. Filter/window preferences are
    /// not evidence and stay put; every project-scoped row is dropped.
    func resetClaimLedgerState() {
        claimLedgerGeneration &+= 1
        claimLedgerEntries = []
        claimLedgerCounts = .empty
        claimLedgerGeneratedAt = nil
        claimLedgerWarnings = []
        claimLedgerTruncated = false
        claimLedgerBusy = false
        claimLedgerError = nil
        claimLedgerLoaded = false
        claimLedgerProjectID = nil
        resetClaimConflictsState()
        resetClaimDetailState()
    }

    /// Cleared on project switch and disconnect. A conflict read is independent
    /// evidence and never touches the claim list.
    func resetClaimConflictsState() {
        claimConflictsGeneration &+= 1
        claimConflicts = nil
        claimConflictsBusy = false
        claimConflictsError = nil
        claimConflictsLoaded = false
        claimConflictsProjectID = nil
    }

    /// Detail reads share the project switch/disconnect boundary but never
    /// write the ledger rows or counts.
    func resetClaimDetailState() {
        claimDetailGeneration &+= 1
        claimDetailCheckGeneration &+= 1
        claimDetailHistoryGeneration &+= 1
        selectedClaimID = nil
        claimDetailProjectID = nil
        claimDetailSelection = nil
        claimDetailCheck = nil
        claimDetailHistory = nil
        claimDetailCheckBusy = false
        claimDetailHistoryBusy = false
        claimDetailCheckError = nil
        claimDetailHistoryError = nil
        claimDetailCheckLoaded = false
        claimDetailHistoryLoaded = false
    }
}
