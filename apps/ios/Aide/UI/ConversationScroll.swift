import SwiftUI

/// Whether a conversation is kept at its end as it grows (the Android app's EndFollow): until the reader scrolls back,
/// and again once they are at the end.
final class FollowEnd {
    private(set) var on = true
    fileprivate var height: CGFloat = 0
    private var top = CGFloat.infinity
    private var below: CGFloat = 0

    /// Where the content is now: its top in the view, and how much of it is below the view. Growing moves only the
    /// second; scrolling back moves both.
    func moved(top: CGFloat, below: CGFloat) {
        if below <= 24 { on = true } else if top > self.top && below > self.below { on = false }
        (self.top, self.below) = (top, below)
    }

    /// The owner sent something: to the end with it.
    func resume() { on = true }
}

/// A conversation's rows, kept at the end while the reader is there: a new row, or one that changed (a reply being
/// written), scrolls them on; who reads further up is left there.
struct ConversationScroll<Rows: Equatable, Content: View>: View {
    let end: FollowEnd
    let rows: Rows
    @ViewBuilder let content: () -> Content

    var body: some View {
        ScrollViewReader { proxy in
            ScrollView {
                LazyVStack(alignment: .leading, spacing: 10) {
                    content()
                    Color.clear.frame(height: 1).id("end")
                }
                .padding(16)
                .background(GeometryReader { g in
                    let f = g.frame(in: .named("conversation"))
                    Color.clear.onChange(of: f) { end.moved(top: $0.minY, below: $0.maxY - end.height) }
                })
            }
            .coordinateSpace(name: "conversation")
            .background(GeometryReader { g in
                Color.clear.onAppear { end.height = g.size.height }.onChange(of: g.size.height) { end.height = $0 }
            })
            .onChange(of: rows) { _ in
                if end.on { withAnimation { proxy.scrollTo("end", anchor: .bottom) } }
            }
        }
    }
}
