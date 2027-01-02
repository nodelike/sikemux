import SwiftUI
import UIKit

@main
struct SikemuxApp: App {
    @UIApplicationDelegateAdaptor(AppDelegate.self) private var delegate

    init() {
        Hub.shared.deviceResolver = ServerRegistry.shared
        CrashReports.shared.start()
        DictateOpening.open = { core, project in
            Router.shared.openDictate(core: core, project: project, source: "app_intent")
        }
    }

    var body: some Scene {
        WindowGroup {
            RootView()
                .environment(\.palette, .standard)
                .preferredColorScheme(.dark)
                .onOpenURL { Router.shared.open($0) }
        }
    }
}

/// The screens, once the account and the paired hosts are known.
struct RootView: View {
    @Environment(\.palette) private var palette
    @Environment(\.scenePhase) private var scene
    @Bindable private var router = Router.shared
    private let account = Account.shared
    private let registry = ServerRegistry.shared
    private let hub = Hub.shared
    private let session = AccountSession.shared
    private let fold = Fold.shared
    private let lock = Lock.shared
    private let network = Network.shared

    var body: some View {
        ZStack {
            palette.ground.ignoresSafeArea()
            if let required = network.updateRequired {
                UpdateRequiredScreen(required: required)
            } else {
                VStack(spacing: 0) {
                    if let call = VoiceStore.shared.call, call.minimized {
                        VoiceMinimizedBar(
                            call: call,
                            onOpen: VoiceStore.shared.restoreCall,
                            onToggleMute: VoiceStore.shared.toggleMute,
                            onEnd: VoiceStore.shared.endCall
                        )
                        .padding(.horizontal, 12)
                        .padding(.vertical, 8)
                        .background(look(call).ground.ignoresSafeArea(edges: .top))
                        .environment(\.palette, look(call))
                        .transition(.move(edge: .top).combined(with: .opacity))
                    }
                    screens
                }
            }
        }
        .fullScreenCover(
            isPresented: Binding(
                get: { VoiceStore.shared.call.map { !$0.minimized } ?? false },
                set: { if !$0 { VoiceStore.shared.minimizeCall() } }
            )
        ) {
            if let call = VoiceStore.shared.call {
                VoiceCallSheet(
                    call: call,
                    onBargeIn: VoiceStore.shared.bargeIn,
                    onToggleMute: VoiceStore.shared.toggleMute,
                    onToggleCaptions: VoiceStore.shared.toggleCaptions,
                    onMinimize: VoiceStore.shared.minimizeCall,
                    onEnd: VoiceStore.shared.endCall
                )
                .environment(\.palette, look(call))
                .preferredColorScheme(look(call).isLight ? .light : .dark)
            }
        }
        .sheet(shown: Bindable(VoiceStore.shared).settingsShown, tall: true) {
            VoiceSettingsSheet()
        }
        .asksAboutInvites(when: settled && (!signedIn || lock.opened))
        .notificationsOffer()
        .quickDictation(
            signedIn: signedIn, ready: signedIn && lock.opened && lock.phase == .open && hub.loaded, settled: settled
        )
        .accessibilityHidden(covered)
        .overlay { if covered { LockCover() } }
        .showsToasts()
        .alert("New device on your account", isPresented: newDeviceShown, presenting: session.newDevice) { device in
            Button("Keep", role: .cancel) {}
            Button("Remove", role: .destructive) { session.remove(device) }
        } message: { device in
            Text(device.name)
        }
        .alert("Couldn't remove it", isPresented: removeFailed, presenting: session.removeProblem) { _ in
            Button("OK", role: .cancel) {}
        } message: { problem in
            Text(problem)
        }
        .onChange(of: account.state, initial: true) { _, state in
            session.follow(account.userId)
            registry.syncSnapshot()
            CrashReports.shared.follow(account: account.userId)
            if state != .loading { lock.follow(signedIn: signedIn) }
        }
        .onChange(of: registry.hasSignedInServer) { _, signedIn in
            if account.state != .loading { lock.follow(signedIn: account.isSignedIn || signedIn) }
        }
        .onChange(of: scene) { _, phase in
            VoiceStore.shared.setAppActive(phase == .active)
            if phase == .active {
                registry.foregroundAll()
            } else if phase == .background {
                registry.backgroundAll()
                VoiceStore.shared.handleBackground()
            }
        }
        .onChange(of: network.updateRequired) { _, required in
            if required != nil { registry.goOfflineAll() }
        }
        .task {
            ShareExtension.deleteSharedKeys()
            Task { _ = await Network.shared.relays() }
            await account.load()
            await registry.loadAll()
            await hub.reloadDevices()
            #if DEBUG
                if let url = Showcase.opening { Router.shared.open(url) }
            #endif
        }
        .task(id: signedIn) {
            guard signedIn else { return }
            ShareExtension.signIn()
            Glances.signIn()
            try? await Notify.shared.syncPushToken()
        }
    }

    private var signedIn: Bool { account.isSignedIn || registry.hasSignedInServer }

    /// The lock hides the app, its sheets too; before the first unlock `screens` asks by itself.
    private var covered: Bool { signedIn && lock.opened && lock.phase != .open }

    private var settled: Bool { account.state != .loading || registry.hasSignedInServer }

    @ViewBuilder
    private var screens: some View {
        if !settled {
            EmptyView()
        } else if !signedIn {
            if let farewell = session.farewell {
                FarewellScreen(farewell: farewell)
            } else {
                NavigationStack(path: $router.entry) {
                    WelcomeScreen()
                        .navigationDestination(for: Route.self) { ScreenFor(route: $0) }
                }
            }
        } else {
            if !lock.opened {
                if lock.on { LockScreen() }
            } else {
                if account.isSignedIn && fold.gate != .open {
                    FoldScreen(gate: fold.gate)
                } else if account.isSignedIn, case .deleting(let deletesAt) = session.status {
                    RestoreAccountScreen(deletesAt: deletesAt)
                } else if hub.loaded {
                    NavigationStack(path: $router.path) {
                        HomeScreen()
                            .navigationDestination(for: Route.self) { ScreenFor(route: $0) }
                    }
                    .overlay {
                        Color.clear
                            .allowsHitTesting(false)
                            .sheet(shown: $router.settingsShown, tall: true, scrolls: false, inset: 0) {
                                SettingsPages(shown: $router.settingsShown)
                            }
                            .environment(\.palette, router.settingsLook)
                    }
                }
            }
        }
    }

    private var removeFailed: Binding<Bool> {
        Binding(get: { session.removeProblem != nil }, set: { if !$0 { session.removeProblem = nil } })
    }

    /// The look of the host a call runs on.
    private func look(_ call: VoiceCallSessionState) -> Palette {
        HostLook.palette(Hub.shared.live(call.core), Hub.shared.device(call.core))
    }

    private var newDeviceShown: Binding<Bool> {
        Binding(get: { session.newDevice != nil }, set: { if !$0 { session.newDevice = nil } })
    }
}

/// The screen each route opens.
struct ScreenFor: View {
    let route: Route

    var body: some View {
        switch route {
        case .device(let core, let tab): HostScoped(core: core) { DeviceScreen(core: core, linkedTab: tab) }
        case .chat(let core, let agent):
            HostScoped(core: core) { ChatScreen(core: core, agentId: agent) }
        case .terminal(let core, let session, let title):
            HostScoped(core: core) { TerminalScreen(core: core, session: session, title: title) }
        case .call(let core, let call): HostScoped(core: core) { CallScreen(core: core, id: call) }
        case .artifact(let core, let id, let title):
            HostScoped(core: core) { ArtifactScreen(core: core, id: id, initialTitle: title) }
        case .newChat(let core, let project, let launcher):
            NewChatScreen(core: core, project: project, launcher: launcher)
        case .pairing(let core): HostScoped(core: core) { PairingScreen(core: core) }
        case .hostSignIn(let code, let serverOrigin):
            HostSignInScreen(code: code, serverOrigin: serverOrigin)
        case .deleteAccount: DeleteAccountScreen()
        case .share:
            if Hub.shared.devices.count == 1, let only = Hub.shared.devices.first {
                HostScoped(core: only.core) { SharedChatScreen() }
            } else {
                SharedChatScreen()
            }
        case .servers: ServersScreen()
        case .signIn(let email): SignInScreen(email: email ?? "")
        }
    }
}

/// With the navigation bar hidden, UIKit stops the swipe back; this keeps it, from anywhere on the screen.
// swift-format-ignore: AvoidRetroactiveConformances
extension UINavigationController: @retroactive UIGestureRecognizerDelegate {
    override open func viewDidLoad() {
        super.viewDidLoad()
        interactivePopGestureRecognizer?.delegate = self
        if #available(iOS 26, *) { interactiveContentPopGestureRecognizer?.delegate = self }
    }

    public func gestureRecognizerShouldBegin(_ gestureRecognizer: UIGestureRecognizer) -> Bool {
        viewControllers.count > 1
    }
}
