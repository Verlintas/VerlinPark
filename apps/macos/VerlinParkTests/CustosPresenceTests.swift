@testable import VerlinPark
import XCTest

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
}
