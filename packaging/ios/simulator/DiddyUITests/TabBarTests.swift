import XCTest

/// The bar with the tabs is the system's own, between the lists and what Diddy draws over them:
/// pictures of it over a list, under a menu and a room, and with a finger on it.
final class TabBarTests: DiddyTest {
    func testBar() throws {
        let ava = try Person("ava")
        for name in ["Garden", "Climbing", "Reading group", "Kitchen", "Photography", "Travel plans",
                     "Weekend", "Board games", "Music", "Neighbours", "Cycling", "Film club"] {
            try ava.makeRoom(name)
        }
        try open()
        try waitFor("all rooms are there") { (try self.status()["rooms"] as? [Any])?.count ?? 0 >= 16 }
        pause(4)
        shot("1-dark")
        let width = app.frame.width, height = app.frame.height
        // Further down, then the tab on screen goes back to the top.
        drag(from: 600, to: 300)
        tap(width / 8 + 10, height - 50)
        pause(2)
        shot("2-back-at-the-top")
        // Other letters and pictures under its edges.
        drag(from: 600, to: 555)
        shot("2-scrolled")
        // The simulator is light.
        try Control.send("change_settings", ["values": ["theme_mode": "system"]])
        pause(3)
        shot("3-light")
        try Control.send("change_settings", ["values": ["theme_mode": "dark"]])
        pause(2)
        app.coordinate(withNormalizedOffset: .zero).withOffset(CGVector(dx: width / 2, dy: 420))
            .press(forDuration: 1.2)
        pause(2)
        shot("4-under-a-menu")
        tap(width / 2, 70)
        pause(2)
        // A room half over it.
        try Control.send("open_room", ["room_id": try room("Studio")])
        pause(4)
        try Control.send("back_gesture", ["phase": "started", "percent": 0])
        try Control.send("back_gesture", ["phase": "moved", "percent": 45])
        pause(1)
        shot("5-under-a-room")
        try Control.send("back_gesture", ["phase": "ended", "percent": 100])
        try waitFor("back at the chats") { try self.status()["selected_room"] is NSNull }
        pause(2)
        shot("6-back")
        tap(width * 7 / 8 - 10, height - 50)
        pause(3)
        shot("7-you")
        // The drop of glass follows a finger, and opens the tab it is let go over.
        let taken = DispatchSemaphore(value: 0)
        DispatchQueue.global().asyncAfter(deadline: .now() + 2.5) {
            self.shot("8-finger")
            taken.signal()
        }
        let from = app.coordinate(withNormalizedOffset: .zero)
            .withOffset(CGVector(dx: width * 7 / 8 - 10, dy: height - 50))
        from.press(forDuration: 0.4, thenDragTo: from.withOffset(CGVector(dx: -width / 2 + 40, dy: 0)),
                   withVelocity: .slow, thenHoldForDuration: 6)
        taken.wait()
        pause(3)
        shot("9-let-go")
    }

    private func drag(from: CGFloat, to: CGFloat) {
        let start = app.coordinate(withNormalizedOffset: .zero)
            .withOffset(CGVector(dx: app.frame.width / 2, dy: from))
        let end = start.withOffset(CGVector(dx: 0, dy: to - from))
        start.press(forDuration: 0.05, thenDragTo: end, withVelocity: .slow, thenHoldForDuration: 0.3)
        pause(2)
    }
}
