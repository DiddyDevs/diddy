import XCTest

/// Not a test of Diddy, and named to run before those that are. The first sound of a new simulator
/// takes longer on a machine without speakers than iOS gives an app: it ends that app.
final class AFirstSoundTests: DiddyTest {
    func testSoundOfTheSimulator() {
        let reference = XCUIApplication(bundleIdentifier: "app.diddy.simulator.Reference")
        reference.launchEnvironment = ["SOUND": "1"]
        for attempt in 1...4 {
            reference.launch()
            pause(30)
            let runs = reference.state == .runningForeground
            print("state of the sound, attempt", attempt, runs)
            if runs { break }
        }
        reference.terminate()
    }
}
