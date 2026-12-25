import XCTest

/// The first start: the introduction, the sign-in with fields of iOS, as a password manager and
/// the keyboard see them, and the question for notifications. Named to run first, as it needs an
/// app that nobody has signed in to.
final class FirstStartTests: DiddyTest {
    func testSignInWithTheKeyboard() throws {
        app.launchEnvironment["DIDDY_TEST_SETTINGS"] = nil
        app.launch()
        try waitFor("the app answers", within: 60) { try Control.send("ping")["ok"] as? Bool == true }
        guard try !signedIn() else { throw XCTSkip("already signed in") }
        pause(3)
        shot("1-start")
        // "Skip" of the introduction.
        app.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.923)).tap()
        pause(1)
        let name = app.textFields.firstMatch
        XCTAssertTrue(name.waitForExistence(timeout: 20), "the name is a field of iOS")
        let password = app.secureTextFields.firstMatch
        XCTAssertTrue(password.exists, "and so is the password beside it")
        shot("2-fields")
        middle(of: name).tap()
        try waitFor("the keyboard") { self.app.keyboards.firstMatch.exists }
        pause(1)
        shot("3-name-keyboard")
        describeKeyboard(of: app, "Diddy name")
        middle(of: password).tap()
        pause(3)
        shot("3-password-keyboard")
        describeKeyboard(of: app, "Diddy password")
        middle(of: name).tap()
        pause(2)
        app.typeText("ava")
        try waitFor("the name is there") { name.value as? String == "ava" }
        // "Next" goes on to the password.
        app.typeText("\n")
        pause(1)
        shot("4-password-keyboard")
        app.typeText("diddy-test-pw")
        pause(1)
        shot("5-filled")
        app.typeText("\n")
        try waitFor("signed in", within: 60) { try self.signedIn() }
        XCTAssertFalse(app.secureTextFields.firstMatch.exists, "no field outlives the sign-in")
        try waitFor("the rooms are there", within: 60) { (try self.status()["rooms"] as? [Any])?.count ?? 0 >= 4 }
        pause(2)
        shot("6-signed-in")
        // iOS offers to keep the password, as it knows the fields.
        for place in [app, springboard] where place.buttons["Not Now"].waitForExistence(timeout: 5) {
            print("state: iOS offers to save the password")
            place.buttons["Not Now"].tap()
            break
        }
        pause(2)
        // First the session wants to be verified: "Skip for now". Then comes the guide of a new
        // account: "Skip". Only then the system asks.
        XCTAssertFalse(springboard.alerts.firstMatch.exists, "no question over a sheet")
        app.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.865)).tap()
        pause(8)
        shot("7-guide")
        XCTAssertFalse(springboard.alerts.firstMatch.exists, "no question over the guide")
        // On its first page "Skip" is in the middle, later it is beside "Back".
        for x in [0.5, 0.567] where !springboard.alerts.firstMatch.exists {
            app.coordinate(withNormalizedOffset: CGVector(dx: x, dy: 0.932)).tap()
            _ = springboard.alerts.firstMatch.waitForExistence(timeout: 10)
        }
        try waitUntilAllowed()
        pause(1)
        shot("8-allowed")
    }

    private func middle(of element: XCUIElement) -> XCUICoordinate {
        element.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.5))
    }
}
