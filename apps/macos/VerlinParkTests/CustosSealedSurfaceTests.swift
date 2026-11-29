import Foundation
@testable import VerlinPark
import XCTest

/// The sealed CUSTOS instrument is an observatory, not an operator console.
/// This source-level guard catches an accidental setup control being added to
/// the window; the setup surface lives in Manage Dash → Policies instead.
final class CustosSealedSurfaceTests: XCTestCase {
    func testSealedCustosWindowHasNoSetupControls() {
        let sourceURL = URL(fileURLWithPath: #filePath)
            .deletingLastPathComponent()
            .deletingLastPathComponent()
            .appendingPathComponent("VerlinPark/Features/Custos/CustosWindowView.swift")
        guard let source = try? String(contentsOf: sourceURL, encoding: .utf8) else {
            XCTFail("Could not read the sealed CUSTOS window at \(sourceURL.path)")
            return
        }
        let lowercased = source.lowercased()

        let forbiddenTokens = [
            "project.custos_policy",
            "custos_policy",
            "observer_unattended_ack",
            "high_value",
            "largeplanthreshold",
            "advancedinstall",
            "installpanel",
            "custossetup",
            "nspasteboard",
            "smjobbless",
            "authorizationexecutewithprivileges",
            "appmodel",
        ]
        for token in forbiddenTokens {
            XCTAssertFalse(
                lowercased.contains(token),
                "The sealed CUSTOS window must not contain setup control token \(token)"
            )
        }

        for controlToken in ["toggle(", "textfield(", "savebutton", "install button"] {
            XCTAssertFalse(
                lowercased.contains(controlToken),
                "The sealed CUSTOS window must not contain setup control \(controlToken)"
            )
        }

        let buttonCount = source.components(separatedBy: "Button(").count - 1
        XCTAssertEqual(
            buttonCount,
            1,
            "The sealed window should expose only its read-only diagnostics action"
        )
        XCTAssertTrue(source.contains("Button(\"DIAGNOSTICS\""))
    }

    func testSetupSurfaceCopiesTheCommandAndNeverElevates() {
        let sourceURL = URL(fileURLWithPath: #filePath)
            .deletingLastPathComponent()
            .deletingLastPathComponent()
            .appendingPathComponent("VerlinPark/Features/CustosSetupCard.swift")
        guard let source = try? String(contentsOf: sourceURL, encoding: .utf8) else {
            XCTFail("Could not read the CUSTOS setup card at \(sourceURL.path)")
            return
        }

        let forbiddenTokens = [
            "securefield",
            "smjobbless",
            "authorizationexecutewithprivileges",
            "authorizationcreate",
            "nsapplescript",
            "process(",
            "runcommand(",
        ]
        for token in forbiddenTokens {
            XCTAssertFalse(
                source.lowercased().contains(token),
                "The CUSTOS setup surface must not embed privileged execution token \(token)"
            )
        }

        XCTAssertTrue(source.contains("CustosAdvancedInstall.command"))
        XCTAssertTrue(source.contains("NSPasteboard.general.setString"))
    }
}
