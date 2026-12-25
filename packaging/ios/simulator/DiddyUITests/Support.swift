import XCTest

/// The home screen, the notifications, the lock screen and the dialogs of the system.
let springboard = XCUIApplication(bundleIdentifier: "com.apple.springboard")

struct Failure: Error, CustomStringConvertible {
    let description: String
}

/// The remote control of the app (crates/diddy/TEST_CONTROL.md).
enum Control {
    static let port: UInt16 = 48123

    @discardableResult
    static func send(_ command: String, _ arguments: [String: Any] = [:]) throws -> [String: Any] {
        var request = arguments
        request["cmd"] = command
        let data = try JSONSerialization.data(withJSONObject: request) + Data("\n".utf8)
        let line = try exchange(data)
        guard let reply = try JSONSerialization.jsonObject(with: line) as? [String: Any] else {
            throw Failure(description: "\(command): no object")
        }
        guard reply["ok"] as? Bool == true else {
            throw Failure(description: "\(command): \(reply["error"] ?? "failed")")
        }
        return reply
    }

    private static func exchange(_ data: Data) throws -> Data {
        let connection = socket(AF_INET, SOCK_STREAM, 0)
        guard connection >= 0 else { throw Failure(description: "no socket") }
        defer { close(connection) }
        var timeout = timeval(tv_sec: 90, tv_usec: 0)
        setsockopt(connection, SOL_SOCKET, SO_RCVTIMEO, &timeout, socklen_t(MemoryLayout<timeval>.size))
        var address = sockaddr_in()
        address.sin_family = sa_family_t(AF_INET)
        address.sin_port = port.bigEndian
        address.sin_addr.s_addr = inet_addr("127.0.0.1")
        let connected = withUnsafePointer(to: &address) {
            $0.withMemoryRebound(to: sockaddr.self, capacity: 1) {
                connect(connection, $0, socklen_t(MemoryLayout<sockaddr_in>.size))
            }
        }
        guard connected == 0 else { throw Failure(description: "the app does not listen") }
        _ = data.withUnsafeBytes { write(connection, $0.baseAddress, data.count) }
        var line = Data()
        var buffer = [UInt8](repeating: 0, count: 65536)
        while line.last != 10 {
            let count = read(connection, &buffer, buffer.count)
            guard count > 0 else { throw Failure(description: "the app did not answer") }
            line.append(contentsOf: buffer[..<count])
        }
        return line
    }
}

/// Somebody else on the homeserver, or another device of our own.
final class Person {
    static let server = "http://127.0.0.1:8008"
    private let user: String
    private let token: String
    private static var sent = 0

    init(_ user: String) throws {
        self.user = user
        let answer = try Person.request("POST", "/login", [
            "type": "m.login.password",
            "identifier": ["type": "m.id.user", "user": user],
            "password": "diddy-test-pw",
        ], token: nil)
        token = answer["access_token"] as? String ?? ""
    }

    /// Returns the ID of the message.
    @discardableResult
    func say(_ text: String, in room: String) throws -> String {
        try send("m.room.message", ["msgtype": "m.text", "body": text], in: room)
    }

    /// Rings for `seconds`. Returns the ID of the call.
    func call(for seconds: Int, in room: String) throws -> String {
        try send("org.matrix.msc4075.rtc.notification", [
            "notification_type": "ring",
            "sender_ts": Int(Date().timeIntervalSince1970 * 1000),
            "lifetime": seconds * 1000,
            "application": "m.call",
            "call_id": "",
            "m.mentions": ["room": true],
        ], in: room)
    }

    /// Will not answer the call, on this device.
    func decline(_ call: String, in room: String) throws {
        try send("org.matrix.msc4310.rtc.decline", [
            "m.relates_to": ["rel_type": "m.reference", "event_id": call],
        ], in: room)
    }

    func makeRoom(_ name: String) throws {
        _ = try Person.request("POST", "/createRoom", ["name": name, "preset": "private_chat"], token: token)
    }

    @discardableResult
    private func send(_ type: String, _ content: [String: Any], in room: String) throws -> String {
        Person.sent += 1
        let id = "\(Int(Date().timeIntervalSince1970))-\(Person.sent)"
        let answer = try Person.request("PUT", "/rooms/\(Person.escape(room))/send/\(type)/\(id)",
                                        content, token: token)
        return answer["event_id"] as? String ?? ""
    }

    func read(_ message: String, in room: String) throws {
        let path = "/rooms/\(Person.escape(room))/receipt/m.read/\(Person.escape(message))"
        _ = try Person.request("POST", path, [:], token: token)
    }

    /// Asks for something and waits until it is there.
    static func fetch(_ address: String) throws {
        var problem: Error?
        let done = DispatchSemaphore(value: 0)
        URLSession.shared.dataTask(with: URL(string: address)!) { _, _, error in
            problem = error
            done.signal()
        }.resume()
        if done.wait(timeout: .now() + 90) == .timedOut { throw Failure(description: "no answer") }
        if let problem { throw problem }
    }

    private static func escape(_ text: String) -> String {
        text.addingPercentEncoding(withAllowedCharacters: .alphanumerics) ?? text
    }

    private static func request(_ method: String, _ path: String, _ body: [String: Any],
                                token: String?) throws -> [String: Any] {
        var request = URLRequest(url: URL(string: server + "/_matrix/client/v3" + path)!)
        request.httpMethod = method
        request.httpBody = try JSONSerialization.data(withJSONObject: body)
        if let token { request.setValue("Bearer " + token, forHTTPHeaderField: "Authorization") }
        var result: Result<[String: Any], Error> = .failure(Failure(description: "no answer: \(path)"))
        let done = DispatchSemaphore(value: 0)
        URLSession.shared.dataTask(with: request) { data, response, error in
            if let error {
                result = .failure(error)
            } else if let data, let object = try? JSONSerialization.jsonObject(with: data) as? [String: Any] {
                let status = (response as? HTTPURLResponse)?.statusCode ?? 0
                result = status == 200 ? .success(object) : .failure(Failure(description: "\(path): \(object)"))
            }
            done.signal()
        }.resume()
        _ = done.wait(timeout: .now() + 30)
        return try result.get()
    }
}

class DiddyTest: XCTestCase {
    /// Set up with the test itself: `setUpWithError` of a test runs before `setUp`.
    lazy var app: XCUIApplication = {
        let app = XCUIApplication(bundleIdentifier: "app.diddy.ios")
        app.launchEnvironment = [
            "DIDDY_TEST_CONTROL": "\(Control.port)",
            "DIDDY_TEST_HOMESERVER": Person.server,
            "DIDDY_TEST_LOG": Self.output.appendingPathComponent("app.log").path,
            "DIDDY_TEST_SETTINGS": #"{"matrix_intro_seen":true,"sync_settings":false,"theme_mode":"dark"}"#,
        ]
        return app
    }()

    override func setUp() {
        continueAfterFailure = false
    }

    override func tearDown() {
        shot("end")
    }

    /// On the Mac: a simulator sees its files.
    static let output = URL(fileURLWithPath:
        ProcessInfo.processInfo.environment["DIDDY_SHOTS"] ?? NSTemporaryDirectory())

    /// Keeps what the screen shows as `<class>-<test>-<name>.png`.
    func shot(_ name: String) {
        let test = self.name.trimmingCharacters(in: ["-", "[", "]"]).replacingOccurrences(of: " ", with: "-")
        // From the Mac: XCTest gives up on a picture, and with it on the test, when that is busy.
        do {
            try Person.fetch("http://127.0.0.1:8009/\(test)-\(name).png")
        } catch {
            print("no picture \(name): \(error)")
        }
    }

    func waitFor(_ what: String, within seconds: TimeInterval = 30, _ holds: () throws -> Bool) throws {
        let end = Date().addingTimeInterval(seconds)
        var last: Error?
        while Date() < end {
            do {
                if try holds() { return }
                last = nil
            } catch {
                last = error
            }
            Thread.sleep(forTimeInterval: 0.5)
        }
        shot("timeout")
        print("status:", (try? status()) ?? [:])
        throw Failure(description: "not within \(seconds) s: \(what) \(last.map { "\($0)" } ?? "")")
    }

    func pause(_ seconds: TimeInterval) {
        Thread.sleep(forTimeInterval: seconds)
    }

    func status() throws -> [String: Any] {
        try Control.send("status")
    }

    func signedIn() throws -> Bool {
        let session = try status()["session"]
        return "\(session ?? "")".contains("logged_in")
    }

    /// Starts the app and answers the system's questions; signed in as ava.
    func open() throws {
        app.launch()
        try waitFor("the app answers", within: 60) { try Control.send("ping")["ok"] as? Bool == true }
        if try !signedIn() {
            pause(3)
            if try !signedIn() {
                try Control.send("login", ["homeserver": Person.server, "user": "ava", "password": "diddy-test-pw"])
            }
        }
        // Else the session asks to be verified, over everything.
        if (try status()["encryption"] as? [String: Any])?["own_device_cross_signed"] as? Bool != true {
            try Control.send("setup_recovery", ["password": "diddy-test-pw"])
            // It may have asked already, and the question stays.
            app.terminate()
            app.launch()
            try waitFor("the app answers again", within: 60) { try Control.send("ping")["ok"] as? Bool == true }
        }
        try waitFor("the rooms are there", within: 180) { (try self.status()["rooms"] as? [Any])?.count ?? 0 >= 4 }
        try waitUntilAllowed()
    }

    /// Diddy asks once nothing else is on the screen.
    func waitUntilAllowed() throws {
        try waitFor("notifications are allowed", within: 180) {
            if try self.status()["notifications"] as? String == "allowed" { return true }
            self.allowNotifications(within: 1)
            return false
        }
    }

    /// Answers the question for notifications if it is there.
    func allowNotifications(within seconds: TimeInterval = 6) {
        let allow = springboard.alerts.buttons.element(matching: NSPredicate(format: "label == 'Allow'"))
        if allow.waitForExistence(timeout: seconds) {
            shot("permission")
            allow.tap()
        }
    }

    /// Prints the buttons of the keyboard and the bar over it, such as the key for passwords.
    func describeKeyboard(of app: XCUIApplication, _ name: String) {
        let keyboard = app.keyboards.firstMatch
        guard keyboard.exists else { return print("keyboard of \(name): none") }
        let labels = app.buttons.allElementsBoundByIndex.map(\.label) + app.otherElements
            .matching(NSPredicate(format: "label CONTAINS[c] 'password' OR identifier CONTAINS[c] 'autofill'"))
            .allElementsBoundByIndex.map { "[\($0.label) \($0.identifier)]" }
        print("keyboard of \(name): \(keyboard.frame) \(labels)")
    }

    func room(_ name: String) throws -> String {
        let rooms = try status()["rooms"] as? [[String: Any]] ?? []
        guard let id = rooms.first(where: { ($0["name"] as? String)?.contains(name) == true })?["id"] as? String else {
            throw Failure(description: "no room \(name) in \(rooms)")
        }
        return id
    }

    func tap(_ x: CGFloat, _ y: CGFloat) {
        app.coordinate(withNormalizedOffset: .zero).withOffset(CGVector(dx: x, dy: y)).tap()
    }
}
