import AVFAudio
import UIKit

/// A sign-in out of nothing but UIKit, to compare what the keyboard offers there with what it
/// offers in Diddy. With `CLEAR` in its environment the fields show as little as Diddy's.
@main
final class ReferenceApp: UIResponder, UIApplicationDelegate {
    var window: UIWindow?
    private let engine = AVAudioEngine()

    func application(_ application: UIApplication,
                     didFinishLaunchingWithOptions options: [UIApplication.LaunchOptionsKey: Any]?) -> Bool {
        let window = UIWindow(frame: UIScreen.main.bounds)
        window.rootViewController = SignIn()
        window.makeKeyAndVisible()
        self.window = window
        if ProcessInfo.processInfo.environment["SOUND"] != nil {
            _ = engine.mainMixerNode
            try? engine.start()
        }
        return true
    }
}

final class SignIn: UIViewController {
    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = .systemBackground
        let clear = ProcessInfo.processInfo.environment["CLEAR"] != nil
        for (index, type) in [UITextContentType.username, .password].enumerated() {
            let field = UITextField(frame: CGRect(x: 24, y: 160 + 80 * index, width: 345, height: 48))
            field.textContentType = type
            field.isSecureTextEntry = type == .password
            field.autocorrectionType = .no
            field.autocapitalizationType = .none
            field.spellCheckingType = .no
            if clear {
                field.textColor = .clear
                field.tintColor = .clear
            } else {
                field.borderStyle = .roundedRect
            }
            view.addSubview(field)
        }
    }
}
