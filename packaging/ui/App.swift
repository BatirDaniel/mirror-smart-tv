// TV Cast — native macOS window (SwiftUI; Liquid Glass on macOS 26, materials on 14–15)
// over the Rust casting engine. English strings are the localization keys
// (packaging/i18n/<lang>.lproj/Localizable.strings).
import AppKit
import SwiftUI
import UniformTypeIdentifiers

final class AppDelegate: NSObject, NSApplicationDelegate {
    func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool { true }
}

// MARK: - Language switching while the app runs

/// Bundle.main becomes this class: every localized lookup (SwiftUI Text, String(localized:))
/// goes to the .lproj the user picked, so a new language shows at once, without a restart.
final class LocalizedBundle: Bundle, @unchecked Sendable {
    nonisolated(unsafe) static var chosen: Bundle?
    override func localizedString(forKey key: String, value: String?, table tableName: String?) -> String {
        if let b = LocalizedBundle.chosen { return b.localizedString(forKey: key, value: value, table: tableName) }
        return super.localizedString(forKey: key, value: value, table: tableName)
    }
}

@MainActor
final class AppLanguage: ObservableObject {
    static let shared = AppLanguage()
    /// Language the window is shown in ("ro", "zh-Hans"…).
    @Published private(set) var code: String = "en"
    /// The user's pick; nil = follow the system language.
    @Published private(set) var chosen: String?

    private init() {
        object_setClass(Bundle.main, LocalizedBundle.self)
        chosen = (UserDefaults.standard.persistentDomain(forName: Bundle.main.bundleIdentifier ?? "")?["AppleLanguages"] as? [String])?.first
            .flatMap { pref in appLanguages.first { pref.hasPrefix($0.0) }?.0 }
        apply()
    }

    var locale: Locale { Locale(identifier: code) }
    var isRTL: Bool { Locale.Language(identifier: code).characterDirection == .rightToLeft }

    /// Pick a language (nil = system). Saved for the next launch too (AppleLanguages, which also
    /// localizes the system parts: menus, open panels).
    func set(_ new: String?) {
        if let new {
            UserDefaults.standard.set([new], forKey: "AppleLanguages")
        } else {
            UserDefaults.standard.removeObject(forKey: "AppleLanguages")
        }
        chosen = new
        apply()
    }

    private func apply() {
        let available = Bundle.main.localizations.filter { $0 != "Base" }
        // Without a pick: the system's preferred languages (global domain, unaffected by an
        // AppleLanguages value we just removed from the app's own domain).
        let prefs = chosen.map { [$0] }
            ?? (UserDefaults(suiteName: UserDefaults.globalDomain)?.stringArray(forKey: "AppleLanguages") ?? Locale.preferredLanguages)
        let best = available.isEmpty ? (chosen ?? "en") : (Bundle.preferredLocalizations(from: available, forPreferences: prefs).first ?? "en")
        code = best
        LocalizedBundle.chosen = Bundle.main.path(forResource: best, ofType: "lproj").flatMap(Bundle.init(path:))
    }
}

@main
struct TVCastApp: App {
    @NSApplicationDelegateAdaptor(AppDelegate.self) var delegate
    @StateObject private var language = AppLanguage.shared
    @StateObject private var engine = Engine()

    var body: some Scene {
        WindowGroup("TV Cast") {
            ContentView()
                .environmentObject(engine)
                .environmentObject(language)
                .environment(\.locale, language.locale)
                .environment(\.layoutDirection, language.isRTL ? .rightToLeft : .leftToRight)
                .onChange(of: language.code) { _, new in engine.setLanguage(new) }
                .frame(minWidth: 460, idealWidth: 500, minHeight: 640, idealHeight: 760)
                .onAppear { engine.start() }
                .onReceive(NotificationCenter.default.publisher(for: NSApplication.willTerminateNotification)) { _ in
                    engine.shutdown()
                }
        }
        .windowStyle(.hiddenTitleBar)
        .windowResizability(.contentMinSize)
        .defaultSize(width: 500, height: 780)
    }
}

// MARK: - Liquid Glass on macOS 26, classic materials on macOS 14–15

extension View {
    @ViewBuilder
    func glass<S: Shape>(_ shape: S, tint: Color? = nil, interactive: Bool = false) -> some View {
        if #available(macOS 26.0, *) {
            self.glassEffect(Self.makeGlass(tint: tint, interactive: interactive), in: shape)
        } else {
            self.background {
                ZStack {
                    shape.fill(.regularMaterial)
                    if let tint { shape.fill(tint.opacity(0.6)) }
                    shape.stroke(Color.white.opacity(0.10), lineWidth: 1)
                }
            }
        }
    }

    @available(macOS 26.0, *)
    private static func makeGlass(tint: Color?, interactive: Bool) -> Glass {
        var g = Glass.regular
        if let tint { g = g.tint(tint) }
        if interactive { g = g.interactive() }
        return g
    }

    @ViewBuilder
    func glassButton(prominent: Bool = false) -> some View {
        if #available(macOS 26.0, *) {
            if prominent { self.buttonStyle(.glassProminent) } else { self.buttonStyle(.glass) }
        } else {
            if prominent { self.buttonStyle(.borderedProminent) } else { self.buttonStyle(.bordered) }
        }
    }
}

/// Groups glass shapes so they blend on macOS 26; a plain container before.
struct GlassGroup<Content: View>: View {
    var spacing: CGFloat = 10
    @ViewBuilder var content: Content
    var body: some View {
        if #available(macOS 26.0, *) {
            GlassEffectContainer(spacing: spacing) { content }
        } else {
            content
        }
    }
}

// MARK: - Model

enum SourceTab: String, CaseIterable, Identifiable {
    case file, link, screen
    var id: String { rawValue }
    var title: LocalizedStringKey {
        switch self {
        case .file: "File"
        case .link: "Link"
        case .screen: "Screen"
        }
    }
    var symbol: String {
        switch self {
        case .file: "film"
        case .link: "link"
        case .screen: "macwindow.on.rectangle"
        }
    }
}

enum ScreenMode: String, CaseIterable, Identifiable {
    case display, window
    var id: String { rawValue }
    var title: LocalizedStringKey { self == .display ? "Whole screen" : "One window" }
}

/// Languages offered in the app (code, name in that language).
let appLanguages: [(String, String)] = [
    ("en", "English"), ("ro", "Română"), ("ko", "한국어"), ("it", "Italiano"), ("ru", "Русский"),
    ("es", "Español"), ("fr", "Français"), ("de", "Deutsch"), ("uk", "Українська"), ("pl", "Polski"),
    ("ja", "日本語"), ("zh-Hans", "简体中文"), ("pt", "Português"), ("tr", "Türkçe"),
    ("nl", "Nederlands"), ("hu", "Magyar"), ("ar", "العربية"),
]

// MARK: - Main view

struct ContentView: View {
    @EnvironmentObject var engine: Engine
    @State private var tab: SourceTab = .screen
    @State private var fileURL: URL?
    @State private var link = ""
    @State private var convert = false
    @State private var screenMode: ScreenMode = .display
    @State private var displayID: UInt32?
    @State private var windowID: UInt32?
    @State private var crop: CGRect?
    @State private var macAudio = true
    @State private var lowLatency = true
    @State private var dropTargeted = false
    @State private var showConnect = false

    var body: some View {
        ZStack {
            Backdrop()
            ScrollView {
                VStack(spacing: 16) {
                    Header()
                    DeviceBar(showConnect: $showConnect)
                    Picker("Source", selection: $tab) {
                        ForEach(SourceTab.allCases) { t in Label(t.title, systemImage: t.symbol).tag(t) }
                    }
                    .pickerStyle(.segmented)
                    .labelsHidden()
                    .controlSize(.large)

                    Group {
                        switch tab {
                        case .file: filePane
                        case .link: linkPane
                        case .screen: screenPane
                        }
                    }
                    .padding(18)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .glass(.rect(cornerRadius: 24))

                    castButton

                    if engine.session.active {
                        NowPlayingCard()
                            .transition(.move(edge: .bottom).combined(with: .opacity))
                    }
                }
                .padding(.horizontal, 22)
                .padding(.top, 34)
                .padding(.bottom, 12)
                .animation(.spring(duration: 0.35), value: engine.session.active)
                .animation(.spring(duration: 0.3), value: tab)
            }
            .scrollIndicators(.never)
            .safeAreaInset(edge: .bottom) { StatusBar() }
        }
        .sheet(isPresented: $showConnect) { ConnectGuide() }
        .onDrop(of: [.fileURL], isTargeted: $dropTargeted) { providers in
            guard let p = providers.first else { return false }
            _ = p.loadObject(ofClass: URL.self) { url, _ in
                if let url { Task { @MainActor in tab = .file; fileURL = url; castFile() } }
            }
            return true
        }
        .overlay {
            if dropTargeted {
                RoundedRectangle(cornerRadius: 28).strokeBorder(Color.accentColor, lineWidth: 3).padding(8).allowsHitTesting(false)
            }
        }
    }

    // MARK: panes

    private var filePane: some View {
        VStack(alignment: .leading, spacing: 14) {
            Button { pickFile() } label: {
                VStack(spacing: 10) {
                    Image(systemName: fileURL == nil ? "square.and.arrow.down.on.square" : fileSymbol)
                        .font(.system(size: 34, weight: .light))
                        .foregroundStyle(.tint)
                    if let f = fileURL {
                        Text(verbatim: f.lastPathComponent).font(.headline).multilineTextAlignment(.center).lineLimit(2)
                        Text("Click to choose another").font(.subheadline).foregroundStyle(.secondary)
                    } else {
                        Text("Drop a video, song or picture here").font(.headline).multilineTextAlignment(.center)
                        Text("or click to choose a file").font(.subheadline).foregroundStyle(.secondary)
                    }
                }
                .frame(maxWidth: .infinity, minHeight: 150)
                .contentShape(.rect)
            }
            .buttonStyle(.plain)
            .background {
                RoundedRectangle(cornerRadius: 18)
                    .strokeBorder(style: StrokeStyle(lineWidth: 1.5, dash: [6, 5]))
                    .foregroundStyle(.secondary.opacity(0.5))
            }
            Toggle("Always convert (if the TV refuses the file)", isOn: $convert)
                .toggleStyle(.switch).controlSize(.small)
        }
    }

    private var fileSymbol: String {
        guard let ext = fileURL?.pathExtension.lowercased() else { return "doc" }
        if ["mp3", "m4a", "wav", "flac", "aac", "ogg", "opus"].contains(ext) { return "music.note" }
        if ["jpg", "jpeg", "png", "heic", "webp", "gif"].contains(ext) { return "photo" }
        return "film"
    }

    private var linkPane: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text("Video link").font(.headline)
            HStack(spacing: 10) {
                Image(systemName: "link").foregroundStyle(.secondary)
                TextField("https://…", text: $link)
                    .textFieldStyle(.plain)
                    .onSubmit { castNow() }
            }
            .padding(.horizontal, 14).padding(.vertical, 11)
            .glass(.capsule)
            Text("A direct link (.mp4, .m3u8) or a page with a video (YouTube, Vimeo…).")
                .font(.subheadline).foregroundStyle(.secondary)
            if !engine.hasYtdlp {
                Label("For web pages, install yt-dlp: brew install yt-dlp", systemImage: "info.circle")
                    .font(.footnote).foregroundStyle(.orange)
            }
            Toggle("Always convert", isOn: $convert).toggleStyle(.switch).controlSize(.small)
        }
    }

    private var screenPane: some View {
        VStack(alignment: .leading, spacing: 14) {
            Picker("What to send", selection: $screenMode) {
                ForEach(ScreenMode.allCases) { Text($0.title).tag($0) }
            }
            .pickerStyle(.segmented).labelsHidden()

            if let e = engine.captureError {
                PermissionNotice(text: e)
            } else if screenMode == .display {
                if engine.displays.count > 1 {
                    Picker("Display", selection: $displayID) {
                        ForEach(Array(engine.displays.enumerated()), id: \.element.id) { i, d in
                            Text("Screen \(i + 1)").tag(Optional(d.id))
                        }
                    }
                }
                if let d = currentDisplay {
                    AreaPicker(display: d, crop: $crop)
                }
                Label("Follows the active desktop: when you swipe left or right on the Mac, the TV shows the new desktop too.",
                      systemImage: "rectangle.2.swap")
                    .font(.footnote).foregroundStyle(.secondary)
            } else {
                WindowGrid(selection: $windowID)
            }

            Divider().opacity(0.5)
            Toggle(isOn: $macAudio) {
                Label("Mac sound", systemImage: "speaker.wave.2.fill")
            }
            Toggle(isOn: $lowLatency) {
                VStack(alignment: .leading, spacing: 1) {
                    Label("Low latency", systemImage: "bolt.fill")
                    Text(lowLatency ? "1280×720 · about 1 s delay on the TV" : "1920×1080 · better quality, more network load")
                        .font(.caption).foregroundStyle(.secondary)
                    if selectedIsCast {
                        Text("Google Cast shows the screen with a few seconds of delay.")
                            .font(.caption).foregroundStyle(.secondary)
                    }
                }
            }
        }
        .toggleStyle(.switch)
        .onAppear {
            if engine.displays.isEmpty && !engine.captureLoading { engine.loadCaptureList() }
        }
    }

    private var selectedIsCast: Bool {
        engine.devices.first { $0.key == engine.selectedDevice }?.isCast ?? false
    }

    private var currentDisplay: CapDisplay? {
        engine.displays.first { $0.id == displayID } ?? engine.displays.first
    }

    // MARK: cast

    private var castButton: some View {
        Button { castNow() } label: {
            Label(castTitle, systemImage: "play.tv.fill")
                .font(.title3.weight(.semibold))
                .frame(maxWidth: .infinity)
                .padding(.vertical, 6)
        }
        .glassButton(prominent: true)
        .controlSize(.extraLarge)
        .disabled(!canCast)
        .keyboardShortcut(.defaultAction)
    }

    private var castTitle: LocalizedStringKey {
        switch tab {
        case .file, .link: "Send to TV"
        case .screen:
            screenMode == .window ? "Send window" : (crop == nil ? "Start mirroring" : "Send selected area")
        }
    }

    private var canCast: Bool {
        guard !engine.busy, engine.selectedDevice != nil, !engine.engineStopped else { return false }
        switch tab {
        case .file: return fileURL != nil
        case .link: return !link.trimmingCharacters(in: .whitespaces).isEmpty
        case .screen:
            if engine.captureError != nil { return false }
            return screenMode == .display ? currentDisplay != nil : windowID != nil
        }
    }

    private func castNow() {
        guard canCast else { return }
        switch tab {
        case .file: castFile()
        case .link:
            engine.cast(source: ["type": "url", "url": link.trimmingCharacters(in: .whitespaces), "convert": convert], macAudio: macAudio, lowLatency: lowLatency)
        case .screen:
            if screenMode == .display, let d = currentDisplay {
                var src: [String: Any] = ["type": "display", "id": d.id, "width": d.width, "height": d.height]
                if let c = crop { src["crop"] = [c.minX, c.minY, c.width, c.height] }
                engine.cast(source: src, macAudio: macAudio, lowLatency: lowLatency)
            } else if let id = windowID, let w = engine.windows.first(where: { $0.id == id }) {
                engine.cast(source: ["type": "window", "id": id, "title": "\(w.app) — \(w.label)"], macAudio: macAudio, lowLatency: lowLatency)
            }
        }
    }

    private func castFile() {
        guard let u = fileURL else { return }
        engine.cast(source: ["type": "file", "path": u.path, "convert": convert], macAudio: macAudio, lowLatency: lowLatency)
    }

    private func pickFile() {
        let p = NSOpenPanel()
        p.allowedContentTypes = [.movie, .video, .audio, .image, .mpeg4Movie, .quickTimeMovie]
        p.allowsOtherFileTypes = true
        p.canChooseDirectories = false
        if p.runModal() == .OK { fileURL = p.url }
    }
}

// MARK: - pieces

/// Soft color under the translucent window so the glass has something to refract.
struct Backdrop: View {
    var body: some View {
        ZStack {
            Rectangle().fill(.background)
            Circle().fill(Color.blue.opacity(0.22)).frame(width: 420).blur(radius: 120).offset(x: -170, y: -260)
            Circle().fill(Color.purple.opacity(0.18)).frame(width: 380).blur(radius: 120).offset(x: 190, y: 40)
            Circle().fill(Color.cyan.opacity(0.14)).frame(width: 360).blur(radius: 120).offset(x: -120, y: 360)
        }
        .ignoresSafeArea()
    }
}

struct Header: View {
    @EnvironmentObject var language: AppLanguage

    var body: some View {
        HStack(spacing: 14) {
            Image(systemName: "tv.and.mediabox.fill")
                .font(.system(size: 24, weight: .medium))
                .foregroundStyle(.tint)
                .frame(width: 52, height: 52)
                .glass(.circle, tint: .accentColor.opacity(0.25))
            VStack(alignment: .leading, spacing: 2) {
                Text(verbatim: "TV Cast").font(.largeTitle.weight(.bold))
                Text("Videos, links and your Mac screen on the TV")
                    .font(.subheadline).foregroundStyle(.secondary)
            }
            Spacer()
            Menu {
                Button {
                    language.set(nil)
                } label: {
                    if language.chosen == nil { Label("System language", systemImage: "checkmark") } else { Text("System language") }
                }
                Divider()
                ForEach(appLanguages, id: \.0) { code, name in
                    Button { language.set(code) } label: {
                        if code == language.chosen { Label(name, systemImage: "checkmark") } else { Text(verbatim: name) }
                    }
                }
            } label: {
                Image(systemName: "globe").font(.title3)
            }
            .menuStyle(.button)
            .buttonStyle(.plain)
            .frame(width: 36, height: 36)
            .glass(.circle, interactive: true)
            .help(Text("Language"))
        }
    }
}

struct DeviceBar: View {
    @EnvironmentObject var engine: Engine
    @Binding var showConnect: Bool

    var body: some View {
        GlassGroup(spacing: 10) {
            HStack(spacing: 10) {
                Menu {
                    ForEach(engine.devices) { d in
                        Button {
                            engine.selectedDevice = d.key
                        } label: {
                            if d.key == engine.selectedDevice {
                                Label("\(d.name) · \(d.ip)", systemImage: "checkmark")
                            } else {
                                Label { Text(verbatim: "\(d.name) · \(d.ip)") } icon: { Image(systemName: d.symbol) }
                            }
                        }
                    }
                    if engine.devices.isEmpty { Text("No TV found") }
                    Divider()
                    Button("Other ways to connect…") { showConnect = true }
                } label: {
                    HStack(spacing: 10) {
                        Image(systemName: engine.devices.isEmpty ? "tv.slash" : (current?.symbol ?? "tv"))
                            .font(.title3)
                            .foregroundStyle(engine.devices.isEmpty ? Color.secondary : Color.green)
                        VStack(alignment: .leading, spacing: 1) {
                            if let c = current {
                                Text(verbatim: c.name).font(.headline)
                                Group {
                                    if c.isCast {
                                        Text("Google Cast") + Text(verbatim: " · \(c.model) · \(c.ip)")
                                    } else {
                                        Text(verbatim: "\(c.model) · \(c.ip)")
                                    }
                                }
                                .font(.caption).foregroundStyle(.secondary).lineLimit(1)
                            } else {
                                Text(engine.scanning ? "Looking for TVs…" : "No TV").font(.headline)
                                Text("Turn the TV on and connect it to the Mac").font(.caption).foregroundStyle(.secondary).lineLimit(1)
                            }
                        }
                        Spacer()
                        Image(systemName: "chevron.up.chevron.down").font(.caption).foregroundStyle(.secondary)
                    }
                    .padding(.horizontal, 16).padding(.vertical, 10)
                    .contentShape(.capsule)
                }
                .menuStyle(.button)
                .buttonStyle(.plain)
                .glass(.capsule, interactive: true)

                Button {
                    engine.discover()
                } label: {
                    Group {
                        if engine.scanning { ProgressView().controlSize(.small) } else { Image(systemName: "arrow.clockwise") }
                    }
                    .frame(width: 22, height: 22)
                }
                .glassButton()
                .buttonBorderShape(.circle)
                .controlSize(.large)
                .help(Text("Search again"))
                .disabled(engine.scanning)

                Button { showConnect = true } label: {
                    Image(systemName: "point.3.connected.trianglepath.dotted").frame(width: 22, height: 22)
                }
                .glassButton()
                .buttonBorderShape(.circle)
                .controlSize(.large)
                .help(Text("Ways to connect"))
            }
        }
    }

    var current: TVDevice? { engine.devices.first { $0.key == engine.selectedDevice } }
}

/// How the Mac can reach a TV: router, cable, the Mac's own hotspot, by IP, AirPlay, HDMI.
struct ConnectGuide: View {
    @EnvironmentObject var engine: Engine
    @Environment(\.dismiss) private var dismiss
    @State private var ip = ""

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack {
                Text("Ways to connect").font(.title2.weight(.bold))
                Spacer()
                Button("Done") { dismiss() }.glassButton().keyboardShortcut(.cancelAction)
            }
            .padding(20)
            ScrollView {
                VStack(alignment: .leading, spacing: 14) {
                    if !engine.interfaces.isEmpty {
                        HStack(spacing: 8) {
                            Image(systemName: "network").foregroundStyle(.secondary)
                            Text("This Mac:").font(.subheadline.weight(.semibold))
                            ForEach(engine.interfaces) { n in
                                Text(verbatim: n.ip).font(.caption.monospaced())
                                    .padding(.horizontal, 8).padding(.vertical, 3)
                                    .glass(.capsule, tint: n.kind == "network" ? nil : .green.opacity(0.25))
                            }
                        }
                    }
                    way("wifi.router", "Same Wi‑Fi network",
                        "The usual way: the Mac and the TV on the same router. No internet needed, only the local network.")
                    way("cable.connector", "Network cable, Mac ↔ TV",
                        "Connect the TV's LAN port to the Mac (USB‑C Ethernet adapter). Turn on Internet Sharing for the Ethernet port so the TV gets an address, then search again. No router or Wi‑Fi needed.") {
                        Button("Open Sharing settings") { openSharing() }.glassButton()
                    }
                    way("personalhotspot", "The Mac's own Wi‑Fi",
                        "Turn on Internet Sharing to Wi‑Fi: the Mac creates its own network. Connect the TV to it from the TV's network settings, then search again.") {
                        Button("Open Sharing settings") { openSharing() }.glassButton()
                    }
                    way("number", "Add a TV by its IP address",
                        "If the TV is not found automatically (guest networks, some hotspots), type the address shown in the TV's network settings.") {
                        HStack {
                            TextField("192.168.1.20", text: $ip)
                                .textFieldStyle(.plain)
                                .padding(.horizontal, 12).padding(.vertical, 8)
                                .glass(.capsule)
                                .onSubmit { add() }
                            Button("Add") { add() }.glassButton(prominent: true).disabled(ip.isEmpty || engine.busy)
                        }
                    }
                    way("airplayvideo", "AirPlay TVs",
                        "Apple TV and many Samsung, LG, Sony and Vizio TVs from 2019 on have AirPlay. For them, macOS Screen Mirroring (Control Center → Screen Mirroring) gives the lowest delay.") {
                        if engine.airplay.isEmpty {
                            Text("No AirPlay receiver found on this network.").font(.caption).foregroundStyle(.secondary)
                        } else {
                            VStack(alignment: .leading, spacing: 4) {
                                ForEach(engine.airplay, id: \.self) { n in
                                    Label { Text(verbatim: n) } icon: { Image(systemName: "airplayvideo") }.font(.callout)
                                }
                            }
                        }
                    }
                    way("cable.coaxial", "HDMI cable — no delay",
                        "A USB‑C to HDMI cable turns the TV into a second display with zero delay. No app needed.")
                }
                .padding([.horizontal, .bottom], 20)
            }
        }
        .frame(width: 480, height: 640)
        .onAppear {
            engine.loadNetwork()
            engine.browseAirPlay()
        }
    }

    @ViewBuilder
    private func way(_ symbol: String, _ title: LocalizedStringKey, _ text: LocalizedStringKey, @ViewBuilder extra: () -> some View = { EmptyView() }) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            Label(title, systemImage: symbol).font(.headline)
            Text(text).font(.subheadline).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
            extra()
        }
        .padding(14)
        .frame(maxWidth: .infinity, alignment: .leading)
        .glass(.rect(cornerRadius: 18))
    }

    private func add() {
        let v = ip.trimmingCharacters(in: .whitespaces)
        guard !v.isEmpty else { return }
        engine.addDevice(ip: v)
    }

    private func openSharing() {
        NSWorkspace.shared.open(URL(string: "x-apple.systempreferences:com.apple.Sharing-Settings.extension")!)
    }
}

struct PermissionNotice: View {
    @EnvironmentObject var engine: Engine
    let text: String
    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            Label("Permission needed", systemImage: "lock.shield").font(.headline).foregroundStyle(.orange)
            Text(verbatim: text).font(.subheadline).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
            HStack {
                Button("Open Settings") {
                    NSWorkspace.shared.open(URL(string: "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture")!)
                }
                .glassButton()
                Button("Try again") { engine.loadCaptureList() }.glassButton()
            }
        }
    }
}

/// Live preview of a display; drag on it to send only an area.
struct AreaPicker: View {
    let display: CapDisplay
    @Binding var crop: CGRect?
    @StateObject private var live = LivePreview()
    @State private var dragStart: CGPoint?

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            GeometryReader { geo in
                let size = geo.size
                ZStack(alignment: .topLeading) {
                    if let image = live.image {
                        Image(decorative: image, scale: 1).resizable().aspectRatio(contentMode: .fill)
                            .frame(width: size.width, height: size.height)
                    } else {
                        Rectangle().fill(.quaternary)
                        ProgressView().frame(width: size.width, height: size.height)
                    }
                    if let c = crop {
                        let r = CGRect(x: c.minX * size.width, y: c.minY * size.height, width: c.width * size.width, height: c.height * size.height)
                        Path { p in
                            p.addRect(CGRect(origin: .zero, size: size))
                            p.addRect(r)
                        }
                        .fill(.black.opacity(0.55), style: FillStyle(eoFill: true))
                        RoundedRectangle(cornerRadius: 4)
                            .strokeBorder(Color.accentColor, lineWidth: 2)
                            .frame(width: r.width, height: r.height)
                            .offset(x: r.minX, y: r.minY)
                    }
                }
                .clipShape(.rect(cornerRadius: 14))
                .contentShape(.rect)
                .gesture(
                    DragGesture(minimumDistance: 4)
                        .onChanged { g in
                            if dragStart == nil { dragStart = g.startLocation }
                            let a = norm(g.startLocation, size), b = norm(g.location, size)
                            let r = CGRect(x: min(a.x, b.x), y: min(a.y, b.y), width: abs(a.x - b.x), height: abs(a.y - b.y))
                            if r.width > 0.03 && r.height > 0.03 { crop = r }
                        }
                        .onEnded { _ in dragStart = nil }
                )
                .onHover { inside in
                    if inside { NSCursor.crosshair.push() } else { NSCursor.pop() }
                }
            }
            .aspectRatio(CGFloat(max(display.width, 1)) / CGFloat(max(display.height, 1)), contentMode: .fit)

            HStack(spacing: 8) {
                chip("Whole screen", nil)
                chip("Left", CGRect(x: 0, y: 0, width: 0.5, height: 1))
                chip("Right", CGRect(x: 0.5, y: 0, width: 0.5, height: 1))
                Spacer()
                Label("Live", systemImage: "dot.radiowaves.left.and.right")
                    .font(.caption.weight(.semibold)).foregroundStyle(.red)
                    .symbolEffect(.pulse)
            }
            Text(crop == nil ? "Drag on the picture to send only part of the screen." : "Only the bright area goes to the TV. Drag again to change it.")
                .font(.footnote).foregroundStyle(.secondary)
        }
        .task(id: display.id) { await live.start(display: display.id, maxWidth: 900) }
        .onDisappear { Task { await live.stop() } }
    }

    private func chip(_ title: LocalizedStringKey, _ r: CGRect?) -> some View {
        Button(title) { crop = r }
            .glassButton()
            .controlSize(.small)
            .tint(crop == r ? .accentColor : nil)
    }

    private func norm(_ p: CGPoint, _ s: CGSize) -> CGPoint {
        CGPoint(x: min(max(p.x / max(s.width, 1), 0), 1), y: min(max(p.y / max(s.height, 1), 0), 1))
    }
}

/// Window thumbnails, like the macOS share picker.
struct WindowGrid: View {
    @EnvironmentObject var engine: Engine
    @Binding var selection: UInt32?
    @State private var thumbs: [UInt32: NSImage] = [:]

    private let columns = [GridItem(.flexible(), spacing: 12), GridItem(.flexible(), spacing: 12)]

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack {
                Text("Choose the window").font(.headline)
                Spacer()
                if engine.captureLoading { ProgressView().controlSize(.small) }
                Button { engine.loadCaptureList() } label: { Image(systemName: "arrow.clockwise") }
                    .glassButton().buttonBorderShape(.circle).controlSize(.small).help(Text("Reload the list"))
            }
            if engine.windows.isEmpty && !engine.captureLoading {
                Text("No windows found.").foregroundStyle(.secondary)
            }
            LazyVGrid(columns: columns, spacing: 12) {
                ForEach(engine.windows) { w in
                    WindowCard(window: w, image: thumbs[w.id], selected: selection == w.id)
                        .onTapGesture { if w.onScreen { selection = w.id } }
                }
            }
            Label("Windows on another desktop can't be sent live; use “Whole screen” for them.",
                  systemImage: "info.circle")
                .font(.footnote).foregroundStyle(.secondary)
        }
        .task(id: engine.windows.map(\.id)) {
            if let s = selection, !engine.windows.contains(where: { $0.id == s && $0.onScreen }) { selection = nil }
            // Thumbnails follow what happens in the windows.
            while !Task.isCancelled {
                thumbs = await Shots.windows(engine.windows.filter(\.onScreen).map(\.id), maxWidth: 220)
                try? await Task.sleep(for: .milliseconds(1500))
            }
        }
    }
}

struct WindowCard: View {
    let window: CapWindow
    let image: NSImage?
    let selected: Bool

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            ZStack {
                RoundedRectangle(cornerRadius: 10).fill(.quaternary.opacity(0.6))
                if let image {
                    Image(nsImage: image).resizable().aspectRatio(contentMode: .fit).padding(4)
                } else {
                    Image(systemName: window.onScreen ? "macwindow" : "rectangle.on.rectangle.slash")
                        .font(.title).foregroundStyle(.secondary)
                }
            }
            .frame(height: 96)
            HStack(spacing: 6) {
                if let icon = Shots.appIcon(window.app) {
                    Image(nsImage: icon).resizable().frame(width: 18, height: 18)
                }
                VStack(alignment: .leading, spacing: 0) {
                    Text(verbatim: window.app).font(.caption.weight(.semibold)).lineLimit(1)
                    if window.onScreen {
                        Text(verbatim: window.label).font(.caption2).foregroundStyle(.secondary).lineLimit(1)
                    } else {
                        Text("on another desktop").font(.caption2).foregroundStyle(.secondary).lineLimit(1)
                    }
                }
            }
        }
        .padding(8)
        .glass(.rect(cornerRadius: 16), tint: selected ? .accentColor.opacity(0.35) : nil, interactive: true)
        .overlay {
            RoundedRectangle(cornerRadius: 16).strokeBorder(selected ? Color.accentColor : .clear, lineWidth: 2)
        }
        .opacity(window.onScreen ? 1 : 0.45)
        .contentShape(.rect)
    }
}

struct NowPlayingCard: View {
    @EnvironmentObject var engine: Engine
    @State private var seekValue: Double = 0
    @State private var seeking = false
    @State private var volume: Double = 0
    @State private var volumeEditing = false

    var s: SessionInfo { engine.session }

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            HStack(alignment: .top) {
                VStack(alignment: .leading, spacing: 3) {
                    Text("Now on TV").font(.caption.weight(.semibold)).foregroundStyle(.secondary).textCase(.uppercase)
                    Text(verbatim: s.title).font(.title3.weight(.semibold)).lineLimit(1)
                    Text(verbatim: s.device).font(.subheadline).foregroundStyle(.secondary)
                }
                Spacer()
                StateBadge(state: s.state, live: s.live)
            }

            if s.canSeek, let d = s.duration, d > 0 {
                VStack(spacing: 4) {
                    Slider(value: $seekValue, in: 0...d) { editing in
                        seeking = editing
                        if !editing { engine.seek(seekValue) }
                    }
                    HStack {
                        Text(verbatim: fmt(seeking ? seekValue : s.position)); Spacer(); Text(verbatim: fmt(d))
                    }
                    .font(.caption.monospacedDigit()).foregroundStyle(.secondary)
                }
            } else if s.kind != "image" {
                HStack(spacing: 6) {
                    Text(verbatim: fmt(s.position))
                    if s.live { Text("· live") }
                }
                .font(.callout.monospacedDigit()).foregroundStyle(.secondary)
            }

            GlassGroup(spacing: 12) {
                HStack(spacing: 12) {
                    if s.kind != "image" {
                        Button {
                            s.state == "PAUSED_PLAYBACK" ? engine.resume() : engine.pause()
                        } label: {
                            Image(systemName: s.state == "PAUSED_PLAYBACK" ? "play.fill" : "pause.fill").frame(width: 24, height: 24)
                        }
                        .glassButton().buttonBorderShape(.circle).controlSize(.large)
                        .help(Text(s.state == "PAUSED_PLAYBACK" ? "Resume" : "Pause"))
                    }
                    Button { engine.stop() } label: {
                        Image(systemName: "stop.fill").frame(width: 24, height: 24)
                    }
                    .glassButton().buttonBorderShape(.circle).controlSize(.large)
                    .help(Text("Stop"))

                    if s.volume != nil {
                        HStack(spacing: 8) {
                            Image(systemName: "speaker.fill").foregroundStyle(.secondary)
                            Slider(value: $volume, in: 0...100) { editing in
                                volumeEditing = editing
                                if !editing { engine.setVolume(Int(volume)) }
                            }
                            Image(systemName: "speaker.wave.3.fill").foregroundStyle(.secondary)
                        }
                        .padding(.horizontal, 14).padding(.vertical, 9)
                        .glass(.capsule)
                    }
                }
            }
        }
        .padding(18)
        .glass(.rect(cornerRadius: 24))
        .onAppear { sync() }
        .onChange(of: engine.session) { _, _ in sync() }
    }

    private func sync() {
        if !seeking { seekValue = min(s.position, s.duration ?? s.position) }
        if !volumeEditing, let v = s.volume { volume = Double(v) }
    }

    private func fmt(_ t: Double) -> String {
        let x = Int(max(t, 0))
        return x >= 3600 ? String(format: "%d:%02d:%02d", x / 3600, (x / 60) % 60, x % 60) : String(format: "%d:%02d", x / 60, x % 60)
    }
}

struct StateBadge: View {
    let state: String
    let live: Bool
    var body: some View {
        let (text, color, symbol): (LocalizedStringKey, Color, String) = switch state {
        case "PLAYING": (live ? "LIVE" : "Playing", live ? .red : .green, live ? "dot.radiowaves.left.and.right" : "play.fill")
        case "PAUSED_PLAYBACK": ("Paused", .orange, "pause.fill")
        case "TRANSITIONING": ("Loading", .blue, "hourglass")
        case "STOPPED", "NO_MEDIA_PRESENT": ("Stopped", .gray, "stop.fill")
        default: ("…", .gray, "ellipsis")
        }
        Label(text, systemImage: symbol)
            .font(.caption.weight(.bold))
            .foregroundStyle(color)
            .padding(.horizontal, 10).padding(.vertical, 5)
            .glass(.capsule, tint: color.opacity(0.2))
            .symbolEffect(.pulse, isActive: state == "TRANSITIONING" || (live && state == "PLAYING"))
    }
}

struct StatusBar: View {
    @EnvironmentObject var engine: Engine
    var body: some View {
        HStack(spacing: 8) {
            if engine.busy || engine.scanning { ProgressView().controlSize(.small) }
            if engine.statusError { Image(systemName: "exclamationmark.triangle.fill").foregroundStyle(.orange) }
            Group {
                if engine.statusText.isEmpty { Text("Ready") } else { Text(verbatim: engine.statusText) }
            }
            .font(.caption)
            .foregroundStyle(engine.statusError ? Color.primary : Color.secondary)
            .lineLimit(3)
            .textSelection(.enabled)
            Spacer()
            Button {
                let log = FileManager.default.homeDirectoryForCurrentUser.appendingPathComponent("Library/Logs/TVCast.log")
                NSWorkspace.shared.open(log)
            } label: { Image(systemName: "doc.text.magnifyingglass") }
            .buttonStyle(.borderless).help(Text("Open the log"))
        }
        .padding(.horizontal, 16).padding(.vertical, 10)
        .glass(.capsule)
        .padding(.horizontal, 14).padding(.bottom, 10)
    }
}
