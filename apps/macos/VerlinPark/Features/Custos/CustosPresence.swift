import AppKit
import AVFoundation
import CoreImage
import LocalAuthentication
import LocalAuthenticationEmbeddedUI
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
        session.sessionPreset = .high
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
    private var spaceObserver: NSObjectProtocol?

    func show(
        image: CGImage?,
        at date: Date,
        context: LAContext?,
        onUnlock: @escaping () -> Void
    ) {
        hide()
        let screens = NSScreen.screens.isEmpty
            ? [NSScreen.main].compactMap(\.self)
            : NSScreen.screens
        for screen in screens {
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
            window.contentView = PresenceLockOverlayView(
                image: image,
                lockDate: date,
                context: context,
                onUnlock: onUnlock
            )
            window.orderFrontRegardless()
            windows.append(window)
        }
        NSApp.activate(ignoringOtherApps: true)
        windows.first?.makeKey()
        // A window joined to all spaces still has to be re-asserted when the
        // active space changes (Mission Control / full-screen apps), otherwise
        // the new space can reveal the app underneath.
        spaceObserver = NSWorkspace.shared.notificationCenter.addObserver(
            forName: NSWorkspace.activeSpaceDidChangeNotification,
            object: nil,
            queue: .main
        ) { [weak self] _ in
            Task { @MainActor in self?.reassert() }
        }
    }

    func reassert() {
        for window in windows {
            window.orderFrontRegardless()
        }
        windows.first?.makeKey()
    }

    func hide() {
        if let spaceObserver {
            NSWorkspace.shared.notificationCenter.removeObserver(spaceObserver)
            self.spaceObserver = nil
        }
        for window in windows {
            window.close()
        }
        windows.removeAll()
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

/// Fully AppKit lock surface. Keeping the overlay out of the SwiftUI graph
/// avoids re-entrancy with the app's live view graph while the screen is
/// covered. The chrome is drawn with Core Graphics; only labels, one image,
/// and one button are subviews.
private final class PresenceLockOverlayView: NSView {
    private let onUnlock: () -> Void

    init(
        image: CGImage?,
        lockDate: Date,
        context: LAContext?,
        onUnlock: @escaping () -> Void
    ) {
        self.onUnlock = onUnlock
        super.init(frame: .zero)
        wantsLayer = true
        layer?.backgroundColor = NSColor.black.cgColor
        setAccessibilityRole(.group)
        setAccessibilityLabel("CUSTOS Presence locked. Unauthorized access.")
        build(image: image, lockDate: lockDate, context: context)
    }

    @available(*, unavailable)
    required init?(coder _: NSCoder) {
        nil
    }

    override var isOpaque: Bool {
        true
    }

    private lazy var accent: NSColor = .init(srgbRed: 1.0, green: 0.23, blue: 0.19, alpha: 1.0)

    private func build(image: CGImage?, lockDate: Date, context: LAContext?) {
        let stack = NSStackView()
        stack.orientation = .vertical
        stack.alignment = .centerX
        stack.spacing = 13
        stack.translatesAutoresizingMaskIntoConstraints = false
        addSubview(stack)

        stack.addArrangedSubview(Self.label(
            "CUSTOS // PRESENCE LOCKDOWN",
            size: 12,
            weight: .heavy,
            color: accent.withAlphaComponent(0.8),
            kern: 4
        ))
        stack.addArrangedSubview(Self.label(
            "UNAUTHORIZED",
            size: 58,
            weight: .black,
            color: accent,
            kern: 4
        ))
        stack.addArrangedSubview(Self.label(
            "未授权访问 · BIOMETRIC HOLD REQUIRED",
            size: 18,
            weight: .semibold,
            color: accent.withAlphaComponent(0.92),
            kern: 1
        ))

        if let image {
            let imageView = NSImageView()
            imageView.image = NSImage(cgImage: image, size: NSSize(width: 200, height: 200))
            imageView.imageScaling = .scaleAxesIndependently
            imageView.wantsLayer = true
            imageView.layer?.magnificationFilter = .nearest
            imageView.layer?.borderColor = accent.cgColor
            imageView.layer?.borderWidth = 2
            imageView.translatesAutoresizingMaskIntoConstraints = false
            NSLayoutConstraint.activate([
                imageView.widthAnchor.constraint(equalToConstant: 200),
                imageView.heightAnchor.constraint(equalToConstant: 200),
            ])
            stack.addArrangedSubview(imageView)
            stack.addArrangedSubview(Self.label(
                "INCIDENT CAPTURE // MEMORY-ONLY // DELETED ON RELEASE",
                size: 9,
                weight: .medium,
                color: accent.withAlphaComponent(0.7),
                kern: 1
            ))
        }

        stack.addArrangedSubview(Self.label(
            "LOCKED  " + lockDate.formatted(date: .abbreviated, time: .standard),
            size: 13,
            weight: .medium,
            color: accent.withAlphaComponent(0.85),
            kern: 0
        ))
        stack.addArrangedSubview(Self.label(
            "CAMERA ACTIVE · LOCAL ONLY · NO NETWORK · NO UPLOAD",
            size: 10,
            weight: .medium,
            color: accent.withAlphaComponent(0.6),
            kern: 1
        ))

        if let context {
            let biometric = LAAuthenticationView(context: context, controlSize: .large)
            biometric.translatesAutoresizingMaskIntoConstraints = false
            NSLayoutConstraint.activate([
                biometric.widthAnchor.constraint(equalToConstant: 64),
                biometric.heightAnchor.constraint(equalToConstant: 64),
            ])
            stack.addArrangedSubview(biometric)
        }

        stack.addArrangedSubview(Self.label(
            "TOUCH ID TO RELEASE",
            size: 12,
            weight: .bold,
            color: accent.withAlphaComponent(0.92),
            kern: 2
        ))

        stack.addArrangedSubview(Self.label(
            "CUSTOS PRESENCE // PRIVACY GUARD, NOT A HARD LOCK",
            size: 9,
            weight: .medium,
            color: accent.withAlphaComponent(0.5),
            kern: 1
        ))

        NSLayoutConstraint.activate([
            stack.centerXAnchor.constraint(equalTo: centerXAnchor),
            stack.centerYAnchor.constraint(equalTo: centerYAnchor),
            stack.leadingAnchor.constraint(greaterThanOrEqualTo: leadingAnchor, constant: 60),
            stack.trailingAnchor.constraint(lessThanOrEqualTo: trailingAnchor, constant: -60),
        ])
    }

    override func draw(_ dirtyRect: NSRect) {
        super.draw(dirtyRect)
        guard let ctx = NSGraphicsContext.current?.cgContext else { return }
        let b = bounds
        let inset: CGFloat = 22

        ctx.saveGState()

        // Faint grid.
        ctx.setStrokeColor(accent.withAlphaComponent(0.06).cgColor)
        ctx.setLineWidth(0.5)
        let step: CGFloat = 32
        var gx: CGFloat = 0
        while gx <= b.width {
            ctx.move(to: CGPoint(x: gx, y: 0))
            ctx.addLine(to: CGPoint(x: gx, y: b.height))
            gx += step
        }
        var gy: CGFloat = 0
        while gy <= b.height {
            ctx.move(to: CGPoint(x: 0, y: gy))
            ctx.addLine(to: CGPoint(x: b.width, y: gy))
            gy += step
        }
        ctx.strokePath()

        // Outer frame.
        ctx.setStrokeColor(accent.withAlphaComponent(0.9).cgColor)
        ctx.setLineWidth(2)
        ctx.stroke(b.insetBy(dx: inset, dy: inset))

        // Corner brackets.
        let len: CGFloat = 52
        ctx.setStrokeColor(accent.cgColor)
        ctx.setLineWidth(5)
        let inner = b.insetBy(dx: inset, dy: inset)
        let corners = [
            (
                CGPoint(x: inner.minX, y: inner.minY),
                CGPoint(x: inner.minX + len, y: inner.minY),
                CGPoint(x: inner.minX, y: inner.minY + len)
            ),
            (
                CGPoint(x: inner.maxX, y: inner.minY),
                CGPoint(x: inner.maxX - len, y: inner.minY),
                CGPoint(x: inner.maxX, y: inner.minY + len)
            ),
            (
                CGPoint(x: inner.minX, y: inner.maxY),
                CGPoint(x: inner.minX + len, y: inner.maxY),
                CGPoint(x: inner.minX, y: inner.maxY - len)
            ),
            (
                CGPoint(x: inner.maxX, y: inner.maxY),
                CGPoint(x: inner.maxX - len, y: inner.maxY),
                CGPoint(x: inner.maxX, y: inner.maxY - len)
            ),
        ]
        for (corner, horizontal, vertical) in corners {
            ctx.move(to: corner)
            ctx.addLine(to: horizontal)
            ctx.move(to: corner)
            ctx.addLine(to: vertical)
        }
        ctx.strokePath()

        // Hazard bands.
        drawHazard(ctx, rect: CGRect(x: inner.minX, y: inner.maxY - 8, width: inner.width, height: 8))
        drawHazard(ctx, rect: CGRect(x: inner.minX, y: inner.minY, width: inner.width, height: 8))

        // Scanlines.
        ctx.setStrokeColor(NSColor.white.withAlphaComponent(0.025).cgColor)
        ctx.setLineWidth(1)
        var sy: CGFloat = 0
        while sy < b.height {
            ctx.move(to: CGPoint(x: 0, y: sy))
            ctx.addLine(to: CGPoint(x: b.width, y: sy))
            sy += 3
        }
        ctx.strokePath()

        ctx.restoreGState()
    }

    private func drawHazard(_ ctx: CGContext, rect: CGRect) {
        ctx.saveGState()
        ctx.clip(to: rect)
        ctx.setStrokeColor(accent.withAlphaComponent(0.55).cgColor)
        ctx.setLineWidth(3)
        var x: CGFloat = rect.minX - rect.height
        while x < rect.maxX {
            ctx.move(to: CGPoint(x: x, y: rect.minY))
            ctx.addLine(to: CGPoint(x: x + rect.height, y: rect.maxY))
            x += 14
        }
        ctx.strokePath()
        ctx.restoreGState()
    }

    override func mouseDown(with event: NSEvent) {
        // Any click re-arms the embedded Touch ID prompt (retry after a cancel).
        onUnlock()
        super.mouseDown(with: event)
    }

    override func acceptsFirstMouse(for _: NSEvent?) -> Bool {
        true
    }

    private static func label(
        _ text: String,
        size: CGFloat,
        weight: NSFont.Weight,
        color: NSColor,
        kern: CGFloat
    ) -> NSTextField {
        let field = NSTextField(labelWithString: text)
        field.alignment = .center
        field.textColor = color
        field.font = .monospacedSystemFont(ofSize: size, weight: weight)
        if kern != 0 {
            field.attributedStringValue = NSAttributedString(
                string: text,
                attributes: [
                    .font: NSFont.monospacedSystemFont(ofSize: size, weight: weight),
                    .foregroundColor: color,
                    .kern: kern,
                ]
            )
        }
        return field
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
    @ObservationIgnored private let inputShield = PresenceInputShield()
    @ObservationIgnored private var unlockContext: LAContext?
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

    var inputShieldActive: Bool {
        inputShield.active
    }

    var accessibilityTrusted: Bool {
        PresenceInputShield.hasAccessibility
    }

    func grantAccessibility() {
        PresenceInputShield.requestAccessibility()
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
        inputShield.stop()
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
        inputShield.stop()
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
        await attemptUnlock()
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
        let context = makeUnlockContext()
        unlockContext = context
        lock.show(image: lockImage, at: lockDate ?? Date(), context: context) { [weak self] in
            Task { @MainActor in await self?.attemptUnlock() }
        }
        inputShield.start()
        Task { @MainActor [weak self] in
            try? await Task.sleep(for: .milliseconds(200))
            await self?.attemptUnlock()
        }
    }

    private func makeUnlockContext() -> LAContext {
        let context = LAContext()
        context.localizedFallbackTitle = ""
        context.localizedCancelTitle = "Cancel"
        return context
    }

    /// Arms the embedded biometric view. The Touch ID icon lives in our own
    /// overlay, so a successful match does not raise the system alert sheet.
    func attemptUnlock() async {
        guard state == .locked else { return }
        guard let context = unlockContext,
              context.canEvaluatePolicy(.deviceOwnerAuthenticationWithBiometrics, error: nil)
        else {
            await unlockViaDialog()
            return
        }
        do {
            try await context.evaluatePolicy(
                .deviceOwnerAuthenticationWithBiometrics,
                localizedReason: "unlock CUSTOS Presence"
            )
            completeUnlock()
        } catch let error as LAError {
            switch error.code {
            case .userCancel, .appCancel, .systemCancel, .notInteractive:
                statusLine = "Locked. Touch ID to release."
            default:
                lastError = error.localizedDescription
            }
        } catch {
            lastError = error.localizedDescription
        }
    }

    private func unlockViaDialog() async {
        guard await authenticate("Unlock CUSTOS Presence") else { return }
        completeUnlock()
    }

    private func completeUnlock() {
        inputShield.stop()
        lock.hide()
        lockImage = nil
        lockDate = nil
        unknownSince = nil
        unlockContext = nil
        state = .active
        statusLine = "Unlocked. Watching for unauthorized faces."
        publishState()
        startHeartbeat()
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
        context.localizedFallbackTitle = ""
        context.localizedCancelTitle = "Cancel"
        var error: NSError?
        let biometricsAvailable = context.canEvaluatePolicy(
            .deviceOwnerAuthenticationWithBiometrics,
            error: &error
        )
        let policy: LAPolicy = biometricsAvailable
            ? .deviceOwnerAuthenticationWithBiometrics
            : .deviceOwnerAuthentication
        guard context.canEvaluatePolicy(policy, error: &error) else {
            lastError = error?.localizedDescription ?? "Touch ID or password is unavailable."
            return false
        }
        do {
            return try await context.evaluatePolicy(policy, localizedReason: reason)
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
