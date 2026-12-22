@testable import VerlinPark
import XCTest

private final class FakePresenceFaceStore: PresenceFaceStoring {
    var faces: [[Float]]
    var saveResult: Bool
    var deleteResult: Bool
    var saveCalls = 0

    init(faces: [[Float]] = [], saveResult: Bool = true, deleteResult: Bool = true) {
        self.faces = faces
        self.saveResult = saveResult
        self.deleteResult = deleteResult
    }

    func loadAuthorizedFaces(maxFaces: Int) -> [[Float]] {
        Array(faces.prefix(maxFaces))
    }

    func saveAuthorizedFaces(_ faces: [[Float]]) -> Bool {
        saveCalls += 1
        guard saveResult else { return false }
        self.faces = faces
        return true
    }

    func deleteAuthorizedFaces() -> Bool {
        guard deleteResult else { return false }
        faces = []
        return true
    }
}

private func face(_ embedding: [Float]) -> PresenceFace {
    PresenceFace(boundingBox: .zero, embedding: embedding, area: 1, image: nil)
}

final class CustosPresenceTests: XCTestCase {
    func testCosineSimilarityForIdenticalAndOrthogonalVectors() {
        XCTAssertEqual(PresenceMath.cosine([1, 0], [1, 0]), 1, accuracy: 0.0001)
        XCTAssertEqual(PresenceMath.cosine([1, 0], [0, 1]), 0, accuracy: 0.0001)
        XCTAssertEqual(PresenceMath.cosine([], [1]), 0, accuracy: 0.0001)
    }

    func testEmptyEmbeddingIsUnknown() {
        XCTAssertTrue(PresenceMath.isUnknown([], owner: [1, 0], threshold: 0.55))
        XCTAssertFalse(PresenceMath.isUnknown([1, 0], owner: [1, 0], threshold: 0.55))
        XCTAssertTrue(PresenceMath.isUnknown([0, 1], owner: [1, 0], threshold: 0.55))
    }

    func testAverageUsesTheShortestDimension() {
        let average = PresenceMath.average([[2, 4], [4, 8, 99]])
        XCTAssertEqual(average, [3, 6])
    }

    // MARK: - SW-3 single-face enrollment

    func testEnrollmentDecisionRejectsZeroAndMultipleFaces() {
        XCTAssertEqual(PresenceMath.enrollmentDecision(for: []), .noFace)
        XCTAssertEqual(
            PresenceMath.enrollmentDecision(for: [face([1, 0])]),
            .accept([1, 0])
        )
        XCTAssertEqual(PresenceMath.enrollmentDecision(for: [face([])]), .noEmbedding)
        XCTAssertEqual(
            PresenceMath.enrollmentDecision(for: [face([1, 0]), face([0, 1])]),
            .multipleFaces(2)
        )
    }

    @MainActor
    func testMultiFaceFrameClearsEnrollmentSamplesAndUsesOnlySingleFace() {
        let store = FakePresenceFaceStore()
        let model = CustosPresenceModel(faceStore: store)
        model.testingActivate()
        model.testingBeginEnrollment()
        // A bystander frame must reject the capture and clear earlier samples.
        for _ in 0 ..< 5 {
            model.testingIngest([face([0, 1])])
        }
        XCTAssertEqual(model.testingEnrollSamples.count, 5)
        model.testingIngest([face([0, 1]), face([0.2, 0.8])])
        XCTAssertTrue(model.testingEnrollSamples.isEmpty)
        XCTAssertTrue(model.testingIsEnrolling)
        XCTAssertTrue(model.lastError?.contains("Multiple faces") == true)
        // Finishing now fails closed: nothing is saved.
        model.testingFinishEnrollment()
        XCTAssertEqual(store.saveCalls, 0)
        XCTAssertTrue(model.testingAuthorizedEmbeddings.isEmpty)
        XCTAssertFalse(model.testingIsEnrolling)
    }

    @MainActor
    func testEnrollmentAveragesOnlyTheAcceptedSingleFace() {
        let store = FakePresenceFaceStore()
        let model = CustosPresenceModel(faceStore: store)
        model.testingActivate()
        model.testingBeginEnrollment()
        for _ in 0 ..< 5 {
            model.testingIngest([face([1, 0])])
        }
        model.testingFinishEnrollment()
        XCTAssertEqual(store.saveCalls, 1)
        XCTAssertEqual(model.testingAuthorizedEmbeddings, [[1, 0]])
        XCTAssertEqual(store.faces, [[1, 0]])
        XCTAssertEqual(model.authorizedFaceCount, 1)
        XCTAssertTrue(model.hasEnrollment)
    }

    @MainActor
    func testSaveFailurePreservesPreviousEnrollment() {
        let store = FakePresenceFaceStore(faces: [[1, 0]], saveResult: false)
        let model = CustosPresenceModel(faceStore: store)
        model.testingActivate(enrollment: [[1, 0]])
        model.testingBeginEnrollment()
        for _ in 0 ..< 5 {
            model.testingIngest([face([0, 1])])
        }
        model.testingFinishEnrollment()
        XCTAssertEqual(store.saveCalls, 1)
        XCTAssertEqual(model.testingAuthorizedEmbeddings, [[1, 0]])
        XCTAssertEqual(store.faces, [[1, 0]])
        XCTAssertEqual(model.authorizedFaceCount, 1)
        XCTAssertTrue(model.lastError?.contains("Keychain") == true)
    }

    @MainActor
    func testEnrollmentDoesNotPersistWhenPresenceIsOffOrCancelled() {
        let store = FakePresenceFaceStore()
        let model = CustosPresenceModel(faceStore: store)
        model.testingActivate()
        model.testingBeginEnrollment(samples: [[1, 0], [1, 0], [1, 0], [1, 0], [1, 0]])
        model.testingSetState(.off)
        model.testingFinishEnrollment()
        XCTAssertEqual(store.saveCalls, 0)
        XCTAssertFalse(model.testingIsEnrolling)
        XCTAssertTrue(model.testingEnrollSamples.isEmpty)

        model.testingActivate()
        model.testingBeginEnrollment(samples: [[1, 0]])
        model.testingCancelEnrollment()
        XCTAssertFalse(model.testingIsEnrolling)
        XCTAssertTrue(model.testingEnrollSamples.isEmpty)
    }

    // MARK: - SW-1 fail-closed publication

    @MainActor
    func testPublishedLockedFailsClosedForCameraFailureButNotOffOrPaused() {
        XCTAssertTrue(CustosPresenceModel.publishedLocked(state: .locked, failClosedActive: false))
        XCTAssertTrue(CustosPresenceModel.publishedLocked(state: .unavailable, failClosedActive: true))
        XCTAssertTrue(CustosPresenceModel.publishedLocked(state: .active, failClosedActive: true))
        XCTAssertFalse(CustosPresenceModel.publishedLocked(state: .active, failClosedActive: false))
        XCTAssertFalse(CustosPresenceModel.publishedLocked(state: .off, failClosedActive: false))
        XCTAssertFalse(CustosPresenceModel.publishedLocked(state: .paused, failClosedActive: false))
    }

    @MainActor
    func testModelUnavailableIsNotReportedAsActiveProtection() {
        let model = CustosPresenceModel(faceStore: FakePresenceFaceStore())
        model.testingActivate(enrollment: [[1, 0]])
        model.testingSetState(.unavailable, failClosed: true)
        XCTAssertEqual(model.stateWord, "UNAVAILABLE")
        XCTAssertTrue(CustosPresenceModel.publishedLocked(state: .unavailable, failClosedActive: true))
    }

    @MainActor
    func testPublishedPresenceIncludesDaemonHealthContractFields() throws {
        let previous = ProcessInfo.processInfo.environment["VERLINPARK_DATA_DIR"]
        let directory = FileManager.default.temporaryDirectory
            .appendingPathComponent("presence-contract-\(UUID().uuidString)")
        defer {
            if let previous {
                setenv("VERLINPARK_DATA_DIR", previous, 1)
            } else {
                unsetenv("VERLINPARK_DATA_DIR")
            }
            try? FileManager.default.removeItem(at: directory)
        }
        setenv("VERLINPARK_DATA_DIR", directory.path, 1)
        let model = CustosPresenceModel(faceStore: FakePresenceFaceStore(faces: [[1, 0]]))
        model.testingActivate(enrollment: [[1, 0]])
        XCTAssertTrue(model.testingPublishState())
        let url = directory.appendingPathComponent("run/presence.json")
        let object = try XCTUnwrap(
            JSONSerialization.jsonObject(with: Data(contentsOf: url)) as? [String: Any]
        )
        XCTAssertEqual(object["state"] as? String, "active")
        XCTAssertEqual(object["camera_ok"] as? Bool, true)
        XCTAssertEqual(object["fail_closed"] as? Bool, false)
        XCTAssertEqual(object["enrolled"] as? Bool, true)
        XCTAssertNotNil(object["model_available"] as? Bool)
    }

    @MainActor
    func testTestingActivationWithoutEnrollmentPublishesFailClosed() throws {
        let previous = ProcessInfo.processInfo.environment["VERLINPARK_DATA_DIR"]
        let directory = FileManager.default.temporaryDirectory
            .appendingPathComponent("presence-unenrolled-\(UUID().uuidString)")
        defer {
            if let previous {
                setenv("VERLINPARK_DATA_DIR", previous, 1)
            } else {
                unsetenv("VERLINPARK_DATA_DIR")
            }
            try? FileManager.default.removeItem(at: directory)
        }
        setenv("VERLINPARK_DATA_DIR", directory.path, 1)
        let model = CustosPresenceModel(faceStore: FakePresenceFaceStore())
        model.testingActivate()
        model.testingSetState(.active)
        XCTAssertTrue(model.testingPublishState())
        let object = try XCTUnwrap(
            JSONSerialization.jsonObject(
                with: Data(contentsOf: directory.appendingPathComponent("run/presence.json"))
            ) as? [String: Any]
        )
        XCTAssertEqual(object["enrolled"] as? Bool, false)
        XCTAssertEqual(object["fail_closed"] as? Bool, false)
        XCTAssertEqual(object["locked"] as? Bool, false)
    }

    @MainActor
    func testStateWriteFailureIsSurfacedNotSwallowed() throws {
        let previous = ProcessInfo.processInfo.environment["VERLINPARK_DATA_DIR"]
        let tempFile = FileManager.default.temporaryDirectory
            .appendingPathComponent("presence-test-\(UUID().uuidString)")
        try Data("not a directory".utf8).write(to: tempFile)
        defer {
            if let previous {
                setenv("VERLINPARK_DATA_DIR", previous, 1)
            } else {
                unsetenv("VERLINPARK_DATA_DIR")
            }
            try? FileManager.default.removeItem(at: tempFile)
        }
        setenv("VERLINPARK_DATA_DIR", tempFile.path, 1)
        let model = CustosPresenceModel(faceStore: FakePresenceFaceStore())
        XCTAssertFalse(model.testingPublishState())
        XCTAssertNotNil(model.stateWriteError)
        XCTAssertTrue(model.lastError?.contains("could not write") == true)
    }

    // MARK: - SW-7 legacy decode and shared paths

    func testLegacyEmbeddingDecodeRejectsUnalignedPayloadAndDecodesFloats() {
        XCTAssertNil(PresenceMath.decodeLegacyEmbedding(Data()))
        XCTAssertNil(PresenceMath.decodeLegacyEmbedding(Data([0, 1, 2])))
        XCTAssertNil(PresenceMath.decodeLegacyEmbedding(Data([0, 1, 2, 3, 4])))
        var data = Data()
        for value in [Float(1.5), Float(-2.0), Float(0.25)] {
            var bits = value.bitPattern.littleEndian
            withUnsafeBytes(of: &bits) { data.append(contentsOf: $0) }
        }
        let decoded = PresenceMath.decodeLegacyEmbedding(data)
        XCTAssertEqual(decoded?.count, 3)
        XCTAssertEqual(decoded?[0] ?? 0, 1.5, accuracy: 0.0001)
        XCTAssertEqual(decoded?[1] ?? 0, -2.0, accuracy: 0.0001)
        XCTAssertEqual(decoded?[2] ?? 0, 0.25, accuracy: 0.0001)
    }

    @MainActor
    func testExistingPresenceGenerationKeepsCounterMonotonicAcrossRestart() {
        let data = Data(#"{"schema":"verlinpark.custos_presence/v1","generation":42}"#.utf8)
        XCTAssertEqual(CustosPresenceModel.existingGeneration(from: data), 42)
        XCTAssertEqual(CustosPresenceModel.existingGeneration(from: Data("not json".utf8)), 0)
        XCTAssertEqual(CustosPresenceModel.existingGeneration(from: Data("{}".utf8)), 0)
    }

    func testPresenceDataDirectoryMatchesCustosPathsForTildeEmptyAndRelative() {
        let home = NSHomeDirectory()
        let tilde = CustosPaths.dataDirectory(
            environment: ["VERLINPARK_DATA_DIR": "~/verlin-data"],
            homeDirectory: home
        )
        XCTAssertEqual(
            tilde.path,
            URL(fileURLWithPath: NSString(string: "~/verlin-data").expandingTildeInPath).path
        )
        let empty = CustosPaths.dataDirectory(
            environment: ["VERLINPARK_DATA_DIR": ""],
            homeDirectory: home
        )
        XCTAssertEqual(
            empty.path,
            URL(fileURLWithPath: home).appendingPathComponent("Library/Application Support/VerlinPark").path
        )
        let relative = CustosPaths.dataDirectory(
            environment: ["VERLINPARK_DATA_DIR": "relative-data"],
            homeDirectory: home
        )
        XCTAssertEqual(
            relative.path,
            URL(fileURLWithPath: FileManager.default.currentDirectoryPath)
                .appendingPathComponent("relative-data").path
        )
    }
}
