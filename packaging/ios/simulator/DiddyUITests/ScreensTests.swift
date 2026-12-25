import XCTest

/// Pictures of the main screens as they are on a phone, for whoever changed them.
final class ScreensTests: DiddyTest {
    func testScreens() throws {
        try open()
        pause(4)
        shot("1-chats")
        try Control.send("open_room", ["room_id": try room("Studio")])
        pause(6)
        shot("2-chat")
        let width = app.frame.width, height = app.frame.height
        tap(width / 2, height - 60)
        pause(4)
        shot("3-keyboard")
        // The back button, twice: the first tap may only close the keyboard.
        tap(28, 82)
        pause(3)
        tap(28, 82)
        try waitFor("back at the chats") { try self.status()["selected_room"] is NSNull }
        pause(3)
        for (index, name) in ["tab-1", "tab-2", "tab-3", "tab-4"].enumerated() {
            tap(width * (CGFloat(index) + 0.5) / 4, height - 50)
            pause(4)
            shot("4-\(name)")
        }
        try Control.send("open_settings")
        pause(4)
        shot("5-settings")
        for page in ["notifications", "appearance", "profile"] {
            try Control.send("open_settings", ["page": page])
            pause(4)
            shot("6-settings-\(page)")
        }
    }
}

/// Changing the icon on the home screen. Since iOS 26.1 the system says so in a message that no app
/// can prevent; Diddy has to go on behind it, with the new icon marked.
final class IconTests: DiddyTest {
    func testIconIsMarkedAtOnce() throws {
        try open()
        try Control.send("open_settings", ["page": "appearance"])
        pause(4)
        app.swipeUp()
        app.swipeUp()
        app.swipeUp()
        pause(2)
        shot("1-before")
        let marked = try Control.send("choose_icon", ["id": "blue"])["app_icon"] as? String
        XCTAssertEqual(marked, "blue", "marked at once")
        pause(3)
        shot("2-chosen")
        XCTAssertEqual(try Control.send("ping")["ok"] as? Bool, true, "it does not wait for the message")
        let message = springboard.alerts.buttons.firstMatch
        print("state of the message about the icon:", message.exists)
        if message.exists { message.tap() }
        pause(3)
        shot("3-closed")
        XCTAssertEqual(try status()["app_icon"] as? String, "blue")
        XCUIDevice.shared.press(.home)
        pause(2)
        shot("4-home-screen")
    }
}
