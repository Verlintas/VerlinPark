import Foundation

extension AppModel {
    func loadGitHistory() async {
        guard let sessionID = selectedSessionID else {
            gitCommits = []
            gitSelectedCommit = nil
            gitShow = nil
            gitHistorySessionID = nil
            return
        }
        let generation = selectionGeneration
        let sessionChanged = gitHistorySessionID != sessionID
        gitHistorySessionID = sessionID
        if sessionChanged {
            gitSelectedCommit = nil
            gitShow = nil
        }
        gitLogBusy = true
        defer { gitLogBusy = false }
        do {
            let result = try await core.gitLog(sessionID: sessionID)
            guard sessionID == selectedSessionID,
                  generation == selectionGeneration
            else { return }
            gitCommits = result.commits
            gitBranch = result.branch
            gitBaseCommit = result.baseCommit
            gitLogError = nil
            if let selected = gitSelectedCommit,
               !result.commits.contains(where: { $0.hash == selected })
            {
                gitSelectedCommit = nil
                gitShow = nil
            }
            if let selected = gitSelectedCommit {
                await loadGitCommit(selected)
            } else if let first = result.commits.first {
                await loadGitCommit(first.hash)
            }
        } catch {
            gitLogError = error.localizedDescription
        }
    }

    func loadGitCommit(_ hash: String) async {
        guard let sessionID = selectedSessionID else { return }
        gitSelectedCommit = hash
        gitShowBusy = true
        gitShowError = nil
        defer { gitShowBusy = false }
        do {
            let show = try await core.gitShow(sessionID: sessionID, commit: hash)
            guard sessionID == selectedSessionID, gitSelectedCommit == hash else { return }
            gitShow = show
        } catch {
            guard sessionID == selectedSessionID, gitSelectedCommit == hash else { return }
            gitShow = nil
            gitShowError = error.localizedDescription
        }
    }

    func loadWorkspaceTree() async {
        guard let sessionID = selectedSessionID else {
            workspaceEntries = []
            resetWorkspaceBrowser()
            workspaceSelectedPath = nil
            workspaceFile = nil
            workspaceDraft = ""
            workspaceDraftPath = nil
            workspaceSessionID = nil
            return
        }
        let sessionChanged = workspaceSessionID != sessionID
        workspaceSessionID = sessionID
        if sessionChanged {
            workspaceFilter = ""
            workspaceSelectedPath = nil
            workspaceFile = nil
            workspaceDraft = ""
            workspaceDraftPath = nil
        }
        workspaceTreeBusy = true
        defer { workspaceTreeBusy = false }
        do {
            let result = try await core.workspaceTree(sessionID: sessionID)
            guard sessionID == selectedSessionID else { return }
            workspaceEntries = result.entries
            workspaceTreeError = result.truncated ? "File list truncated to 5000 entries." : nil
            if let selected = workspaceSelectedPath,
               !result.entries.contains(where: { $0.path == selected && !$0.isDirectory })
            {
                workspaceSelectedPath = nil
                workspaceFile = nil
                workspaceDraft = ""
                workspaceDraftPath = nil
            }
        } catch {
            workspaceTreeError = error.localizedDescription
        }
    }

    func resetWorkspaceBrowser() {
        workspaceDirectories = [:]
        workspaceSearchResults = []
        workspaceSearchBusy = false
        workspaceSearchError = nil
        workspaceSearchTruncated = false
        workspaceSearchQuery = ""
        workspaceSearchMode = .names
        workspaceContentMatches = []
        workspaceContentSearchBusy = false
        workspaceContentSearchError = nil
        workspaceContentSearchTruncated = false
        workspaceContentFilesScanned = 0
        workspaceContentSearchQuery = ""
    }

    func loadWorkspaceRoot() async {
        if workspaceDirectories[""] == nil {
            await loadWorkspaceDirectory("", reset: true)
        }
    }

    func loadWorkspaceDirectory(_ path: String, reset: Bool = false) async {
        guard let sessionID = selectedSessionID else { return }
        let generation = selectionGeneration
        if !reset, workspaceDirectories[path]?.loading == true {
            return
        }
        var state = workspaceDirectories[path] ?? WorkspaceDirectoryState()
        state.loading = true
        state.error = nil
        workspaceDirectories[path] = state
        do {
            let result = try await core.workspaceList(
                sessionID: sessionID,
                path: path,
                offset: 0,
                limit: 500
            )
            guard isCurrent(sessionID: sessionID, generation: generation) else { return }
            workspaceDirectories[path] = WorkspaceDirectoryState(
                entries: result.entries,
                total: result.total,
                hasMore: result.hasMore,
                truncated: result.truncated
            )
        } catch {
            guard isCurrent(sessionID: sessionID, generation: generation) else { return }
            var failed = workspaceDirectories[path] ?? WorkspaceDirectoryState()
            failed.loading = false
            failed.error = error.localizedDescription
            workspaceDirectories[path] = failed
        }
    }

    func loadMoreWorkspaceDirectory(_ path: String) async {
        guard let sessionID = selectedSessionID else { return }
        var state = workspaceDirectories[path] ?? WorkspaceDirectoryState()
        guard state.hasMore, !state.loading, !state.loadingMore else { return }
        state.loadingMore = true
        workspaceDirectories[path] = state
        let generation = selectionGeneration
        do {
            let result = try await core.workspaceList(
                sessionID: sessionID,
                path: path,
                offset: state.entries.count,
                limit: 500
            )
            guard isCurrent(sessionID: sessionID, generation: generation) else { return }
            var updated = workspaceDirectories[path] ?? state
            updated.entries.append(contentsOf: result.entries)
            updated.total = result.total
            updated.hasMore = result.hasMore
            updated.truncated = result.truncated
            updated.loadingMore = false
            workspaceDirectories[path] = updated
        } catch {
            guard isCurrent(sessionID: sessionID, generation: generation) else { return }
            var failed = workspaceDirectories[path] ?? state
            failed.loadingMore = false
            failed.error = error.localizedDescription
            workspaceDirectories[path] = failed
        }
    }

    func refreshWorkspaceBrowser() async {
        guard let sessionID = selectedSessionID else {
            resetWorkspaceBrowser()
            return
        }
        let generation = selectionGeneration
        workspaceDirectories = [:]
        workspaceSearchResults = []
        workspaceSearchError = nil
        workspaceSearchTruncated = false
        workspaceSearchQuery = ""
        workspaceContentMatches = []
        workspaceContentSearchError = nil
        workspaceContentSearchTruncated = false
        workspaceContentFilesScanned = 0
        workspaceContentSearchQuery = ""
        await loadWorkspaceDirectory("", reset: true)
        guard isCurrent(sessionID: sessionID, generation: generation) else { return }
    }

    func searchWorkspace(_ rawQuery: String) async {
        guard let sessionID = selectedSessionID else { return }
        let query = rawQuery.trimmingCharacters(in: .whitespacesAndNewlines)
        workspaceSearchQuery = query
        workspaceSearchError = nil
        if query.isEmpty {
            workspaceSearchResults = []
            workspaceSearchTruncated = false
            workspaceSearchBusy = false
            return
        }
        workspaceSearchBusy = true
        let generation = selectionGeneration
        do {
            let result = try await core.workspaceSearch(sessionID: sessionID, query: query)
            guard isCurrent(sessionID: sessionID, generation: generation),
                  workspaceSearchQuery == query
            else { return }
            workspaceSearchResults = result.entries
            workspaceSearchTruncated = result.truncated
            workspaceSearchBusy = false
        } catch {
            guard isCurrent(sessionID: sessionID, generation: generation),
                  workspaceSearchQuery == query
            else { return }
            workspaceSearchError = error.localizedDescription
            workspaceSearchBusy = false
        }
    }

    func searchWorkspaceContents(_ rawQuery: String) async {
        guard let sessionID = selectedSessionID else { return }
        let query = rawQuery.trimmingCharacters(in: .whitespacesAndNewlines)
        workspaceContentSearchQuery = query
        workspaceContentSearchError = nil
        if query.isEmpty {
            workspaceContentMatches = []
            workspaceContentSearchTruncated = false
            workspaceContentFilesScanned = 0
            workspaceContentSearchBusy = false
            return
        }
        workspaceContentSearchBusy = true
        let generation = selectionGeneration
        do {
            let result = try await core.workspaceGrep(sessionID: sessionID, query: query)
            guard selectionGeneration == generation,
                  workspaceContentSearchQuery == query
            else { return }
            workspaceContentMatches = result.matches
            workspaceContentFilesScanned = result.filesScanned
            workspaceContentSearchTruncated = result.truncated
            workspaceContentSearchBusy = false
        } catch {
            guard selectionGeneration == generation,
                  workspaceContentSearchQuery == query
            else { return }
            workspaceContentSearchError = error.localizedDescription
            workspaceContentSearchBusy = false
        }
    }

    func setWorkspaceSearchMode(_ mode: WorkspaceSearchMode) {
        if workspaceSearchMode != mode {
            workspaceSearchMode = mode
            workspaceContentSearchError = nil
        }
    }

    func fetchWorkspaceFile(path: String) async -> WorkspaceFileResult? {
        guard let sessionID = selectedSessionID else { return nil }
        do {
            return try await core.workspaceFile(sessionID: sessionID, path: path)
        } catch {
            handle(error)
            return nil
        }
    }

    func writeWorkspaceFile(
        path: String,
        content: String,
        expectedSha256: String?
    ) async -> WorkspaceWriteResult? {
        guard let sessionID = selectedSessionID else { return nil }
        do {
            return try await core.workspaceWrite(
                sessionID: sessionID,
                path: path,
                content: content,
                expectedSha256: expectedSha256
            )
        } catch {
            handle(error)
            return nil
        }
    }

    func openWorkspaceFile(_ entry: WorkspaceEntry) async {
        guard !entry.isDirectory, let sessionID = selectedSessionID else { return }
        workspaceSelectedPath = entry.path
        workspaceFileBusy = true
        workspaceFileError = nil
        workspaceSaveStatus = nil
        defer { workspaceFileBusy = false }
        do {
            let file = try await core.workspaceFile(sessionID: sessionID, path: entry.path)
            guard sessionID == selectedSessionID,
                  workspaceSelectedPath == entry.path
            else { return }
            workspaceFile = file
            workspaceDraft = file.content
            workspaceDraftPath = file.path
        } catch {
            guard sessionID == selectedSessionID,
                  workspaceSelectedPath == entry.path
            else { return }
            workspaceFile = nil
            workspaceDraft = ""
            workspaceDraftPath = nil
            workspaceFileError = error.localizedDescription
        }
    }

    func saveWorkspaceFile(content: String) async -> Bool {
        guard let sessionID = selectedSessionID,
              let file = workspaceFile,
              file.editable
        else {
            workspaceSaveStatus = "This file is read-only."
            return false
        }
        let savingPath = file.path
        workspaceSaveBusy = true
        workspaceSaveStatus = nil
        defer { workspaceSaveBusy = false }
        do {
            let result = try await core.workspaceWrite(
                sessionID: sessionID,
                path: file.path,
                content: content,
                expectedSha256: file.sha256
            )
            guard sessionID == selectedSessionID,
                  workspaceDraftPath == savingPath,
                  workspaceFile?.path == savingPath
            else { return false }
            workspaceFile = WorkspaceFileResult(
                path: result.path,
                size: result.size,
                truncated: false,
                binary: false,
                content: content,
                sha256: result.sha256,
                editable: true
            )
            workspaceDraft = content
            workspaceDraftPath = result.path
            workspaceFileError = nil
            workspaceSaveStatus = "Saved \(result.path) (\(result.size) bytes)."
            await loadDiff()
            return true
        } catch {
            workspaceSaveStatus = error.localizedDescription
            return false
        }
    }

    func reloadWorkspaceFile() async {
        guard let path = workspaceSelectedPath,
              let entry = workspaceEntries.first(where: { $0.path == path })
        else { return }
        await openWorkspaceFile(entry)
    }
}
