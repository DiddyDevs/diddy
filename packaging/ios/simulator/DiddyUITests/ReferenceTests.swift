import XCTest

/// What the keyboard offers at a sign-in of UIKit alone; the same as at Diddy's (FirstStartTests).
final class ReferenceTests: DiddyTest {
    func testKeyboardOfAPlainSignIn() throws {
        for clear in [false, true] {
            let reference = XCUIApplication(bundleIdentifier: "app.diddy.simulator.Reference")
            reference.launchEnvironment = clear ? ["CLEAR": "1"] : [:]
            reference.launch()
            for (name, field) in [("name", reference.textFields.firstMatch), ("password", reference.secureTextFields.firstMatch)] {
                XCTAssertTrue(field.waitForExistence(timeout: 20))
                field.tap()
                pause(4)
                shot("\(clear ? "clear" : "plain")-\(name)")
                describeKeyboard(of: reference, "\(clear ? "clear" : "plain") \(name)")
            }
            reference.terminate()
        }
    }
}
