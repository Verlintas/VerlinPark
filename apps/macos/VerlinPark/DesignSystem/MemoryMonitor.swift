import Darwin
import Foundation
import Observation

@MainActor
@Observable
final class MemoryMonitor {
    var appBytes: UInt64 = 0
    var daemonBytes: UInt64 = 0

    private var task: Task<Void, Never>?
    private var refreshTask: Task<Void, Never>?
    private var refreshInFlight = false

    var totalBytes: UInt64 {
        appBytes + daemonBytes
    }

    var text: String {
        let formatted = ByteCountFormatter.string(
            fromByteCount: Int64(totalBytes),
            countStyle: .memory
        )
        return formatted.replacingOccurrences(of: "Zero KB", with: "0 MB")
    }

    func start() {
        guard task == nil else { return }
        refresh()
        task = Task { [weak self] in
            while !Task.isCancelled {
                try? await Task.sleep(for: .seconds(2))
                self?.refresh()
            }
        }
    }

    func refresh() {
        guard !refreshInFlight else { return }
        refreshInFlight = true
        refreshTask?.cancel()
        refreshTask = Task.detached(priority: .utility) { [weak self] in
            let app = Self.residentBytes(pid: getpid())
            let daemon = Self.readDiscovery().map { Self.residentBytes(pid: Int32($0.pid)) } ?? 0
            await MainActor.run {
                guard let self else { return }
                self.refreshInFlight = false
                self.appBytes = app
                self.daemonBytes = daemon
            }
        }
    }

    func stop() {
        task?.cancel()
        task = nil
        refreshTask?.cancel()
        refreshTask = nil
        refreshInFlight = false
    }

    private nonisolated static func readDiscovery() -> Discovery? {
        let base: URL = if let path = ProcessInfo.processInfo.environment["VERLINPARK_DATA_DIR"] {
            URL(fileURLWithPath: path, isDirectory: true)
        } else {
            (FileManager.default.urls(
                for: .applicationSupportDirectory,
                in: .userDomainMask
            ).first ?? URL(fileURLWithPath: NSHomeDirectory()))
                .appendingPathComponent("VerlinPark", isDirectory: true)
        }
        let url = base
            .appendingPathComponent("run/daemon.json")
        guard let data = try? Data(contentsOf: url) else { return nil }
        return try? JSONDecoder().decode(Discovery.self, from: data)
    }

    private nonisolated static func residentBytes(pid: Int32) -> UInt64 {
        guard pid > 0 else { return 0 }
        var info = proc_taskinfo()
        let size = MemoryLayout<proc_taskinfo>.size
        let result = proc_pidinfo(
            pid,
            PROC_PIDTASKINFO,
            0,
            &info,
            Int32(size)
        )
        guard result == Int32(size) else { return 0 }
        return info.pti_resident_size
    }
}
