import CoreML
import Foundation
import Vision

/// Loads a local ArcFace-family face-embedding CoreML model and turns an aligned
/// 112x112 face image into a 512-D embedding. This replaces the generic
/// `VNGenerateImageFeaturePrintRequest` descriptor, which is not identity-capable.
///
/// The model is an optional asset: when it is missing, `isAvailable` is false and
/// Presence refuses to claim face recognition instead of falling back to a weak
/// descriptor. Models are loaded from the app bundle if bundled, otherwise from
/// `<data_dir>/models` or `~/Library/Application Support/VerlinPark/models`.
final class CustosFaceEmbedder: @unchecked Sendable {
    static let shared = CustosFaceEmbedder()
    static let inputSize = 112

    private let lock = NSLock()
    private var model: VNCoreMLModel?
    private var lastFailedAttempt: Date?
    private var lastFailureDescription: String?
    /// A failed load is retried after this interval instead of being cached for
    /// the life of the process, so installing the model while the app runs takes
    /// effect without a restart.
    var retryInterval: TimeInterval = 2

    private init() {}

    var isAvailable: Bool {
        loadModel() != nil
    }

    var lastError: String? {
        lock.lock()
        defer { lock.unlock() }
        return lastFailureDescription
    }

    func reloadModel() {
        lock.lock()
        lastFailedAttempt = nil
        lastFailureDescription = nil
        lock.unlock()
    }

    func embed(alignedFace: CGImage) -> [Float]? {
        guard let model = loadModel() else { return nil }
        let request = VNCoreMLRequest(model: model)
        request.imageCropAndScaleOption = .scaleFill
        let handler = VNImageRequestHandler(cgImage: alignedFace, options: [:])
        do {
            try handler.perform([request])
        } catch {
            return nil
        }
        guard let observation = request.results?.first as? VNCoreMLFeatureValueObservation,
              let array = observation.featureValue.multiArrayValue
        else {
            return nil
        }
        let count = array.count
        guard count > 0 else { return nil }
        var vector = [Float](repeating: 0, count: count)
        for index in 0 ..< count {
            vector[index] = array[index].floatValue
        }
        return Self.normalized(vector)
    }

    private func loadModel() -> VNCoreMLModel? {
        lock.lock()
        defer { lock.unlock() }
        if let model {
            return model
        }
        if let lastFailedAttempt,
           // Negative-result cache is bounded so a later install can be picked
           // up, while a tight per-frame call loop does not hammer the disk.
           Date().timeIntervalSince(lastFailedAttempt) < retryInterval
        {
            return nil
        }
        guard let url = Self.modelURL() else {
            lastFailedAttempt = Date()
            lastFailureDescription = "FaceEmbedding.mlmodelc was not found."
            return nil
        }
        do {
            let mlModel = try MLModel(contentsOf: url)
            guard let loaded = try? VNCoreMLModel(for: mlModel) else {
                lastFailedAttempt = Date()
                lastFailureDescription = "FaceEmbedding could not be wrapped as a Vision model."
                return nil
            }
            model = loaded
            lastFailedAttempt = nil
            lastFailureDescription = nil
            return model
        } catch {
            lastFailedAttempt = Date()
            lastFailureDescription = "FaceEmbedding failed to load: \(error.localizedDescription)"
            return nil
        }
    }

    static func modelsDirectory() -> URL? {
        FileManager.default
            .urls(for: .applicationSupportDirectory, in: .userDomainMask)
            .first?
            .appendingPathComponent("VerlinPark", isDirectory: true)
            .appendingPathComponent("models", isDirectory: true)
    }

    static func modelURL() -> URL? {
        let manager = FileManager.default
        if let bundled = Bundle.main.url(forResource: "FaceEmbedding", withExtension: "mlmodelc") {
            return bundled
        }
        var bases: [URL] = []
        if let env = ProcessInfo.processInfo.environment["VERLINPARK_DATA_DIR"] {
            bases.append(URL(fileURLWithPath: env, isDirectory: true))
        }
        if let base = modelsDirectory()?.deletingLastPathComponent() {
            bases.append(base)
        }
        for base in bases {
            let directory = base.appendingPathComponent("models", isDirectory: true)
            let compiled = directory.appendingPathComponent("FaceEmbedding.mlmodelc")
            if manager.fileExists(atPath: compiled.path) {
                return compiled
            }
            let package = directory.appendingPathComponent("FaceEmbedding.mlpackage")
            if manager.fileExists(atPath: package.path),
               let compiledURL = try? MLModel.compileModel(at: package)
            {
                return compiledURL
            }
        }
        return nil
    }

    static func normalized(_ vector: [Float]) -> [Float] {
        var sum: Float = 0
        for value in vector {
            sum += value * value
        }
        let norm = sum.squareRoot()
        guard norm > 0 else { return vector }
        return vector.map { $0 / norm }
    }
}
