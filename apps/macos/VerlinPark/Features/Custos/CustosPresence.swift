import AppKit
import AVFoundation
import CoreImage
import LocalAuthentication
import Observation
import Security
import SwiftUI
import Vision

// MARK: - Frame types

struct PresenceFace: Sendable {
    let boundingBox: CGRect
    let embedding: [Float]
    let area: CGFloat
}

struct PresenceFrame: @unchecked Sendable {
    let faces: [PresenceFace]
    let largestFace: CGImage?
    let capturedAt: Date
}

// MARK: - Camera

final class PresenceCamera: NSObject, AVCaptureVideoDataOutputSampleBufferDelegate, @unchecked Sendable {
    private let session = AVCaptureSession()
    private let queue = DispatchQueue(label: "com.verlintas.custos.presence.camera")
    private let context = CIContext(options: nil)
    private let faceRequest = VNDetectFaceRectanglesRequest()
    private let featureRequest = VNGenerateImageFeaturePrintRequest()
    private var configured = false
    private var frameIndex = 0
    private var running = false

    var onFrame: (@Sendable (PresenceFrame) -> Void)?
    var onError: (@Sendable (String) -> Void)?

    static var authorizationStatus: AVAuthorizationStatus {
        AVCaptureDevice.authorizationStatus(for: .video)
    }

    func start() async -> Bool {
        let granted = await AVCaptureDevice.requestAccess(for: .video)
        guard granted else {
            onError?(
                "Camera permission was denied. Enable it in System Settings → Privacy & Security → Camera."
            )
            return false
        }
        var failure: String?
        queue.sync {
            do {
                try configureIfNeeded()
                if !session.isRunning {
                    session.startRunning()
                }
                running = true
            } catch {
                failure = "Camera unavailable: \(error.localizedDescription)"
            }
        }
        if let failure {
            onError?(failure)
            return false
        }
        return true
    }

    func stop() {
        queue.async { [weak self] in
            guard let self else { return }
            if session.isRunning {
                session.stopRunning()
            }
            running = false
        }
    }

    private func configureIfNeeded() throws {
        guard !configured else { return }
        let device = AVCaptureDevice.default(.builtInWideAngleCamera, for: .video, position: .front)
            ?? AVCaptureDevice.default(for: .video)
        guard let device else {
            throw NSError(
                domain: "CustosPresence",
                code: 1,
                userInfo: [NSLocalizedDescriptionKey: "No front camera is available."]
            )
        }
        let input = try AVCaptureDeviceInput(device: device)
        let output = AVCaptureVideoDataOutput()
        output.alwaysDiscardsLateVideoFrames = true
        output.videoSettings = [kCVPixelBufferPixelFormatTypeKey as String: kCVPixelFormatType_32BGRA]
        output.setSampleBufferDelegate(self, queue: queue)

        session.beginConfiguration()
        session.sessionPreset = .low
        guard session.canAddInput(input), session.canAddOutput(output) else {
            session.commitConfiguration()
            throw NSError(
                domain: "CustosPresence",
                code: 2,
                userInfo: [NSLocalizedDescriptionKey: "The camera input/output could not be attached."]
            )
        }
        session.addInput(input)
        session.addOutput(output)
        session.commitConfiguration()
        configured = true
    }

    func captureOutput(
        _: AVCaptureOutput,
        didOutput sampleBuffer: CMSampleBuffer,
        from _: AVCaptureConnection
    ) {
        guard running, let pixelBuffer = CMSampleBufferGetImageBuffer(sampleBuffer) else { return }
        frameIndex += 1
        if frameIndex % 3 != 0 {
            return
        }
        analyze(pixelBuffer)
    }

    private func analyze(_ pixelBuffer: CVPixelBuffer) {
        let handler = VNImageRequestHandler(cvPixelBuffer: pixelBuffer, orientation: .up, options: [:])
        do {
            try handler.perform([faceRequest])
        } catch {
            onError?("Face detection failed: \(error.localizedDescription)")
            return
        }
        let observations = (faceRequest.results ?? []).sorted {
            $0.boundingBox.width * $0.boundingBox.height > $1.boundingBox.width * $1.boundingBox.height
        }
        guard !observations.isEmpty else {
            onFrame?(PresenceFrame(faces: [], largestFace: nil, capturedAt: Date()))
            return
        }
        let ciImage = CIImage(cvPixelBuffer: pixelBuffer)
        let width = ciImage.extent.width
        let height = ciImage.extent.height
        var faces: [PresenceFace] = []
        var largestFace: CGImage?
        for observation in observations.prefix(4) {
            let box = observation.boundingBox
            let rect = CGRect(
                x: box.minX * width,
                y: box.minY * height,
                width: max(1, box.width * width),
                height: max(1, box.height * height)
            ).insetBy(dx: -0.18 * box.width * width, dy: -0.18 * box.height * height)
                .intersection(ciImage.extent)
            guard rect.width >= 24, rect.height >= 24 else { continue }
            let cropped = ciImage.cropped(to: rect)
            guard let cgImage = context.createCGImage(cropped, from: rect) else { continue }
            if largestFace == nil {
                largestFace = cgImage
            }
            let embedding = featurePrint(cgImage)
            faces.append(PresenceFace(
                boundingBox: box,
                embedding: embedding,
                area: box.width * box.height
            ))
        }
        onFrame?(PresenceFrame(faces: faces, largestFace: largestFace, capturedAt: Date()))
    }

    private func featurePrint(_ image: CGImage) -> [Float] {
        let handler = VNImageRequestHandler(cgImage: image, options: [:])
        do {
            try handler.perform([featureRequest])
        } catch {
            return []
        }
        guard let observation = featureRequest.results?.first as? VNFeaturePrintObservation,
              observation.elementType == .float
        else {
            return []
        }
        return observation.data.withUnsafeBytes { raw in
            Array(raw.bindMemory(to: Float.self))
        }
    }
}

// MARK: - Lock surface

@MainActor
private final class PresenceLockController {
    private var windows: [NSWindow] = []
    private var previousOptions: NSApplication.PresentationOptions?
    private var screenObserver: NSObjectProtocol?

    func show(image: CGImage?, at date: Date, onUnlock: @escaping () -> Void) {
        hide()
        previousOptions = NSApp.presentationOptions
        NSApp.presentationOptions = [
            .disableAppleMenu,
            .disableProcessSwitching,
            .disableForceQuit,
            .disableSessionTermination,
            .disableHideApplication,
        ]
        for screen in NSScreen.screens {
            let window = PresenceLockWindow(
                contentRect: screen.frame,
                styleMask: [.borderless],
                backing: .buffered,
                defer: false,
                screen: screen
            )
            window.level = .screenSaver
            window.collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary, .stationary, .ignoresCycle]
            window.isOpaque = true
            window.backgroundColor = .black
            window.hasShadow = false
            window.sharingType = .none
            window.isReleasedWhenClosed = false
            window.contentView = NSHostingView(rootView: PresenceLockView(
                image: image,
                lockDate: date,
                onUnlock: onUnlock
            ))
            window.orderFrontRegardless()
            windows.append(window)
        }
        NSApp.activate(ignoringOtherApps: true)
        windows.first?.makeKey()
        screenObserver = NotificationCenter.default.addObserver(
            forName: NSApplication.didChangeScreenParametersNotification,
            object: nil,
            queue: .main
        ) { [weak self] _ in
            guard let self, let first = windows.first else { return }
            _ = first
        }
    }

    func hide() {
        if let screenObserver {
            NotificationCenter.default.removeObserver(screenObserver)
            self.screenObserver = nil
        }
        for window in windows {
            window.close()
        }
        windows.removeAll()
        if let previousOptions {
            NSApp.presentationOptions = previousOptions
            self.previousOptions = nil
        }
    }
}

private final class PresenceLockWindow: NSWindow {
    override var canBecomeKey: Bool {
        true
    }

    override var canBecomeMain: Bool {
        true
    }
}

private struct PresenceLockView: View {
    let image: CGImage?
    let lockDate: Date
    let onUnlock: () -> Void

    var body: some View {
        ZStack {
            Color.black.ignoresSafeArea()
            VStack(spacing: 22) {
                Text("UNAUTHORIZED")
                    .font(.system(size: 44, weight: .black, design: .monospaced))
                    .tracking(2)
                    .foregroundStyle(.red)
                Text("未授权访问")
                    .font(.system(size: 20, weight: .semibold, design: .monospaced))
                    .foregroundStyle(.red.opacity(0.92))
                if let image {
                    Image(decorative: image, scale: 1)
                        .interpolation(.none)
                        .resizable()
                        .frame(width: 180, height: 180)
                        .overlay(Rectangle().stroke(.red, lineWidth: 2))
                        .padding(.vertical, 4)
                }
                TimelineView(.periodic(from: .now, by: 1)) { _ in
                    Text(lockDate.formatted(date: .abbreviated, time: .standard))
                        .font(.system(size: 13, weight: .medium, design: .monospaced))
                        .foregroundStyle(.red.opacity(0.85))
                        .monospacedDigit()
                }
                Text("Touch ID or password required")
                    .font(.system(size: 11, weight: .medium, design: .monospaced))
                    .foregroundStyle(.red.opacity(0.75))
                Button("Unlock") { onUnlock() }
                    .buttonStyle(.borderedProminent)
                    .tint(.red)
                    .controlSize(.large)
            }
            .padding(40)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .accessibilityElement(children: .contain)
        .accessibilityLabel("CUSTOS Presence locked. Unauthorized access.")
    }
}

// MARK: - Pure presence math

enum PresenceMath {
    static func cosine(_ lhs: [Float], _ rhs: [Float]) -> Float {
        let count = min(lhs.count, rhs.count)
        guard count > 0 else { return 0 }
        var dot: Float = 0
        var left: Float = 0
        var right: Float = 0
        for index in 0 ..< count {
            dot += lhs[index] * rhs[index]
            left += lhs[index] * lhs[index]
            right += rhs[index] * rhs[index]
        }
        guard left > 0, right > 0 else { return 0 }
        return dot / (sqrt(left) * sqrt(right))
    }

    static func average(_ samples: [[Float]]) -> [Float] {
        let dimensions = samples.map(\.count).min() ?? 0
        guard dimensions > 0 else { return [] }
        var average = [Float](repeating: 0, count: dimensions)
        for sample in samples {
            for index in 0 ..< dimensions {
                average[index] += sample[index]
            }
        }
        let count = Float(samples.count)
        return average.map { $0 / count }
    }

    static func isUnknown(_ embedding: [Float], owner: [Float], threshold: Float) -> Bool {
        guard !embedding.isEmpty else { return true }
        return cosine(embedding, owner) < threshold
    }
}

// MARK: - Model

@MainActor
@Observable
final class CustosPresenceModel {
    enum State: String, Equatable, Sendable {
        case off
        case active
        case paused
        case locked
        case permissionDenied
        case unavailable

        var word: String {
            switch self {
            case .off: "OFF"
            case .active: "ACTIVE"
            case .paused: "PAUSED"
            case .locked: "LOCKED"
            case .permissionDenied: "NO CAMERA"
            case .unavailable: "UNAVAILABLE"
            }
        }
    }

    private(set) var state: State = .off
    private(set) var statusLine = "Presence is off."
    private(set) var hasEnrollment = false
    private(set) var isEnrolling = false
    private(set) var lastError: String?

    @ObservationIgnored private let camera = PresenceCamera()
    @ObservationIgnored private let lock = PresenceLockController()
    @ObservationIgnored private let keychainService = "com.verlintas.VerlinPark.CustosPresence"
    @ObservationIgnored private let keychainAccount = "owner-embedding"
    @ObservationIgnored private var ownerEmbedding: [Float]?
    @ObservationIgnored private var unknownSince: Date?
    @ObservationIgnored private var enrollSamples: [[Float]] = []
    @ObservationIgnored private var pauseTask: Task<Void, Never>?
    @ObservationIgnored private var lockDate: Date?
    @ObservationIgnored private var lockImage: CGImage?
    @ObservationIgnored private var generation: UInt64 = 0
    @ObservationIgnored private var heartbeatTask: Task<Void, Never>?

    /// Feature-print cosine threshold for the owner. This is deliberately
    /// conservative: unknown faces lock; a false negative is a lock, not a
    /// silent bypass.
    private let ownerThreshold: Float = 0.55

    init() {
        ownerEmbedding = loadEmbedding()
        hasEnrollment = ownerEmbedding != nil
        camera.onFrame = { [weak self] frame in
            Task { @MainActor in self?.handle(frame) }
        }
        camera.onError = { [weak self] message in
            Task { @MainActor in self?.handleCameraError(message) }
        }
    }

    var stateWord: String {
        state.word
    }

    var cameraAuthorization: AVAuthorizationStatus {
        PresenceCamera.authorizationStatus
    }

    var cameraAuthorizationLabel: String {
        switch cameraAuthorization {
        case .authorized: "AUTHORIZED"
        case .denied: "DENIED"
        case .restricted: "RESTRICTED"
        case .notDetermined: "NOT DETERMINED"
        @unknown default: "UNKNOWN"
        }
    }

    /// The setup window reads the system TCC status directly; no prompt or
    /// polling is triggered here.
    func refreshCameraAuthorization() {}

    func openCameraSettings() {
        guard let url = URL(
            string: "x-apple.systempreferences:com.apple.preference.security?Privacy_Camera"
        ) else { return }
        NSWorkspace.shared.open(url)
    }

    func start() {
        if hasEnrollment {
            statusLine = "Enrolled. Enable Presence from the Custos menu."
        }
        publishState()
    }

    func enable() async {
        guard state != .active, state != .locked else { return }
        lastError = nil
        let started = await camera.start()
        guard started else {
            state = PresenceCamera.authorizationStatus == .denied ? .permissionDenied : .unavailable
            statusLine = lastError ?? "The camera could not be started."
            return
        }
        state = .active
        unknownSince = nil
        statusLine = hasEnrollment
            ? "Active. Watching for unauthorized faces."
            : "Active, but no owner face is enrolled. Enroll to enable locking."
        publishState()
        startHeartbeat()
    }

    func pause(minutes: Int) async {
        guard await authenticate("Pause CUSTOS Presence") else { return }
        pauseTask?.cancel()
        camera.stop()
        lock.hide()
        state = .paused
        statusLine = "Paused for \(minutes) minute\(minutes == 1 ? "" : "s")."
        stopHeartbeat()
        publishState()
        let seconds = UInt64(max(1, minutes) * 60)
        pauseTask = Task { [weak self] in
            try? await Task.sleep(for: .seconds(seconds))
            guard !Task.isCancelled else { return }
            await self?.enable()
        }
    }

    func disable() async {
        guard await authenticate("Disable CUSTOS Presence") else { return }
        pauseTask?.cancel()
        pauseTask = nil
        camera.stop()
        lock.hide()
        state = .off
        statusLine = "Presence is off."
        stopHeartbeat()
        publishState()
        unknownSince = nil
        lockImage = nil
        lockDate = nil
    }

    func enroll() async {
        guard await authenticate("Enroll the CUSTOS Presence owner") else { return }
        if state != .active {
            await enable()
        }
        guard state == .active else { return }
        enrollSamples = []
        isEnrolling = true
        statusLine = "Hold still: capturing owner face samples…"
        Task { [weak self] in
            try? await Task.sleep(for: .seconds(2))
            await self?.finishEnrollment()
        }
    }

    func testLock() async {
        guard await authenticate("Preview the CUSTOS Presence lock") else { return }
        showLock(image: nil)
    }

    func unlock() async {
        guard state == .locked, await authenticate("Unlock CUSTOS Presence") else { return }
        lock.hide()
        lockImage = nil
        lockDate = nil
        unknownSince = nil
        state = .active
        statusLine = "Unlocked. Watching for unauthorized faces."
        publishState()
        startHeartbeat()
    }

    private func handle(_ frame: PresenceFrame) {
        guard state == .active else { return }
        if isEnrolling {
            for face in frame.faces where !face.embedding.isEmpty {
                enrollSamples.append(face.embedding)
                if enrollSamples.count >= 20 {
                    finishEnrollment()
                    break
                }
            }
            return
        }
        guard let owner = ownerEmbedding else {
            statusLine = "No owner face enrolled. Enroll to enable locking."
            return
        }
        let unknown = frame.faces.contains { face in
            PresenceMath.isUnknown(face.embedding, owner: owner, threshold: ownerThreshold)
        }
        if unknown {
            if unknownSince == nil {
                unknownSince = frame.capturedAt
            } else if let since = unknownSince,
                      frame.capturedAt.timeIntervalSince(since) >= 1.0
            {
                showLock(image: frame.largestFace)
            }
        } else {
            unknownSince = nil
        }
    }

    private func finishEnrollment() {
        guard isEnrolling else { return }
        isEnrolling = false
        guard enrollSamples.count >= 5 else {
            lastError = "Not enough face samples. Face the camera in good light and try again."
            statusLine = lastError ?? "Enrollment failed."
            return
        }
        let average = PresenceMath.average(enrollSamples)
        guard !average.isEmpty else {
            lastError = "The face embedding was empty."
            statusLine = lastError ?? "Enrollment failed."
            return
        }
        guard saveEmbedding(average) else {
            lastError = "The owner embedding could not be stored in the Keychain."
            statusLine = lastError ?? "Enrollment failed."
            return
        }
        ownerEmbedding = average
        hasEnrollment = true
        enrollSamples = []
        statusLine = "Owner enrolled. Presence is active."
        publishState()
        startHeartbeat()
    }

    private func showLock(image: CGImage?) {
        guard state != .locked else { return }
        state = .locked
        lockDate = Date()
        lockImage = image.flatMap { pixelated($0) }
        statusLine = "Unauthorized face detected. Screen covered."
        publishState()
        startHeartbeat()
        unknownSince = nil
        lock.show(image: lockImage, at: lockDate ?? Date()) { [weak self] in
            Task { @MainActor in await self?.unlock() }
        }
    }

    private func handleCameraError(_ message: String) {
        lastError = message
        statusLine = message
        if state == .active {
            state = .unavailable
        }
    }

    private var presenceDataDirectory: URL {
        if let path = ProcessInfo.processInfo.environment["VERLINPARK_DATA_DIR"] {
            return URL(fileURLWithPath: path, isDirectory: true)
        }
        let base = FileManager.default.urls(
            for: .applicationSupportDirectory,
            in: .userDomainMask
        ).first ?? URL(fileURLWithPath: NSHomeDirectory())
        return base.appendingPathComponent("VerlinPark", isDirectory: true)
    }

    private var presenceStateURL: URL {
        presenceDataDirectory.appendingPathComponent("run/presence.json")
    }

    private func startHeartbeat() {
        stopHeartbeat()
        heartbeatTask = Task { [weak self] in
            while !Task.isCancelled {
                self?.publishState()
                try? await Task.sleep(for: .seconds(5))
            }
        }
    }

    private func stopHeartbeat() {
        heartbeatTask?.cancel()
        heartbeatTask = nil
    }

    private func publishState() {
        generation &+= 1
        let payload: [String: Any] = [
            "schema": "verlinpark.custos_presence/v1",
            "locked": state == .locked,
            "state": state.rawValue,
            "generation": generation,
            "updated_at": ISO8601DateFormatter().string(from: Date()),
        ]
        guard let data = try? JSONSerialization.data(withJSONObject: payload) else { return }
        let url = presenceStateURL
        let directory = url.deletingLastPathComponent()
        try? FileManager.default.createDirectory(
            at: directory,
            withIntermediateDirectories: true,
            attributes: [.posixPermissions: 0o700]
        )
        try? data.write(to: url, options: .atomic)
        try? FileManager.default.setAttributes(
            [.posixPermissions: 0o600],
            ofItemAtPath: url.path
        )
    }

    private func authenticate(_ reason: String) async -> Bool {
        let context = LAContext()
        var error: NSError?
        guard context.canEvaluatePolicy(.deviceOwnerAuthentication, error: &error) else {
            lastError = error?.localizedDescription ?? "Touch ID or password is unavailable."
            return false
        }
        do {
            return try await context.evaluatePolicy(
                .deviceOwnerAuthentication,
                localizedReason: reason
            )
        } catch {
            lastError = error.localizedDescription
            return false
        }
    }

    private func pixelated(_ image: CGImage) -> CGImage? {
        let size = 64
        let byteCount = size * size * 4
        var pixels = [UInt8](repeating: 0, count: byteCount)
        let colorSpace = CGColorSpaceCreateDeviceRGB()
        return pixels.withUnsafeMutableBytes { raw in
            guard let base = raw.baseAddress?.assumingMemoryBound(to: UInt8.self),
                  let context = CGContext(
                      data: base,
                      width: size,
                      height: size,
                      bitsPerComponent: 8,
                      bytesPerRow: size * 4,
                      space: colorSpace,
                      bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue
                  )
            else { return nil }
            context.interpolationQuality = .none
            context.draw(image, in: CGRect(x: 0, y: 0, width: size, height: size))
            for index in stride(from: 0, to: byteCount, by: 4) {
                let luminance = (Int(base[index]) + Int(base[index + 1]) + Int(base[index + 2])) / 3
                let on = luminance > 70
                base[index] = on ? 255 : 0
                base[index + 1] = 0
                base[index + 2] = 0
                base[index + 3] = 255
            }
            return context.makeImage()
        }
    }

    private func loadEmbedding() -> [Float]? {
        let query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: keychainService,
            kSecAttrAccount as String: keychainAccount,
            kSecReturnData as String: true,
            kSecMatchLimit as String: kSecMatchLimitOne,
        ]
        var result: CFTypeRef?
        guard SecItemCopyMatching(query as CFDictionary, &result) == errSecSuccess,
              let data = result as? Data
        else { return nil }
        return data.withUnsafeBytes { raw in
            Array(raw.bindMemory(to: Float.self))
        }
    }

    private func saveEmbedding(_ values: [Float]) -> Bool {
        let data = values.withUnsafeBytes { Data($0) }
        let deleteQuery: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: keychainService,
            kSecAttrAccount as String: keychainAccount,
        ]
        SecItemDelete(deleteQuery as CFDictionary)
        let addQuery: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: keychainService,
            kSecAttrAccount as String: keychainAccount,
            kSecValueData as String: data,
            kSecAttrAccessible as String: kSecAttrAccessibleAfterFirstUnlock,
        ]
        return SecItemAdd(addQuery as CFDictionary, nil) == errSecSuccess
    }
}
