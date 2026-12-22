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

struct PresenceFace: @unchecked Sendable {
    let boundingBox: CGRect
    let embedding: [Float]
    let area: CGFloat
    let image: CGImage?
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
    private let faceRequest = VNDetectFaceLandmarksRequest()
    private let callbackLock = NSLock()
    private let frameLock = NSLock()
    private var configured = false
    private var captureDevice: AVCaptureDevice?
    private var frameIndex = 0
    private var running = false
    private var lastFrameTimestamp: Date?
    private var observerTokens: [NSObjectProtocol] = []
    private var onFrame: (@Sendable (PresenceFrame) -> Void)?
    private var onError: (@Sendable (String) -> Void)?

    static var authorizationStatus: AVAuthorizationStatus {
        AVCaptureDevice.authorizationStatus(for: .video)
    }

    var modelAvailable: Bool {
        CustosFaceEmbedder.shared.isAvailable
    }

    /// Timestamp of the newest sample buffer delivered by the capture session.
    /// Read from the main actor for the frame watchdog; written on the camera
    /// queue under a lock.
    var lastFrameDate: Date? {
        frameLock.lock()
        defer { frameLock.unlock() }
        return lastFrameTimestamp
    }

    /// Callbacks are installed once before the session starts. Guarding the
    /// storage avoids a data race between the main actor and camera queue.
    func setCallbacks(
        onFrame: @escaping @Sendable (PresenceFrame) -> Void,
        onError: @escaping @Sendable (String) -> Void
    ) {
        callbackLock.lock()
        self.onFrame = onFrame
        self.onError = onError
        callbackLock.unlock()
    }

    private func emitFrame(_ frame: PresenceFrame) {
        callbackLock.lock()
        let handler = onFrame
        callbackLock.unlock()
        handler?(frame)
    }

    private func emitError(_ message: String) {
        callbackLock.lock()
        let handler = onError
        callbackLock.unlock()
        handler?(message)
    }

    func start() async -> Bool {
        let granted = await AVCaptureDevice.requestAccess(for: .video)
        guard granted else {
            emitError(
                "Camera permission was denied. Enable it in System Settings → Privacy & Security → Camera."
            )
            return false
        }
        var failure: String?
        queue.sync {
            do {
                try configureIfNeeded()
                frameLock.lock()
                lastFrameTimestamp = nil
                frameLock.unlock()
                running = true
                if !session.isRunning {
                    session.startRunning()
                }
                if !session.isRunning {
                    running = false
                    failure = "Camera unavailable: the capture session did not start."
                }
            } catch {
                running = false
                failure = "Camera unavailable: \(error.localizedDescription)"
            }
        }
        if let failure {
            emitError(failure)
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
            frameLock.lock()
            lastFrameTimestamp = nil
            frameLock.unlock()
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
        captureDevice = device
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
        installObservers()
    }

    /// Interruption, runtime errors, and device disconnects previously stopped
    /// frame delivery silently while the UI stayed ACTIVE and the state file
    /// kept advertising `locked: false`. Report all three so the model fails
    /// closed and publishes a non-active, locked state.
    private func installObservers() {
        guard observerTokens.isEmpty else { return }
        let center = NotificationCenter.default
        let events: [(Notification.Name, AnyObject?, String)] = [
            (
                AVCaptureSession.wasInterruptedNotification,
                session,
                "Camera interrupted (another app may be using it, or the system put it to sleep)."
            ),
            (
                AVCaptureSession.runtimeErrorNotification,
                session,
                "Camera runtime error."
            ),
            (
                AVCaptureDevice.wasDisconnectedNotification,
                captureDevice,
                "Camera device was disconnected."
            ),
        ]
        for (name, object, message) in events {
            let token = center.addObserver(
                forName: name,
                object: object,
                queue: nil
            ) { [weak self] notification in
                guard let self else { return }
                let detail: String = if let error = notification
                    .userInfo?[AVCaptureSessionErrorKey] as? NSError,
                    !error.localizedDescription.isEmpty
                {
                    "\(message) \(error.localizedDescription)"
                } else {
                    message
                }
                queue.async {
                    guard self.running else { return }
                    self.emitError(detail)
                }
            }
            observerTokens.append(token)
        }
        let ended = center.addObserver(
            forName: AVCaptureSession.interruptionEndedNotification,
            object: session,
            queue: nil
        ) { [weak self] _ in
            guard let self else { return }
            queue.async {
                guard self.running else { return }
                if !self.session.isRunning {
                    self.session.startRunning()
                }
                if !self.session.isRunning {
                    self.emitError(
                        "Camera interruption ended, but the capture session could not recover. Disable and enable Presence to retry."
                    )
                }
            }
        }
        observerTokens.append(ended)
    }

    deinit {
        for token in observerTokens {
            NotificationCenter.default.removeObserver(token)
        }
    }

    func captureOutput(
        _: AVCaptureOutput,
        didOutput sampleBuffer: CMSampleBuffer,
        from _: AVCaptureConnection
    ) {
        guard running, let pixelBuffer = CMSampleBufferGetImageBuffer(sampleBuffer) else { return }
        let now = Date()
        frameLock.lock()
        lastFrameTimestamp = now
        frameLock.unlock()
        frameIndex += 1
        if frameIndex % 3 != 0 {
            return
        }
        analyze(pixelBuffer, capturedAt: now)
    }

    private func analyze(_ pixelBuffer: CVPixelBuffer, capturedAt: Date) {
        guard CustosFaceEmbedder.shared.isAvailable else {
            emitFrame(PresenceFrame(faces: [], largestFace: nil, capturedAt: capturedAt))
            return
        }
        let handler = VNImageRequestHandler(cvPixelBuffer: pixelBuffer, orientation: .up, options: [:])
        do {
            try handler.perform([faceRequest])
        } catch {
            emitError("Face detection failed: \(error.localizedDescription)")
            return
        }
        let observations = (faceRequest.results ?? []).sorted {
            $0.boundingBox.width * $0.boundingBox.height > $1.boundingBox.width * $1.boundingBox.height
        }
        guard !observations.isEmpty else {
            emitFrame(PresenceFrame(faces: [], largestFace: nil, capturedAt: capturedAt))
            return
        }
        let ciImage = CIImage(cvPixelBuffer: pixelBuffer)
        var faces: [PresenceFace] = []
        var largestFace: CGImage?
        for observation in observations.prefix(4) {
            let box = observation.boundingBox
            let area = box.width * box.height
            guard box.width * ciImage.extent.width >= 60, let aligned = Self.alignedFace(
                ciImage: ciImage,
                observation: observation,
                context: context
            ) else { continue }
            if largestFace == nil {
                largestFace = aligned
            }
            guard let embedding = CustosFaceEmbedder.shared.embed(alignedFace: aligned) else { continue }
            faces.append(PresenceFace(boundingBox: box, embedding: embedding, area: area, image: aligned))
        }
        emitFrame(PresenceFrame(faces: faces, largestFace: largestFace, capturedAt: capturedAt))
    }

    private static func alignedFace(
        ciImage: CIImage,
        observation: VNFaceObservation,
        context: CIContext
    ) -> CGImage? {
        let size = ciImage.extent.size
        guard size.width > 0, size.height > 0 else { return nil }
        let box = observation.boundingBox
        var rect = CGRect(
            x: box.minX * size.width,
            y: box.minY * size.height,
            width: box.width * size.width,
            height: box.height * size.height
        )
        let padding: CGFloat = 0.2
        rect = rect.insetBy(dx: -rect.width * padding, dy: -rect.height * padding)
        guard rect.width > 8, rect.height > 8 else { return nil }
        let side = max(rect.width, rect.height)
        let center = CGPoint(x: rect.midX, y: rect.midY)
        let square = CGRect(x: center.x - side / 2, y: center.y - side / 2, width: side, height: side)
        let rolled = CGFloat(observation.roll?.doubleValue ?? 0)
        let half = CGPoint(x: square.width / 2, y: square.height / 2)
        let outputSide = CGFloat(CustosFaceEmbedder.inputSize)
        let scale = outputSide / max(square.width, square.height)
        var image = ciImage.transformed(by: CGAffineTransform(translationX: -square.minX, y: -square.minY))
        image = image
            .transformed(by: CGAffineTransform(translationX: -half.x, y: -half.y))
            .transformed(by: CGAffineTransform(rotationAngle: -rolled))
            .transformed(by: CGAffineTransform(translationX: half.x, y: half.y))
        image = image.transformed(by: CGAffineTransform(scaleX: scale, y: scale))
        let output = CGRect(x: 0, y: 0, width: outputSide, height: outputSide)
        return context.createCGImage(image, from: output)
    }
}

// MARK: - Lock surface

@MainActor
private final class PresenceLockController {
    private var windows: [NSWindow] = []
    private var spaceObserver: NSObjectProtocol?

    func show(
        images: [CGImage],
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
                images: images,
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
        images: [CGImage],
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
        build(images: images, lockDate: lockDate, context: context)
    }

    @available(*, unavailable)
    required init?(coder _: NSCoder) {
        nil
    }

    override var isOpaque: Bool {
        true
    }

    private lazy var accent: NSColor = .init(srgbRed: 1.0, green: 0.23, blue: 0.19, alpha: 1.0)

    private func build(images: [CGImage], lockDate: Date, context: LAContext?) {
        let panel = NSStackView()
        panel.orientation = .vertical
        panel.alignment = .leading
        panel.spacing = 8
        panel.translatesAutoresizingMaskIntoConstraints = false
        addSubview(panel)

        let markStack = NSStackView()
        markStack.orientation = .vertical
        markStack.alignment = .leading
        markStack.spacing = 0
        for row in CustosASCII.wordmark {
            markStack.addArrangedSubview(Self.label(
                row,
                size: 11,
                weight: .bold,
                color: accent,
                kern: 0,
                align: .left
            ))
        }
        panel.addArrangedSubview(markStack)

        panel.addArrangedSubview(Self.label(
            "// PRESENCE LOCKDOWN :: UNAUTHORIZED SUBJECT",
            size: 10,
            weight: .heavy,
            color: accent.withAlphaComponent(0.85),
            kern: 1.5,
            align: .left
        ))
        panel.addArrangedSubview(Self.dashedRule(color: accent))

        panel.addArrangedSubview(Self.label(
            "UNAUTHORIZED",
            size: 34,
            weight: .black,
            color: accent,
            kern: 5,
            align: .left
        ))
        panel.addArrangedSubview(Self.label(
            "未授权访问",
            size: 15,
            weight: .semibold,
            color: accent.withAlphaComponent(0.95),
            kern: 3,
            align: .left
        ))

        panel.addArrangedSubview(Self.telemetryRow("SUBJECT", "UNKNOWN / UNAUTHORIZED", accent: accent))
        panel.addArrangedSubview(Self.telemetryRow("STATUS", "LOCKED", accent: accent))
        panel.addArrangedSubview(Self.telemetryRow(
            "LOCKED AT",
            lockDate.formatted(date: .abbreviated, time: .standard),
            accent: accent
        ))
        panel.addArrangedSubview(Self.telemetryRow("CAMERA", "LIVE / LOCAL / NO UPLOAD", accent: accent))
        panel.addArrangedSubview(Self.telemetryRow("AUTH", "TOUCH ID ONLY / NO FACE UNLOCK", accent: accent))

        if !images.isEmpty {
            panel.addArrangedSubview(Self.dashedRule(color: accent))
            panel.addArrangedSubview(Self.label(
                "TARGET // INCIDENT CAPTURE // \(images.count) UNAUTHORIZED",
                size: 8.5,
                weight: .bold,
                color: accent.withAlphaComponent(0.8),
                kern: 1.5,
                align: .left
            ))
            let row = NSStackView()
            row.orientation = .horizontal
            row.alignment = .top
            row.spacing = 10
            for (index, image) in images.enumerated() {
                let cell = NSStackView()
                cell.orientation = .vertical
                cell.alignment = .leading
                cell.spacing = 3
                cell.addArrangedSubview(Self.label(
                    String(format: "SUBJECT %02d", index + 1),
                    size: 8,
                    weight: .bold,
                    color: accent.withAlphaComponent(0.75),
                    kern: 1,
                    align: .left
                ))
                let imageView = NSImageView()
                imageView.image = NSImage(cgImage: image, size: NSSize(width: 148, height: 148))
                imageView.imageScaling = .scaleAxesIndependently
                imageView.wantsLayer = true
                imageView.layer?.magnificationFilter = .nearest
                imageView.layer?.borderColor = accent.cgColor
                imageView.layer?.borderWidth = 1
                imageView.translatesAutoresizingMaskIntoConstraints = false
                NSLayoutConstraint.activate([
                    imageView.widthAnchor.constraint(equalToConstant: 148),
                    imageView.heightAnchor.constraint(equalToConstant: 148),
                ])
                cell.addArrangedSubview(imageView)
                row.addArrangedSubview(cell)
            }
            panel.addArrangedSubview(row)
            panel.addArrangedSubview(Self.label(
                "MEMORY-ONLY // DELETED ON RELEASE",
                size: 8,
                weight: .medium,
                color: accent.withAlphaComponent(0.6),
                kern: 1,
                align: .left
            ))
        }

        panel.addArrangedSubview(Self.dashedRule(color: accent))

        if let context {
            let biometric = LAAuthenticationView(context: context, controlSize: .regular)
            biometric.translatesAutoresizingMaskIntoConstraints = false
            NSLayoutConstraint.activate([
                biometric.widthAnchor.constraint(equalToConstant: 52),
                biometric.heightAnchor.constraint(equalToConstant: 52),
            ])
            panel.addArrangedSubview(biometric)
        }
        panel.addArrangedSubview(Self.label(
            "TOUCH ID TO RELEASE",
            size: 11,
            weight: .heavy,
            color: accent,
            kern: 3,
            align: .left
        ))

        panel.addArrangedSubview(Self.label(
            "CUSTOS PRESENCE // PRIVACY GUARD // NOT A HARD LOCK",
            size: 8,
            weight: .medium,
            color: accent.withAlphaComponent(0.45),
            kern: 1,
            align: .left
        ))

        NSLayoutConstraint.activate([
            panel.centerYAnchor.constraint(equalTo: centerYAnchor),
            panel.centerXAnchor.constraint(equalTo: centerXAnchor),
            panel.widthAnchor.constraint(lessThanOrEqualToConstant: 680),
            panel.leadingAnchor.constraint(greaterThanOrEqualTo: leadingAnchor, constant: 70),
            panel.trailingAnchor.constraint(lessThanOrEqualTo: trailingAnchor, constant: -70),
        ])
    }

    private static func dashedRule(color: NSColor) -> NSView {
        let line = NSView()
        line.wantsLayer = true
        line.layer?.backgroundColor = color.withAlphaComponent(0.35).cgColor
        line.translatesAutoresizingMaskIntoConstraints = false
        line.heightAnchor.constraint(equalToConstant: 1).isActive = true
        line.widthAnchor.constraint(equalToConstant: 430).isActive = true
        return line
    }

    private static func telemetryRow(_ key: String, _ value: String, accent: NSColor) -> NSView {
        let row = NSStackView()
        row.orientation = .horizontal
        row.alignment = .firstBaseline
        row.spacing = 12
        let keyLabel = label(
            key,
            size: 10,
            weight: .medium,
            color: accent.withAlphaComponent(0.55),
            kern: 1.5,
            align: .left
        )
        keyLabel.translatesAutoresizingMaskIntoConstraints = false
        keyLabel.widthAnchor.constraint(equalToConstant: 96).isActive = true
        let valueLabel = label(
            value,
            size: 10.5,
            weight: .semibold,
            color: accent.withAlphaComponent(0.95),
            kern: 0.5,
            align: .left
        )
        row.addArrangedSubview(keyLabel)
        row.addArrangedSubview(valueLabel)
        return row
    }

    override func draw(_ dirtyRect: NSRect) {
        super.draw(dirtyRect)
        guard let ctx = NSGraphicsContext.current?.cgContext else { return }
        let b = bounds
        let inset: CGFloat = 22

        ctx.saveGState()

        ctx.setStrokeColor(accent.withAlphaComponent(0.05).cgColor)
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

        ctx.setStrokeColor(accent.withAlphaComponent(0.9).cgColor)
        ctx.setLineWidth(1.5)
        ctx.stroke(b.insetBy(dx: inset, dy: inset))

        let len: CGFloat = 46
        ctx.setStrokeColor(accent.cgColor)
        ctx.setLineWidth(4)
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

        drawHazard(ctx, rect: CGRect(x: inner.minX, y: inner.maxY - 6, width: inner.width, height: 6))
        drawHazard(ctx, rect: CGRect(x: inner.minX, y: inner.minY, width: inner.width, height: 6))

        ctx.setStrokeColor(NSColor.white.withAlphaComponent(0.02).cgColor)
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
        ctx.setStrokeColor(accent.withAlphaComponent(0.5).cgColor)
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
        // An arbitrary click must not start an authentication request.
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
        kern: CGFloat,
        align: NSTextAlignment
    ) -> NSTextField {
        let field = NSTextField(labelWithString: text)
        field.alignment = align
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

    /// Highest cosine similarity between one live face and any authorized face.
    /// An empty enrollment returns 0, which is below any positive threshold, so
    /// callers must treat "no enrollment" as its own branch.
    static func bestMatch(_ embedding: [Float], among enrolled: [[Float]]) -> Float {
        var best: Float = 0
        for candidate in enrolled where !candidate.isEmpty {
            best = max(best, cosine(embedding, candidate))
        }
        return best
    }

    /// Decodes the legacy single-owner embedding format (raw little-endian
    /// `Float` bytes). Rejects payloads that are not an exact multiple of the
    /// Float size instead of rebinding arbitrary bytes.
    static func decodeLegacyEmbedding(_ data: Data) -> [Float]? {
        let stride = MemoryLayout<Float>.size
        guard data.count >= stride, data.count % stride == 0 else { return nil }
        let count = data.count / stride
        var values = [Float](repeating: 0, count: count)
        _ = values.withUnsafeMutableBytes { raw in
            data.copyBytes(to: raw)
        }
        return values.isEmpty ? nil : values
    }
}

enum PresenceEnrollmentDecision: Equatable {
    case accept([Float])
    case noFace
    case multipleFaces(Int)
    case noEmbedding
}

extension PresenceMath {
    /// Enrollment accepts exactly one detected face per frame. A bystander or
    /// poster in the frame rejects the frame and clears the collected samples
    /// instead of being averaged into the owner's embedding.
    static func enrollmentDecision(for faces: [PresenceFace]) -> PresenceEnrollmentDecision {
        if faces.isEmpty {
            return .noFace
        }
        guard faces.count == 1 else { return .multipleFaces(faces.count) }
        let embedding = faces[0].embedding
        return embedding.isEmpty ? .noEmbedding : .accept(embedding)
    }
}

// MARK: - Face persistence

protocol PresenceFaceStoring: AnyObject {
    func loadAuthorizedFaces(maxFaces: Int) -> [[Float]]
    func saveAuthorizedFaces(_ faces: [[Float]]) -> Bool
    func deleteAuthorizedFaces() -> Bool
}

/// Keychain-backed enrollment store. Replacing the enrolled faces uses an
/// atomic `SecItemUpdate` (falling back to `SecItemAdd` when no item exists),
/// so a failed write can never delete the previous enrollment first.
final class KeychainPresenceFaceStore: PresenceFaceStoring {
    let service = "com.verlintas.VerlinPark.CustosPresence"
    /// Legacy single-owner account; read once for migration, never written again.
    let legacyOwnerAccount = "owner-embedding-v2"
    /// Current multi-face account: JSON-encoded `[[Float]]`.
    let authorizedFacesAccount = "authorized-faces-v1"

    func loadAuthorizedFaces(maxFaces: Int) -> [[Float]] {
        if let data = keychainData(account: authorizedFacesAccount),
           let decoded = try? JSONDecoder().decode([[Float]].self, from: data)
        {
            return Array(decoded.filter { !$0.isEmpty }.prefix(maxFaces))
        }
        guard let legacy = loadLegacyOwnerEmbedding(), !legacy.isEmpty else { return [] }
        let migrated = [legacy]
        // Best effort: if the migration write fails the in-memory owner still
        // protects this run and the legacy item remains readable next launch.
        _ = saveAuthorizedFaces(migrated)
        return migrated
    }

    func saveAuthorizedFaces(_ faces: [[Float]]) -> Bool {
        guard let data = try? JSONEncoder().encode(faces) else { return false }
        let query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: authorizedFacesAccount,
        ]
        let attributes: [String: Any] = [
            kSecValueData as String: data,
            kSecAttrAccessible as String: kSecAttrAccessibleAfterFirstUnlock,
        ]
        let updateStatus = SecItemUpdate(query as CFDictionary, attributes as CFDictionary)
        if updateStatus == errSecSuccess {
            return true
        }
        guard updateStatus == errSecItemNotFound else { return false }
        var addQuery = query
        addQuery[kSecValueData as String] = data
        addQuery[kSecAttrAccessible as String] = kSecAttrAccessibleAfterFirstUnlock
        return SecItemAdd(addQuery as CFDictionary, nil) == errSecSuccess
    }

    /// Deletes both the current and the legacy account. `errSecItemNotFound` is
    /// treated as success so a cleared store stays clear.
    func deleteAuthorizedFaces() -> Bool {
        let current = deleteKeychainItem(account: authorizedFacesAccount)
        let legacy = deleteKeychainItem(account: legacyOwnerAccount)
        return current && legacy
    }

    private func deleteKeychainItem(account: String) -> Bool {
        let query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: account,
        ]
        let status = SecItemDelete(query as CFDictionary)
        return status == errSecSuccess || status == errSecItemNotFound
    }

    private func keychainData(account: String) -> Data? {
        let query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: account,
            kSecReturnData as String: true,
            kSecMatchLimit as String: kSecMatchLimitOne,
        ]
        var result: CFTypeRef?
        guard SecItemCopyMatching(query as CFDictionary, &result) == errSecSuccess,
              let data = result as? Data
        else { return nil }
        return data
    }

    private func loadLegacyOwnerEmbedding() -> [Float]? {
        guard let data = keychainData(account: legacyOwnerAccount) else { return nil }
        return PresenceMath.decodeLegacyEmbedding(data)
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
    private(set) var authorizedFaceCount = 0
    private(set) var isEnrolling = false
    private(set) var lastError: String?
    private(set) var stateWriteError: String?
    private(set) var liveFaceCount = 0
    private(set) var liveUnknownCount = 0
    private(set) var liveClosestMatch: Float = 0
    /// True when Presence could not watch the camera (start failure, camera
    /// interruption/runtime error, device disconnect, or frame stall). The
    /// published state fails closed (`locked: true`) while this is set.
    private(set) var failClosedActive = false
    /// Mirrors `PresenceInputShield.active` so SwiftUI observes changes.
    private(set) var inputShieldActive = false
    private(set) var inputShieldDegraded = false
    private(set) var cameraAuthorizationStatus: AVAuthorizationStatus = PresenceCamera.authorizationStatus
    private(set) var accessibilityPermissionGranted = PresenceInputShield.hasAccessibility

    @ObservationIgnored private let camera = PresenceCamera()
    @ObservationIgnored private let lock = PresenceLockController()
    @ObservationIgnored private let inputShield = PresenceInputShield()
    @ObservationIgnored private var unlockContext: LAContext?
    @ObservationIgnored private let faceStore: any PresenceFaceStoring
    @ObservationIgnored private var authorizedEmbeddings: [[Float]] = []
    @ObservationIgnored private var unknownSince: Date?
    @ObservationIgnored private var enrollSamples: [[Float]] = []
    @ObservationIgnored private var pauseTask: Task<Void, Never>?
    @ObservationIgnored private var enrollTask: Task<Void, Never>?
    @ObservationIgnored private var lockDate: Date?
    @ObservationIgnored private var lockImages: [CGImage] = []
    @ObservationIgnored private var generation: UInt64 = 0
    @ObservationIgnored private var heartbeatTask: Task<Void, Never>?
    @ObservationIgnored private var cameraWatchdogTask: Task<Void, Never>?
    @ObservationIgnored private var publishRetryTask: Task<Void, Never>?
    @ObservationIgnored private var frameTask: Task<Void, Never>?
    @ObservationIgnored private var errorTask: Task<Void, Never>?
    @ObservationIgnored private var frameContinuation: AsyncStream<PresenceFrame>.Continuation?
    @ObservationIgnored private var errorContinuation: AsyncStream<String>.Continuation?
    @ObservationIgnored private var activationObserver: NSObjectProtocol?
    @ObservationIgnored private var enabledAt: Date?
    @ObservationIgnored private var isEnabling = false
    @ObservationIgnored private var isAttemptingUnlock = false

    /// ArcFace-family cosine threshold for every authorized face. The real
    /// face-embedding model separates identities far better than a generic image
    /// descriptor: same person is usually ~0.5–0.9, a different person
    /// ~0.0–0.3. This value is a starting point and is calibrated locally from
    /// the MATCH diagnostic.
    private let ownerThreshold: Float = 0.38

    /// Upper bound on enrolled people. Each entry is one averaged 512-D
    /// embedding, so the Keychain item stays small.
    static let maxAuthorizedFaces = 10
    /// No sample buffer at all for this long after enabling is a stalled camera.
    static let cameraStartupGrace: TimeInterval = 8
    /// No sample buffer for this long while active is a stalled camera.
    static let cameraStallTimeout: TimeInterval = 3

    init(faceStore: (any PresenceFaceStoring)? = nil) {
        let store = faceStore ?? KeychainPresenceFaceStore()
        self.faceStore = store
        authorizedEmbeddings = store.loadAuthorizedFaces(maxFaces: Self.maxAuthorizedFaces)
        authorizedFaceCount = authorizedEmbeddings.count
        hasEnrollment = !authorizedEmbeddings.isEmpty

        // Coalesce frames/errors through newest-1 streams so a slow main actor
        // cannot accumulate an unbounded backlog of CGImages.
        let framePair = AsyncStream<PresenceFrame>.makeStream(
            bufferingPolicy: .bufferingNewest(1)
        )
        frameContinuation = framePair.continuation
        frameTask = Task { @MainActor [weak self] in
            for await frame in framePair.stream {
                guard let self else { break }
                handle(frame)
            }
        }
        let errorPair = AsyncStream<String>.makeStream(
            bufferingPolicy: .bufferingNewest(1)
        )
        errorContinuation = errorPair.continuation
        errorTask = Task { @MainActor [weak self] in
            for await message in errorPair.stream {
                guard let self else { break }
                handleCameraError(message)
            }
        }
        camera.setCallbacks(
            onFrame: { [continuation = framePair.continuation] frame in
                continuation.yield(frame)
            },
            onError: { [continuation = errorPair.continuation] message in
                continuation.yield(message)
            }
        )
        activationObserver = NotificationCenter.default.addObserver(
            forName: NSApplication.didBecomeActiveNotification,
            object: nil,
            queue: .main
        ) { [weak self] _ in
            Task { @MainActor in self?.refreshCameraAuthorization() }
        }
    }

    deinit {
        MainActor.assumeIsolated {
            teardown()
        }
    }

    private func teardown() {
        if let activationObserver {
            NotificationCenter.default.removeObserver(activationObserver)
        }
        pauseTask?.cancel()
        enrollTask?.cancel()
        heartbeatTask?.cancel()
        cameraWatchdogTask?.cancel()
        publishRetryTask?.cancel()
        frameTask?.cancel()
        errorTask?.cancel()
        frameContinuation?.finish()
        errorContinuation?.finish()
        camera.stop()
    }

    var stateWord: String {
        state.word
    }

    var accessibilityTrusted: Bool {
        accessibilityPermissionGranted
    }

    func grantAccessibility() {
        PresenceInputShield.requestAccessibility()
        refreshCameraAuthorization()
    }

    var cameraAuthorization: AVAuthorizationStatus {
        cameraAuthorizationStatus
    }

    var cameraAuthorizationLabel: String {
        switch cameraAuthorizationStatus {
        case .authorized: "AUTHORIZED"
        case .denied: "DENIED"
        case .restricted: "RESTRICTED"
        case .notDetermined: "NOT DETERMINED"
        @unknown default: "UNKNOWN"
        }
    }

    /// Re-reads TCC/Accessibility state into observable properties so the setup
    /// window updates after the operator returns from System Settings.
    func refreshCameraAuthorization() {
        cameraAuthorizationStatus = PresenceCamera.authorizationStatus
        accessibilityPermissionGranted = PresenceInputShield.hasAccessibility
        if inputShieldActive {
            inputShieldActive = inputShield.active
        }
        inputShieldDegraded = inputShield.degraded
    }

    func openCameraSettings() {
        guard let url = URL(
            string: "x-apple.systempreferences:com.apple.preference.security?Privacy_Camera"
        ) else { return }
        NSWorkspace.shared.open(url)
    }

    func start() {
        refreshCameraAuthorization()
        if hasEnrollment {
            statusLine = "Presence was off at launch. Enable it from the Custos menu."
        } else {
            statusLine = "Presence was off at launch. Enroll a face, then enable protection."
        }
        publishState()
    }

    func enable() async {
        guard state != .active, state != .locked, !isEnabling else { return }
        isEnabling = true
        defer { isEnabling = false }
        lastError = nil
        camera.stop()
        let started = await camera.start()
        guard started else {
            state = PresenceCamera.authorizationStatus == .denied ? .permissionDenied : .unavailable
            failClosedActive = true
            statusLine = lastError ?? "The camera could not be started."
            publishState()
            return
        }
        refreshCameraAuthorization()
        CustosFaceEmbedder.shared.reloadModel()
        if !camera.modelAvailable {
            camera.stop()
            state = .unavailable
            failClosedActive = true
            lastError = "Face-embedding model not installed. Presence remains unavailable until FaceEmbedding.mlmodelc is installed under Application Support/VerlinPark/models."
            statusLine = "Unavailable: the face model is missing, so Presence cannot claim active protection."
            publishState()
            return
        }
        guard hasEnrollment else {
            camera.stop()
            state = .unavailable
            failClosedActive = true
            lastError = "No authorized face is enrolled. Presence remains unavailable until enrollment is complete."
            statusLine = "Unavailable: enroll an authorized face before enabling Presence."
            publishState()
            return
        }
        state = .active
        failClosedActive = false
        unknownSince = nil
        enabledAt = Date()
        statusLine = "Active. Watching for unauthorized faces."
        publishState()
        startHeartbeat()
        startCameraWatchdog()
    }

    var faceModelAvailable: Bool {
        CustosFaceEmbedder.shared.isAvailable
    }

    func pause(minutes: Int) async {
        guard await authenticate("Pause CUSTOS Presence") else { return }
        pauseTask?.cancel()
        cancelEnrollment()
        clearUnlockContext()
        stopCameraWatchdog()
        camera.stop()
        inputShield.stop()
        inputShieldActive = false
        lock.hide()
        state = .paused
        failClosedActive = false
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
        cancelEnrollment()
        clearUnlockContext()
        stopCameraWatchdog()
        camera.stop()
        inputShield.stop()
        inputShieldActive = false
        lock.hide()
        state = .off
        failClosedActive = false
        statusLine = "Presence is off."
        stopHeartbeat()
        publishState()
        unknownSince = nil
        lockImages = []
        lockDate = nil
    }

    private func cancelEnrollment() {
        enrollTask?.cancel()
        enrollTask = nil
        isEnrolling = false
        enrollSamples = []
    }

    private func clearUnlockContext() {
        unlockContext?.invalidate()
        unlockContext = nil
    }

    func enroll() async {
        guard await authenticate("Enroll an authorized CUSTOS Presence face") else { return }
        guard authorizedEmbeddings.count < Self.maxAuthorizedFaces else {
            lastError = "The limit of \(Self.maxAuthorizedFaces) authorized faces is reached. Clear enrolled faces to start over."
            statusLine = lastError ?? "Enrollment failed."
            return
        }
        if state != .active {
            await enable()
        }
        guard state == .active else { return }
        enrollTask?.cancel()
        enrollSamples = []
        lastError = nil
        isEnrolling = true
        statusLine = "Hold still: capturing face samples…"
        enrollTask = Task { [weak self] in
            try? await Task.sleep(for: .seconds(2))
            guard !Task.isCancelled else { return }
            self?.finishEnrollment()
        }
    }

    func testLock() async {
        guard await authenticate("Preview the CUSTOS Presence lock") else { return }
        showLock(images: [])
    }

    func unlock() async {
        await attemptUnlock()
    }

    // MARK: Internal test seams

    func testingActivate(enrollment: [[Float]] = []) {
        cancelEnrollment()
        authorizedEmbeddings = enrollment
        authorizedFaceCount = enrollment.count
        hasEnrollment = !enrollment.isEmpty
        state = .active
        failClosedActive = false
        enabledAt = nil
        isEnrolling = false
        enrollSamples = []
    }

    func testingSetState(_ newState: State, failClosed: Bool = false) {
        state = newState
        failClosedActive = failClosed
    }

    func testingBeginEnrollment(samples: [[Float]] = []) {
        isEnrolling = true
        enrollSamples = samples
    }

    func testingIngest(_ faces: [PresenceFace]) {
        handle(PresenceFrame(faces: faces, largestFace: nil, capturedAt: Date()))
    }

    func testingFinishEnrollment() {
        finishEnrollment()
    }

    func testingCancelEnrollment() {
        cancelEnrollment()
    }

    var testingEnrollSamples: [[Float]] {
        enrollSamples
    }

    var testingIsEnrolling: Bool {
        isEnrolling
    }

    var testingAuthorizedEmbeddings: [[Float]] {
        authorizedEmbeddings
    }

    func testingPublishState() -> Bool {
        publishState()
    }

    private func handle(_ frame: PresenceFrame) {
        guard state == .active else { return }
        if let enabledAt, frame.capturedAt < enabledAt {
            return
        }
        if isEnrolling {
            switch PresenceMath.enrollmentDecision(for: frame.faces) {
            case let .accept(embedding):
                setLive(faceCount: 1, unknown: 0, closest: liveClosestMatch)
                enrollSamples.append(embedding)
                if enrollSamples.count >= 20 {
                    finishEnrollment()
                }
            case let .multipleFaces(count):
                setLive(faceCount: count, unknown: 0, closest: 0)
                enrollSamples = []
                lastError = "Multiple faces detected (\(count)). Only one person may enroll; clear the area and try again."
                statusLine = lastError ?? "Enrollment requires one person in frame."
            case .noFace:
                setLive(faceCount: 0, unknown: 0, closest: 0)
                statusLine = "No face detected. Face the camera in good light."
            case .noEmbedding:
                setLive(faceCount: frame.faces.count, unknown: 0, closest: 0)
                statusLine = "Face detected, but the embedding could not be computed. Face the camera and try again."
            }
            return
        }
        guard !authorizedEmbeddings.isEmpty else {
            setLive(faceCount: frame.faces.count, unknown: 0, closest: 0)
            statusLine = "No authorized face enrolled. Enroll to enable locking."
            return
        }
        let enrolled = authorizedEmbeddings
        var closest: Float = 0
        var unknownFaces: [PresenceFace] = []
        for face in frame.faces {
            let similarity = PresenceMath.bestMatch(face.embedding, among: enrolled)
            closest = max(closest, similarity)
            if similarity < ownerThreshold {
                unknownFaces.append(face)
            }
        }
        setLive(faceCount: frame.faces.count, unknown: unknownFaces.count, closest: closest)
        let unknown = !unknownFaces.isEmpty
        if unknown {
            if unknownSince == nil {
                unknownSince = frame.capturedAt
            } else if let since = unknownSince,
                      frame.capturedAt.timeIntervalSince(since) >= 1.0
            {
                // Capture every unknown face (largest first), not an enrolled
                // face: an enrolled person is often closest and would otherwise
                // be the incident image even when a stranger triggered the lock.
                let images = unknownFaces
                    .sorted { $0.area > $1.area }
                    .compactMap(\.image)
                showLock(images: images)
            }
        } else {
            unknownSince = nil
        }
    }

    private func setLive(faceCount: Int, unknown: Int, closest: Float) {
        if liveFaceCount != faceCount {
            liveFaceCount = faceCount
        }
        if liveUnknownCount != unknown {
            liveUnknownCount = unknown
        }
        let rounded = (closest * 100).rounded() / 100
        if liveClosestMatch != rounded {
            liveClosestMatch = rounded
        }
    }

    private func finishEnrollment() {
        // Enrollment completion must not outlive a disable/pause or run while
        // Presence is no longer actively watching the camera.
        guard isEnrolling, state == .active else {
            isEnrolling = false
            enrollSamples = []
            return
        }
        isEnrolling = false
        enrollTask = nil
        guard enrollSamples.count >= 5 else {
            enrollSamples = []
            lastError = "Not enough face samples. Face the camera in good light and try again."
            statusLine = lastError ?? "Enrollment failed."
            return
        }
        let average = PresenceMath.average(enrollSamples)
        enrollSamples = []
        guard !average.isEmpty else {
            lastError = "The face embedding was empty."
            statusLine = lastError ?? "Enrollment failed."
            return
        }
        // A face that already matches an enrolled person would only add noise and
        // one more slot; refuse instead of silently double-enrolling the owner.
        let bestMatch = PresenceMath.bestMatch(average, among: authorizedEmbeddings)
        if bestMatch >= ownerThreshold {
            lastError = "This face is already enrolled (match \(String(format: "%.2f", bestMatch))). No new face was added."
            statusLine = lastError ?? "Enrollment skipped."
            return
        }
        guard authorizedEmbeddings.count < Self.maxAuthorizedFaces else {
            lastError = "The limit of \(Self.maxAuthorizedFaces) authorized faces is reached. Clear enrolled faces to start over."
            statusLine = lastError ?? "Enrollment failed."
            return
        }
        var updated = authorizedEmbeddings
        updated.append(average)
        // Fail closed: never accept a face that could not be persisted, otherwise
        // it would silently disappear on the next launch.
        guard faceStore.saveAuthorizedFaces(updated) else {
            lastError = "The authorized faces could not be stored in the Keychain."
            statusLine = lastError ?? "Enrollment failed."
            return
        }
        authorizedEmbeddings = updated
        authorizedFaceCount = updated.count
        hasEnrollment = true
        lastError = nil
        statusLine = "Face \(updated.count) enrolled. Presence is active."
        publishState()
        if state == .active {
            startHeartbeat()
        }
    }

    /// Removes every enrolled face after an explicit operator authorization.
    /// The in-memory list is cleared even if the Keychain delete fails, so a
    /// stale item can only re-appear after a restart, never during this run.
    func clearAuthorizedFaces() async {
        guard await authenticate("Clear enrolled CUSTOS Presence faces") else { return }
        let deleted = faceStore.deleteAuthorizedFaces()
        authorizedEmbeddings = []
        authorizedFaceCount = 0
        hasEnrollment = false
        enrollSamples = []
        if deleted {
            lastError = nil
            statusLine = "All enrolled faces cleared. Enroll a face to enable locking."
        } else {
            lastError = "The enrolled faces were cleared in memory but the Keychain item could not be removed."
            statusLine = lastError ?? "Enrolled faces cleared."
        }
        publishState()
    }

    private func showLock(images: [CGImage]) {
        guard state != .locked else { return }
        state = .locked
        lockDate = Date()
        lockImages = images.prefix(4).compactMap { pixelated($0) }
        statusLine = "Unauthorized face detected. Screen covered."
        publishState()
        startHeartbeat()
        unknownSince = nil
        let context = makeUnlockContext()
        unlockContext = context
        lock.show(images: lockImages, at: lockDate ?? Date(), context: context) { [weak self] in
            Task { @MainActor in await self?.attemptUnlock() }
        }
        inputShield.start()
        inputShieldActive = inputShield.active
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
        guard state == .locked, !isAttemptingUnlock else { return }
        isAttemptingUnlock = true
        defer { isAttemptingUnlock = false }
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
        inputShieldActive = false
        lock.hide()
        lockImages = []
        lockDate = nil
        unknownSince = nil
        clearUnlockContext()
        state = .active
        failClosedActive = false
        enabledAt = Date()
        statusLine = "Unlocked. Watching for unauthorized faces."
        publishState()
        startHeartbeat()
        startCameraWatchdog()
    }

    private func handleCameraError(_ message: String) {
        handleCameraFailure(message)
    }

    /// Fail closed on camera interruption, runtime errors, device disconnect,
    /// or a stalled frame stream: publish a locked state instead of silently
    /// staying ACTIVE with `locked: false`.
    private func handleCameraFailure(_ message: String) {
        if state == .permissionDenied || state == .unavailable {
            lastError = message
            statusLine = "Presence unavailable: \(message)"
            return
        }
        guard state == .active || state == .locked else { return }
        lastError = message
        if state == .active {
            cancelEnrollment()
            stopCameraWatchdog()
            camera.stop()
            state = .unavailable
            failClosedActive = true
            statusLine = "Presence stopped working: \(message) Screen protection is locked down. Disable and enable Presence to resume."
            publishState()
            startHeartbeat()
        } else {
            statusLine = "Locked. Camera error: \(message)"
            publishState()
        }
    }

    private func startCameraWatchdog() {
        stopCameraWatchdog()
        cameraWatchdogTask = Task { [weak self] in
            while !Task.isCancelled {
                try? await Task.sleep(for: .seconds(1))
                guard let self, !Task.isCancelled else { return }
                guard state == .active else { continue }
                let now = Date()
                let last = camera.lastFrameDate
                let reference = last ?? enabledAt ?? now
                let limit = last == nil ? Self.cameraStartupGrace : Self.cameraStallTimeout
                if now.timeIntervalSince(reference) > limit {
                    let detail = last == nil
                        ? "no camera frame was delivered after starting"
                        : "no camera frame for \(Int(limit)) seconds"
                    handleCameraFailure("Camera stalled (\(detail)).")
                    return
                }
            }
        }
    }

    private func stopCameraWatchdog() {
        cameraWatchdogTask?.cancel()
        cameraWatchdogTask = nil
    }

    /// One shared data-directory resolution with the Custos socket client, so
    /// relative, empty, and `~` values match the daemon's path.
    private var presenceDataDirectory: URL {
        CustosPaths.dataDirectory()
    }

    private var presenceStateURL: URL {
        presenceDataDirectory.appendingPathComponent("run/presence.json")
    }

    private func startHeartbeat() {
        stopHeartbeat()
        heartbeatTask = Task { [weak self] in
            while !Task.isCancelled {
                guard let self, state != .off, state != .paused else { return }
                publishState()
                try? await Task.sleep(for: .seconds(5))
            }
        }
    }

    private func stopHeartbeat() {
        heartbeatTask?.cancel()
        heartbeatTask = nil
    }

    /// Published lock flag. Any fail-closed posture (camera stalled, runtime
    /// error, interrupted, start failure) must publish `locked: true`.
    static func publishedLocked(state: State, failClosedActive: Bool) -> Bool {
        state == .locked || failClosedActive
    }

    private func publishRetry() {
        publishRetryTask?.cancel()
        publishRetryTask = Task { [weak self] in
            try? await Task.sleep(for: .seconds(1))
            guard let self, !Task.isCancelled else { return }
            if state != .off, state != .paused {
                publishState()
            }
        }
    }

    static func existingGeneration(from data: Data) -> UInt64 {
        guard let object = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
              let value = object["generation"] as? NSNumber
        else { return 0 }
        return value.uint64Value
    }

    @discardableResult
    private func publishState() -> Bool {
        if generation == 0,
           let existing = try? Data(contentsOf: presenceStateURL)
        {
            // Keep the published generation monotonic across app restarts; the
            // daemon rejects a regressed generation as untrusted.
            generation = Self.existingGeneration(from: existing)
        }
        generation &+= 1
        let locked = Self.publishedLocked(state: state, failClosedActive: failClosedActive)
        let frameDate = camera.lastFrameDate
        var payload: [String: Any] = [
            "schema": "verlinpark.custos_presence/v1",
            "locked": locked,
            "state": state.rawValue,
            "generation": generation,
            "updated_at": ISO8601DateFormatter().string(from: Date()),
            "camera_ok": !failClosedActive && state != .permissionDenied && state != .unavailable,
            "fail_closed": failClosedActive,
            "model_available": CustosFaceEmbedder.shared.isAvailable,
            "enrolled": hasEnrollment,
        ]
        if let frameDate {
            payload["last_frame_at"] = ISO8601DateFormatter().string(from: frameDate)
        }
        let url = presenceStateURL
        let directory = url.deletingLastPathComponent()
        do {
            let data = try JSONSerialization.data(withJSONObject: payload)
            let manager = FileManager.default
            try manager.createDirectory(
                at: directory,
                withIntermediateDirectories: true,
                attributes: [.posixPermissions: 0o700]
            )
            try data.write(to: url, options: .atomic)
            try manager.setAttributes(
                [.posixPermissions: 0o600],
                ofItemAtPath: url.path
            )
            stateWriteError = nil
            return true
        } catch {
            let message = "CUSTOS Presence could not write \(url.path): \(error.localizedDescription)"
            stateWriteError = message
            lastError = message
            if state != .off, state != .paused {
                statusLine = "Presence state could not be published; the daemon may not see the lock. \(error.localizedDescription)"
                publishRetry()
            }
            return false
        }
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
        let size = 128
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
            // Per-face auto-contrast: stretch this face's luminance range before
            // mapping to a high-contrast red palette, so dim frames are readable.
            var minLuminance = 255
            var maxLuminance = 0
            for index in stride(from: 0, to: byteCount, by: 4) {
                let luminance = (Int(base[index]) + Int(base[index + 1]) + Int(base[index + 2])) / 3
                if luminance < minLuminance {
                    minLuminance = luminance
                }
                if luminance > maxLuminance {
                    maxLuminance = luminance
                }
            }
            let range = max(24, maxLuminance - minLuminance)
            let levels: [(threshold: Int, red: UInt8)] = [
                (52, 0),
                (122, 132),
                (196, 210),
                (256, 255),
            ]
            for index in stride(from: 0, to: byteCount, by: 4) {
                let luminance = (Int(base[index]) + Int(base[index + 1]) + Int(base[index + 2])) / 3
                let normalized = Double(luminance - minLuminance) / Double(range) * 255.0
                let contrasted = min(255.0, max(0.0, (normalized - 127.5) * 1.35 + 127.5))
                let value = Int(contrasted)
                var red: UInt8 = 0
                for level in levels where value < level.threshold {
                    red = level.red
                    break
                }
                base[index] = red
                base[index + 1] = 0
                base[index + 2] = 0
                base[index + 3] = 255
            }
            return context.makeImage()
        }
    }
}
