import Foundation

/// The app's two languages (as the Android app's t()): Simplified Chinese when the system prefers Chinese, else
/// English. Strings stay beside the code that says them, in both languages.
enum Words {
    static var chinese: Bool = {
        let first = Locale.preferredLanguages.first ?? "en"
        return first.hasPrefix("zh")
    }()
}

func t(_ en: String, _ zh: String) -> String { Words.chinese ? zh : en }
