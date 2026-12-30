import SwiftUI

/// How what changes on a page gets there: rows make room for one another, a question comes in and goes, a button turns
/// into the next. One switch in Settings turns all of it off, the system's own page turns apart.
enum Motion {
    static let spring = Animation.spring(response: 0.32, dampingFraction: 0.86)
    static let quick = Animation.easeOut(duration: 0.15)
    static let key = "motion"

    /// The owner's own choice; while there is none, off where the phone asks for less motion.
    static func on(chosen: Bool?, reduced: Bool) -> Bool { chosen ?? !reduced }
}

/// Around the whole app: with motion off, nothing in it animates, whatever its views ask for.
struct FollowsMotion: ViewModifier {
    @AppStorage(Motion.key) private var chosen: Bool?
    @Environment(\.accessibilityReduceMotion) private var reduced

    func body(content: Content) -> some View {
        let on = Motion.on(chosen: chosen, reduced: reduced)
        content.transaction { tx in
            guard !on else { return }
            tx.animation = nil
            tx.disablesAnimations = true
        }
    }
}

/// Its row in Settings.
struct MotionSetting: View {
    @AppStorage(Motion.key) private var chosen: Bool?
    @Environment(\.accessibilityReduceMotion) private var reduced

    var body: some View {
        Section {
            Toggle(t("Motion", "动态效果"), isOn: Binding(get: { Motion.on(chosen: chosen, reduced: reduced) }, set: { chosen = $0 }))
        } footer: {
            Text(chosen == nil && reduced
                 ? t("Off now, as Reduce Motion is on in the system settings. Your choice here rules once you make one.",
                     "系统设置里开了「减弱动态效果」，所以现在是关着的。在这里选过以后，就按这里的来。")
                 : t("Lists, questions and buttons move as they change. Off, they change at once.",
                     "列表、提问和按钮变化时有过渡动画。关闭后一切直接切换。"))
        }
    }
}

extension AnyTransition {
    /// Comes up a little as it fades in; goes the same way.
    static var rise: AnyTransition { .opacity.combined(with: .offset(y: 12)) }
}
