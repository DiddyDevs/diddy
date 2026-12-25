import XCTest

/// Messages that arrive while the app is not in front.
final class NotificationTests: DiddyTest {
    private var mia: Person!

    override func setUpWithError() throws {
        mia = try Person("mia")
        try open()
    }

    private func leave(for seconds: TimeInterval = 4) {
        XCUIDevice.shared.press(.home)
        pause(seconds)
    }

    /// The banner or the entry with `text`, on the home screen or in the notification center.
    private func notification(_ text: String) -> XCUIElement {
        springboard.descendants(matching: .any)
            .matching(NSPredicate(format: "label CONTAINS %@", text)).firstMatch
    }

    /// Opens the notification center with an entry that says `text`; the gesture may miss.
    private func find(_ text: String) -> Bool {
        for _ in 0..<3 {
            let top = springboard.coordinate(withNormalizedOffset: CGVector(dx: 0.2, dy: 0.005))
            let below = springboard.coordinate(withNormalizedOffset: CGVector(dx: 0.2, dy: 0.8))
            top.press(forDuration: 0.1, thenDragTo: below)
            if notification(text).waitForExistence(timeout: 10) { return true }
        }
        return false
    }

    /// The number on the icon: "5 new items".
    private func badge() -> Int {
        let value = "\(springboard.icons["Diddy"].firstMatch.value ?? "")"
        return Int(value.prefix { $0.isNumber }) ?? 0
    }

    func test1BannerOpensTheRoom() throws {
        let lounge = try room("Lounge")
        try Control.send("open_room", ["room_id": try room("Studio")])
        leave()
        try mia.say("The first one from Mia", in: lounge)
        let banner = notification("The first one from Mia")
        XCTAssertTrue(banner.waitForExistence(timeout: 45), "a banner on the home screen")
        // At once: it only stays for some seconds.
        springboard.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.1)).tap()
        try waitFor("its room is open") { try self.status()["selected_room"] as? String == lounge }
        pause(2)
        shot("opened")
    }

    func test2BadgeAndReadElsewhere() throws {
        let lounge = try room("Lounge")
        try Control.send("open_room", ["room_id": try room("Studio")])
        leave()
        let message = try mia.say("Read me on another device", in: lounge)
        XCTAssertTrue(notification("Read me on another device").waitForExistence(timeout: 45))
        pause(8)
        shot("badge")
        let unread = badge()
        print("badge:", unread)
        XCTAssertGreaterThan(unread, 0, "the icon has a number")
        XCTAssertTrue(find("Read me on another device"))
        shot("center")
        try Person("ava").read(message, in: lounge)
        XCTAssertTrue(notification("Read me on another device").waitForNonExistence(timeout: 30), "it is gone once it was read")
        shot("read")
        XCUIDevice.shared.press(.home)
        pause(2)
        print("badge: after reading", badge())
        XCTAssertLessThan(badge(), unread, "and the number is smaller")
    }

    /// With the app closed. On its banner, as the notification center of the simulator opens nothing
    /// when a test taps there (iOS 26.5).
    func test3TapStartsTheApp() throws {
        let lounge = try room("Lounge")
        for attempt in 1...3 {
            if attempt > 1 { try open() }
            try Control.send("open_room", ["room_id": try room("Studio")])
            leave()
            let text = "Start with me, attempt \(attempt)"
            try mia.say(text, in: lounge)
            XCTAssertTrue(notification(text).waitForExistence(timeout: 45))
            app.terminate()
            let closed = app.state == .notRunning
            springboard.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.1)).tap()
            // Started by the system, so without the remote control: the picture has to tell.
            if app.wait(for: .runningForeground, timeout: 15) {
                XCTAssertTrue(closed, "it was closed before")
                pause(10)
                shot("opened")
                return
            }
        }
        XCTFail("the banner was gone each time")
    }

    /// That iOS lets it run that long without these tests is what background.py measures.
    func test4StaysConnected() throws {
        let lounge = try room("Lounge")
        try Control.send("open_room", ["room_id": try room("Studio")])
        leave()
        // Without a reason to run, iOS stops an app after 30 seconds.
        for minute in 1...3 {
            pause(60)
            XCTAssertNotEqual(app.state, .notRunning)
            let text = "Still there after \(minute) min"
            try mia.say(text, in: lounge)
            XCTAssertTrue(notification(text).waitForExistence(timeout: 45), text)
            print("state after", minute, "min:", app.state.rawValue)
            shot("minute-\(minute)")
        }
    }

    func test5LockScreen() throws {
        let lounge = try room("Lounge")
        try Control.send("open_room", ["room_id": try room("Studio")])
        XCUIDevice.shared.perform(NSSelectorFromString("pressLockButton"))
        pause(3)
        try mia.say("Hello from the lock screen", in: lounge)
        let entry = notification("Hello from the lock screen")
        XCTAssertTrue(entry.waitForExistence(timeout: 45))
        pause(1)
        shot("locked")
        XCUIDevice.shared.press(.home)
        pause(1)
        XCUIDevice.shared.press(.home)
        pause(2)
    }

    func test6IncomingCall() throws {
        let chat = try room("Mia")
        leave()
        let call = try mia.call(for: 60, in: chat)
        let entry = notification("Incoming call")
        XCTAssertTrue(entry.waitForExistence(timeout: 45), "the call rings")
        shot("rings")
        pause(8)
        XCTAssertTrue(find("Incoming call"))
        try Person("ava").decline(call, in: chat)
        XCTAssertTrue(notification("Incoming call").waitForNonExistence(timeout: 30), "gone once declined elsewhere")
        shot("declined")
        XCUIDevice.shared.press(.home)
    }
}
