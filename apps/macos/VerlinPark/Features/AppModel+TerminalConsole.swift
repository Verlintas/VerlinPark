import Foundation

// MARK: - Terminal, console, and supervised process state

extension AppModel {
    func detachTerminalForSelectionChange() {
        terminalGeneration &+= 1
        let oldID = terminalID
        terminalID = nil
        terminalWorktree = ""
        terminalData = Data()
        terminalSeq = 0
        terminalStatus = "closed"
        terminalExitCode = nil
        terminalError = nil
        terminalSessionID = nil
        terminalBusy = false
        guard let oldID else { return }
        Task { [core] in
            _ = try? await core.closeTerminal(terminalID: oldID)
        }
    }

    func detachConsoleForSelectionChange() {
        consoleGeneration &+= 1
        let oldID = consoleID
        consoleID = nil
        consoleWorktree = ""
        consoleOutput = ""
        consoleSeq = 0
        consoleStatus = "closed"
        consoleExitCode = nil
        consoleInput = ""
        consoleError = nil
        consoleBusy = false
        guard let oldID else { return }
        Task { [core] in
            _ = try? await core.closeConsole(consoleID: oldID)
        }
    }

    func openTerminal() async {
        guard let sessionID = selectedSessionID else {
            terminalError = "Select a session before opening a terminal."
            return
        }
        guard terminalID == nil else { return }
        let generation = selectionGeneration
        let terminalGen = terminalGeneration
        terminalBusy = true
        defer {
            if generation == selectionGeneration, terminalGen == terminalGeneration {
                terminalBusy = false
            }
        }
        do {
            let opened = try await core.openTerminal(
                sessionID: sessionID,
                cols: terminalCols,
                rows: terminalRows
            )
            guard isCurrent(sessionID: sessionID, generation: generation),
                  terminalGen == terminalGeneration,
                  terminalID == nil
            else {
                // The operator switched sessions while the PTY was opening.
                // Close the orphaned daemon terminal and never attach it.
                _ = try? await core.closeTerminal(terminalID: opened.terminalId)
                return
            }
            terminalID = opened.terminalId
            terminalWorktree = opened.worktree
            terminalData = Data()
            terminalSeq = 0
            terminalStatus = "running"
            terminalExitCode = nil
            terminalError = nil
            terminalSessionID = sessionID
        } catch {
            guard generation == selectionGeneration, terminalGen == terminalGeneration else {
                return
            }
            terminalError = error.localizedDescription
            handle(error)
        }
    }

    func sendTerminalInput(_ data: Data) async {
        guard let terminalID else { return }
        let generation = selectionGeneration
        let terminalGen = terminalGeneration
        do {
            _ = try await core.writeTerminal(terminalID: terminalID, data: data)
        } catch {
            guard generation == selectionGeneration, terminalGen == terminalGeneration else {
                return
            }
            terminalError = error.localizedDescription
        }
    }

    func pollTerminal() async {
        guard let id = terminalID else { return }
        let sessionID = selectedSessionID
        let generation = selectionGeneration
        let terminalGen = terminalGeneration
        do {
            let result = try await core.readTerminal(
                terminalID: id,
                afterSeq: terminalSeq
            )
            guard terminalID == id,
                  terminalGen == terminalGeneration,
                  generation == selectionGeneration,
                  sessionID == selectedSessionID
            else { return }
            for chunk in result.chunks {
                if let data = Data(base64Encoded: chunk.data) {
                    terminalData.append(data)
                }
            }
            if terminalData.count > 2_000_000 {
                // Rebase to a zero-based Data value so terminal feeding offsets
                // never operate on a non-zero slice start index.
                terminalData = Data(terminalData.suffix(1_500_000))
            }
            terminalSeq = result.nextSeq
            if result.status != terminalStatus {
                terminalStatus = result.status
                if result.status != "running" {
                    terminalExitCode = result.exitCode
                }
            }
            if result.dropped > 0 {
                terminalError = "terminal output buffer dropped \(result.dropped) chunks"
            }
        } catch {
            guard terminalID == id,
                  terminalGen == terminalGeneration,
                  generation == selectionGeneration
            else { return }
            terminalError = error.localizedDescription
        }
    }

    func resizeTerminal(cols: Int, rows: Int) async {
        guard let id = terminalID else { return }
        let generation = selectionGeneration
        let terminalGen = terminalGeneration
        let cols = cols.clamped(to: 1 ... 500)
        let rows = rows.clamped(to: 1 ... 500)
        guard cols != terminalCols || rows != terminalRows else { return }
        terminalCols = cols
        terminalRows = rows
        do {
            _ = try await core.resizeTerminal(
                terminalID: id,
                cols: cols,
                rows: rows
            )
        } catch {
            guard terminalID == id,
                  terminalGen == terminalGeneration,
                  generation == selectionGeneration
            else { return }
            terminalError = error.localizedDescription
        }
    }

    func closeTerminal() async {
        guard let id = terminalID else { return }
        let generation = selectionGeneration
        let terminalGen = terminalGeneration
        terminalBusy = true
        defer {
            if terminalGen == terminalGeneration {
                terminalBusy = false
            }
        }
        do {
            let result = try await core.closeTerminal(terminalID: id)
            guard terminalID == id,
                  terminalGen == terminalGeneration,
                  generation == selectionGeneration
            else { return }
            terminalExitCode = result.exitCode ?? terminalExitCode
            terminalID = nil
            terminalWorktree = ""
            terminalStatus = "closed"
            terminalSessionID = nil
        } catch {
            // A failed close must not leave a stale PTY attached to the
            // session. Drop local state and surface the error.
            guard terminalID == id,
                  terminalGen == terminalGeneration,
                  generation == selectionGeneration
            else { return }
            terminalError = error.localizedDescription
            terminalID = nil
            terminalWorktree = ""
            terminalStatus = "closed"
            terminalSessionID = nil
        }
    }

    func openConsole() async {
        guard let sessionID = selectedSessionID else {
            consoleError = "Select a session before opening a console."
            return
        }
        guard consoleID == nil else { return }
        let generation = selectionGeneration
        let consoleGen = consoleGeneration
        consoleBusy = true
        defer {
            if generation == selectionGeneration, consoleGen == consoleGeneration {
                consoleBusy = false
            }
        }
        do {
            let opened = try await core.openConsole(sessionID: sessionID)
            guard isCurrent(sessionID: sessionID, generation: generation),
                  consoleGen == consoleGeneration,
                  consoleID == nil
            else {
                _ = try? await core.closeConsole(consoleID: opened.consoleId)
                return
            }
            consoleID = opened.consoleId
            consoleWorktree = opened.worktree
            consoleOutput = "Console ready in \(opened.worktree)\n"
            consoleSeq = 0
            consoleStatus = "running"
            consoleExitCode = nil
            consoleInput = ""
            consoleError = nil
        } catch {
            guard generation == selectionGeneration, consoleGen == consoleGeneration else {
                return
            }
            consoleError = error.localizedDescription
            handle(error)
        }
    }

    func sendConsole() async {
        guard let id = consoleID else { return }
        let generation = selectionGeneration
        let consoleGen = consoleGeneration
        let command = consoleInput
        guard !command.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else { return }
        consoleInput = ""
        consoleOutput += "$ \(command)\n"
        do {
            _ = try await core.writeConsole(
                consoleID: id,
                data: command + "\n"
            )
        } catch {
            guard consoleID == id,
                  consoleGen == consoleGeneration,
                  generation == selectionGeneration
            else { return }
            consoleError = error.localizedDescription
        }
    }

    func pollConsole() async {
        guard let id = consoleID else { return }
        let generation = selectionGeneration
        let consoleGen = consoleGeneration
        do {
            let result = try await core.readConsole(
                consoleID: id,
                afterSeq: consoleSeq
            )
            guard consoleID == id,
                  consoleGen == consoleGeneration,
                  generation == selectionGeneration
            else { return }
            if !result.chunks.isEmpty {
                consoleOutput += result.chunks.map(\.text).joined()
                if consoleOutput.count > 400_000 {
                    consoleOutput = String(consoleOutput.suffix(300_000))
                }
            }
            consoleSeq = result.nextSeq
            if result.status != consoleStatus {
                consoleStatus = result.status
                if result.status != "running" {
                    consoleExitCode = result.exitCode
                }
            }
            if result.dropped > 0 {
                consoleError = "console output buffer dropped \(result.dropped) chunks"
            }
        } catch {
            guard consoleID == id,
                  consoleGen == consoleGeneration,
                  generation == selectionGeneration
            else { return }
            consoleError = error.localizedDescription
        }
    }

    func interruptConsole() async {
        guard let id = consoleID else { return }
        let generation = selectionGeneration
        let consoleGen = consoleGeneration
        do {
            _ = try await core.signalConsole(consoleID: id, signal: "int")
        } catch {
            guard consoleID == id,
                  consoleGen == consoleGeneration,
                  generation == selectionGeneration
            else { return }
            consoleError = error.localizedDescription
        }
    }

    func closeConsole() async {
        guard let id = consoleID else { return }
        let generation = selectionGeneration
        let consoleGen = consoleGeneration
        consoleBusy = true
        defer {
            if consoleGen == consoleGeneration {
                consoleBusy = false
            }
        }
        do {
            let result = try await core.closeConsole(consoleID: id)
            guard consoleID == id,
                  consoleGen == consoleGeneration,
                  generation == selectionGeneration
            else { return }
            consoleExitCode = result.exitCode ?? consoleExitCode
            consoleStatus = "closed"
            consoleID = nil
            consoleWorktree = ""
        } catch {
            guard consoleID == id,
                  consoleGen == consoleGeneration,
                  generation == selectionGeneration
            else { return }
            consoleError = error.localizedDescription
            consoleID = nil
            consoleWorktree = ""
            consoleStatus = "closed"
        }
    }

    func clearConsole() {
        consoleOutput = ""
    }

    func loadProcesses() async {
        guard let sessionID = selectedSessionID
        else {
            supervisedProcesses = []
            selectedProcessID = nil
            processLogs = ""
            return
        }
        let generation = selectionGeneration
        processesBusy = true
        defer {
            if generation == selectionGeneration {
                processesBusy = false
            }
        }
        do {
            let result = try await core.listProcesses(sessionID: sessionID)
            guard isCurrent(sessionID: sessionID, generation: generation) else { return }
            supervisedProcesses = result.processes
            if let selectedProcessID,
               !result.processes.contains(where: { $0.id == selectedProcessID })
            {
                self.selectedProcessID = nil
                processLogs = ""
            }
            if selectedProcessID == nil {
                selectedProcessID = result.processes.first?.id
            }
            processesError = nil
            if let selectedProcessID {
                await loadProcessLogs(processID: selectedProcessID)
            }
        } catch {
            guard isCurrent(sessionID: sessionID, generation: generation) else { return }
            processesError = error.localizedDescription
            handle(error)
        }
    }

    func loadProcessLogs(processID: String) async {
        guard let sessionID = selectedSessionID else { return }
        let generation = selectionGeneration
        do {
            let result = try await core.processLogs(
                sessionID: sessionID,
                processID: processID,
                maxBytes: 65536,
                fromEnd: true
            )
            guard isCurrent(sessionID: sessionID, generation: generation) else { return }
            var text = result.content
            if result.rotated {
                text = "[older output was dropped by bounded rotation]\n" + text
            }
            if text.count > 200_000 {
                text = String(text.suffix(160_000))
            }
            processLogs = text
        } catch {
            if isCurrent(sessionID: sessionID, generation: generation) {
                processesError = error.localizedDescription
            }
        }
    }

    func refreshProcessSummary() async {
        guard let sessionID = selectedSessionID else {
            processSummary = []
            return
        }
        let generation = selectionGeneration
        do {
            let result = try await core.listProcesses(
                sessionID: sessionID,
                includeFinished: false,
                limit: 8
            )
            guard isCurrent(sessionID: sessionID, generation: generation) else { return }
            processSummary = result.processes
        } catch {
            // A transient summary failure must not replace the Stage with an
            // error banner; the Preview card owns detailed diagnostics.
            if isCurrent(sessionID: sessionID, generation: generation) {
                processSummary = []
            }
        }
    }

    var activeProcessCount: Int {
        processSummary.count
    }

    func stopSupervisedProcess(_ processID: String) async {
        guard let sessionID = selectedSessionID else { return }
        processStopBusy = true
        defer { processStopBusy = false }
        do {
            let result = try await core.stopProcess(sessionID: sessionID, processID: processID)
            if let index = supervisedProcesses.firstIndex(where: { $0.id == processID }) {
                supervisedProcesses[index] = result.process
            }
            if result.process.state != "running", result.process.state != "starting" {
                processSummary.removeAll { $0.id == processID }
            }
            processesError = nil
            await loadProcessLogs(processID: processID)
        } catch {
            processesError = error.localizedDescription
        }
    }
}
