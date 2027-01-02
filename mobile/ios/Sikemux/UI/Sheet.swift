import SwiftUI

/// A sheet that slides up while the screen behind it dims in place. A tap on the dimmed screen or a drag down closes
/// it. Its content scrolls when it is taller than the screen.
struct SheetModifier<SheetContent: View>: ViewModifier {
    @Environment(\.palette) private var palette
    @Environment(\.accessibilityReduceMotion) private var still
    @Binding var isPresented: Bool
    var tall = false
    var scrolls = true
    /// What the sheet holds would be lost, so only its own buttons close it.
    var held = false
    /// The space at each side; none for content that slides its own pages across the sheet and scrolls to its bottom.
    var inset: CGFloat = 16
    var onDismiss: (() -> Void)?
    @ViewBuilder var sheet: SheetContent
    @State private var drag: CGFloat = 0
    @State private var shown = false
    @State private var stilled: (() -> Void)?

    private static var closeDrag: CGFloat { 110 }

    func body(content: Content) -> some View {
        content.overlay {
            ZStack(alignment: .bottom) {
                if shown {
                    Color(hex: "rgba(9, 9, 11, 0.62)")
                        .ignoresSafeArea()
                        .onTapGesture { if !held { close() } }
                        .accessibilityLabel("Close")
                        .accessibilityAddTraits(.isButton)
                        .accessibilityHidden(held)
                        .transition(.opacity)
                    panel
                        .geometryGroup()
                        .transition(.move(edge: .bottom))
                }
            }
            .animation(still ? nil : .timingCurve(0.33, 1, 0.68, 1, duration: shown ? 0.26 : 0.18), value: shown)
        }
        .onChange(of: isPresented) { _, presented in
            drag = 0
            shown = presented
        }
        .onAppear { shown = isPresented }
        .onChange(of: shown) { _, now in
            if now {
                stilled = stilled ?? BackdropPause.shared.hold()
            } else {
                stilled?()
                stilled = nil
            }
            if !now { DispatchQueue.main.asyncAfter(deadline: .now() + 0.2) { onDismiss?() } }
        }
    }

    /// The panel runs to the screen's bottom edge, so the safe area is read before it is ignored.
    private var panel: some View {
        GeometryReader { safe in
            panel(insets: safe.safeAreaInsets)
        }
    }

    private func panel(insets: EdgeInsets) -> some View {
        GeometryReader { proxy in
            VStack(spacing: 0) {
                Spacer(minLength: insets.top + 24)
                VStack(spacing: 0) {
                    Capsule()
                        .fill(palette.borderStrong)
                        .frame(width: 34, height: 4)
                        .padding(.top, 10)
                        .padding(.bottom, 10)
                    if scrolls {
                        SheetScrollBody { sheet }
                    } else {
                        sheet
                    }
                }
                .padding(.horizontal, inset)
                .safeAreaPadding(.bottom, inset == 0 ? insets.bottom + 12 : 0)
                .padding(.bottom, inset == 0 ? 0 : insets.bottom + 12)
                .frame(maxWidth: .infinity)
                .frame(
                    height: tall ? min(proxy.size.height * 0.82, max(0, proxy.size.height - insets.top - 24)) : nil,
                    alignment: .top
                )
                .background(
                    UnevenRoundedRectangle(
                        topLeadingRadius: Radius.sheet, topTrailingRadius: Radius.sheet, style: .continuous
                    )
                    .fill(palette.overlay)
                    .overlay(
                        UnevenRoundedRectangle(
                            topLeadingRadius: Radius.sheet, topTrailingRadius: Radius.sheet, style: .continuous
                        )
                        .stroke(palette.border, lineWidth: 1)
                        .mask(Rectangle().padding(.bottom, -1))
                    )
                    .ignoresSafeArea(edges: .bottom)
                )
                .offset(y: max(0, drag))
                .gesture(
                    DragGesture(minimumDistance: 6)
                        .onChanged { drag = $0.translation.height * (held ? 0.15 : 1) }
                        .onEnded { value in
                            let speed = value.predictedEndTranslation.height - value.translation.height
                            if !held, value.translation.height > Self.closeDrag || speed > 240 {
                                close()
                            } else {
                                withAnimation(.spring(response: 0.3, dampingFraction: 1)) { drag = 0 }
                            }
                        }
                )
                .accessibilityAddTraits(.isModal)
            }
            .frame(maxHeight: .infinity, alignment: .bottom)
        }
        .ignoresSafeArea(edges: [.top, .bottom])
    }

    private func close() {
        Keyboard.dismiss()
        isPresented = false
    }
}

extension View {
    /// Shows `content` in the app's sheet while `isPresented` holds.
    func sheet<Content: View>(
        shown isPresented: Binding<Bool>, tall: Bool = false, scrolls: Bool = true, held: Bool = false,
        inset: CGFloat = 16, onDismiss: (() -> Void)? = nil, @ViewBuilder content: () -> Content
    ) -> some View {
        modifier(
            SheetModifier(
                isPresented: isPresented, tall: tall, scrolls: scrolls, held: held, inset: inset,
                onDismiss: onDismiss, sheet: content
            ))
    }
}

/// The scrollable middle of a sheet whose header or footer stays pinned: fits tightly when short and scrolls when tall.
struct SheetScrollBody<Content: View>: View {
    @ViewBuilder var content: () -> Content

    var body: some View {
        ViewThatFits(in: .vertical) {
            content()
            ScrollView(showsIndicators: false) {
                content()
            }
        }
    }
}

/// A sheet's section label.
struct SheetLabel: View {
    @Environment(\.palette) private var palette
    let text: String

    init(_ text: String) { self.text = text }

    var body: some View {
        Text(LocalizedStringKey(text))
            .font(Theme.ui(13, .semibold))
            .foregroundStyle(palette.tertiary)
            .padding(.top, 14)
            .padding(.bottom, 8)
            .padding(.horizontal, 6)
            .frame(maxWidth: .infinity, alignment: .leading)
    }
}

/// The app's sheet over the whole window, for a view that does not fill the screen, such as the chat's composer.
/// It rides a cover that comes and goes without animating, so only the sheet is seen to move.
private struct LiftedSheet<SheetContent: View>: ViewModifier {
    @Environment(\.palette) private var palette
    @Binding var isPresented: Bool
    var tall: Bool
    var scrolls: Bool
    var onDismiss: (() -> Void)?
    @ViewBuilder var sheet: SheetContent
    @State private var covering = false
    @State private var inner = false

    func body(content: Content) -> some View {
        content
            .fullScreenCover(isPresented: $covering) {
                Color.clear
                    .ignoresSafeArea()
                    .sheet(
                        shown: $inner, tall: tall, scrolls: scrolls,
                        onDismiss: {
                            cover(false)
                            DispatchQueue.main.asyncAfter(deadline: .now() + 0.1) { onDismiss?() }
                        }
                    ) { sheet }
                    .environment(\.palette, palette)
                    .presentationBackground(.clear)
                    .onAppear { inner = true }
            }
            .onChange(of: isPresented) { _, now in
                if now { cover(true) } else { inner = false }
            }
            .onChange(of: covering) { _, now in
                // Dismissed from outside, as `Covers` does.
                if !now, inner { inner = false }
            }
            .onChange(of: inner) { _, now in
                if !now && isPresented { isPresented = false }
            }
    }

    private func cover(_ on: Bool) {
        var still = Transaction()
        still.disablesAnimations = true
        withTransaction(still) { covering = on }
    }
}

extension View {
    /// Shows `content` in the app's sheet over the whole window while `isPresented` holds, from a view that does not
    /// fill the screen.
    func liftedSheet<Content: View>(
        shown isPresented: Binding<Bool>, tall: Bool = false, scrolls: Bool = true, onDismiss: (() -> Void)? = nil,
        @ViewBuilder content: () -> Content
    ) -> some View {
        modifier(
            LiftedSheet(
                isPresented: isPresented, tall: tall, scrolls: scrolls, onDismiss: onDismiss, sheet: content))
    }
}
