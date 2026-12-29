// Talks to the Rust engine (`tvcast ui-server`): JSON lines on stdin/stdout.
import AppKit
import Foundation
import Network
import ScreenCaptureKit
import SwiftUI
import CoreImage
import CoreMedia

struct TVDevice: Identifiable, Hashable {
    let key: String
    let name: String
    let ip: String
    let model: String
    /// "dlna" or "cast" (Google Cast: Chromecast, Google TV, Android TV).
    var type: String = "dlna"
    var id: String { key }
    var isCast: Bool { type == "cast" }
    var symbol: String { isCast ? "tv.and.mediabox" : "tv" }
}

struct CapDisplay: Identifiable, Hashable {
    let id: UInt32
    let name: String
    let width: Int
    let height: Int
}

struct CapWindow: Identifiable, Hashable {
    let id: UInt32
    let app: String
    let title: String
    let width: Int
    let height: Int
    let onScreen: Bool
    var label: String { title.isEmpty ? app : title }
}

struct NetLink: Identifiable, Hashable {
    let name: String
    let ip: String
    let kind: String
    var id: String { name + ip }
}

struct SessionInfo: Equatable {
    var active = false
    var title = ""
    var device = ""
    var deviceType = "dlna"
    var state = ""
    var position: Double = 0
    var duration: Double?
    var canSeek = false
    var live = false
    var kind = "video"
    var volume: Int?
}

/// Splits the engine's stdout into lines off the main thread.
private final class LineBuffer: @unchecked Sendable {
    private var data = Data()
    private let lock = NSLock()
    func append(_ chunk: Data) -> [String] {
        lock.lock()
        defer { lock.unlock() }
        data.append(chunk)
        var lines: [String] = []
        while let nl = data.firstIndex(of: 0x0A) {
            let line = data[data.startIndex..<nl]
            data.removeSubrange(data.startIndex...nl)
            if let s = String(data: line, encoding: .utf8), !s.isEmpty { lines.append(s) }
        }
        return lines
    }
}

@MainActor
final class Engine: ObservableObject {
    @Published var devices: [TVDevice] = []
    @Published var scanning = false
    @Published var selectedDevice: String?
    @Published var displays: [CapDisplay] = []
    @Published var windows: [CapWindow] = []
    @Published var captureError: String?
    @Published var captureLoading = false
    @Published var statusText = ""
    @Published var statusError = false
    @Published var busy = false
    @Published var session = SessionInfo()
    @Published var hasFFmpeg = true
    @Published var hasYtdlp = true
    @Published var hasHelper = true
    @Published var engineStopped = false
    @Published var interfaces: [NetLink] = []
    @Published var airplay: [String] = []
    private var airplayBrowser: NWBrowser?

    private var process: Process?
    private var input: FileHandle?

    static var engineURL: URL {
        if let p = ProcessInfo.processInfo.environment["TVCAST_ENGINE"] { return URL(fileURLWithPath: p) }
        return Bundle.main.bundleURL.appendingPathComponent("Contents/MacOS/tvcast")
    }

    func start() {
        guard process == nil else { return }
        let p = Process()
        p.executableURL = Engine.engineURL
        p.arguments = ["ui-server"]
        var env = ProcessInfo.processInfo.environment
        env["TVCAST_LANG"] = AppLanguage.shared.code
        p.environment = env
        let inPipe = Pipe(), outPipe = Pipe()
        p.standardInput = inPipe
        p.standardOutput = outPipe
        p.standardError = FileHandle.standardError
        let buffer = LineBuffer()
        outPipe.fileHandleForReading.readabilityHandler = { [weak self] h in
            let chunk = h.availableData
            if chunk.isEmpty { h.readabilityHandler = nil; return }
            let lines = buffer.append(chunk)
            guard !lines.isEmpty else { return }
            Task { @MainActor in
                for l in lines { self?.receive(l) }
            }
        }
        p.terminationHandler = { [weak self] _ in
            Task { @MainActor in
                self?.engineStopped = true
                self?.process = nil
                self?.busy = false
                self?.statusText = String(localized: "The TV Cast engine stopped. Please restart the app.")
                self?.statusError = true
            }
        }
        do {
            try p.run()
            process = p
            input = inPipe.fileHandleForWriting
            engineStopped = false
        } catch {
            statusText = String(localized: "Can't start the engine: \(error.localizedDescription)")
            statusError = true
            engineStopped = true
        }
    }

    func shutdown() {
        // Closing stdin makes the engine stop the TV and exit.
        try? input?.close()
        input = nil
        if let p = process {
            DispatchQueue.global().asyncAfter(deadline: .now() + 3) { if p.isRunning { p.terminate() } }
        }
    }

    func send(_ obj: [String: Any]) {
        guard let input, let d = try? JSONSerialization.data(withJSONObject: obj) else { return }
        input.write(d + Data([0x0A]))
    }

    // MARK: commands
    func discover() { send(["cmd": "discover"]) }
    func loadCaptureList() {
        captureLoading = true
        send(["cmd": "capture_list"])
    }
    func stop() { send(["cmd": "stop"]) }
    func addDevice(ip: String) { send(["cmd": "add_device", "ip": ip]) }
    func loadNetwork() { send(["cmd": "network"]) }

    /// AirPlay receivers (Apple TV, AirPlay TVs) seen on the network via Bonjour.
    func browseAirPlay() {
        guard airplayBrowser == nil else { return }
        let b = NWBrowser(for: .bonjour(type: "_airplay._tcp", domain: nil), using: .tcp)
        b.browseResultsChangedHandler = { [weak self] results, _ in
            let names = results.compactMap { r -> String? in
                if case let .service(name, _, _, _) = r.endpoint { return name }
                return nil
            }
            let host = Host.current().localizedName ?? ""
            let list = Array(Set(names)).filter { $0 != host }.sorted()
            Task { @MainActor in self?.airplay = list }
        }
        b.start(queue: .main)
        airplayBrowser = b
    }
    func pause() { send(["cmd": "pause"]) }
    func resume() { send(["cmd": "resume"]) }
    func seek(_ s: Double) { send(["cmd": "seek", "secs": s]) }
    func setVolume(_ v: Int) { send(["cmd": "volume", "value": v]) }
    /// The engine's own messages follow the window's language right away.
    func setLanguage(_ code: String) {
        send(["cmd": "language", "lang": code])
        // Messages already shown came from the engine in the old language: ask again / drop them.
        if captureError != nil { loadCaptureList() }
        if !busy { statusText = ""; statusError = false }
    }
    func cast(source: [String: Any], macAudio: Bool, lowLatency: Bool) {
        send(["cmd": "cast", "device": selectedDevice ?? "", "source": source, "mac_audio": macAudio, "low_latency": lowLatency, "fps": 30])
    }

    // MARK: events
    private func receive(_ line: String) {
        guard let d = line.data(using: .utf8),
              let o = (try? JSONSerialization.jsonObject(with: d)) as? [String: Any],
              let ev = o["ev"] as? String else { return }
        switch ev {
        case "tools":
            hasFFmpeg = o["ffmpeg"] as? Bool ?? true
            hasYtdlp = o["ytdlp"] as? Bool ?? true
            hasHelper = o["helper"] as? Bool ?? true
        case "devices":
            scanning = o["scanning"] as? Bool ?? false
            let list = (o["devices"] as? [[String: Any]] ?? []).map {
                TVDevice(key: $0["key"] as? String ?? "", name: $0["name"] as? String ?? "TV",
                         ip: $0["ip"] as? String ?? "", model: $0["model"] as? String ?? "",
                         type: $0["type"] as? String ?? "dlna")
            }
            devices = list
            if selectedDevice == nil || !list.contains(where: { $0.key == selectedDevice }) {
                selectedDevice = list.first?.key
            }
        case "selected":
            if let k = o["key"] as? String { selectedDevice = k }
        case "network":
            interfaces = (o["interfaces"] as? [[String: Any]] ?? []).map {
                NetLink(name: $0["name"] as? String ?? "", ip: $0["ip"] as? String ?? "", kind: $0["kind"] as? String ?? "network")
            }
        case "capture":
            captureLoading = false
            if let e = o["error"] as? String {
                captureError = e
            } else {
                captureError = nil
                displays = (o["displays"] as? [[String: Any]] ?? []).map {
                    CapDisplay(id: num($0["id"]), name: $0["name"] as? String ?? "Screen",
                               width: Int(num($0["width"])), height: Int(num($0["height"])))
                }
                windows = (o["windows"] as? [[String: Any]] ?? []).map {
                    CapWindow(id: num($0["id"]), app: $0["app"] as? String ?? "", title: $0["title"] as? String ?? "",
                              width: Int(num($0["width"])), height: Int(num($0["height"])),
                              onScreen: $0["onScreen"] as? Bool ?? true)
                }
            }
        case "status":
            statusText = o["text"] as? String ?? ""
            statusError = o["error"] as? Bool ?? false
            busy = o["busy"] as? Bool ?? false
        case "session":
            var s = SessionInfo()
            s.active = o["active"] as? Bool ?? false
            if s.active {
                s.title = o["title"] as? String ?? ""
                s.device = o["device"] as? String ?? ""
                s.deviceType = o["device_type"] as? String ?? "dlna"
                s.state = o["state"] as? String ?? ""
                s.position = o["position"] as? Double ?? 0
                s.duration = o["duration"] as? Double
                s.canSeek = o["can_seek"] as? Bool ?? false
                s.live = o["live"] as? Bool ?? false
                s.kind = o["kind"] as? String ?? "video"
                s.volume = (o["volume"] as? NSNumber)?.intValue
            }
            if s != session { session = s }
        default: break
        }
    }

    private func num(_ v: Any?) -> UInt32 { (v as? NSNumber)?.uint32Value ?? 0 }
}

/// Screenshots for previews and window thumbnails (ScreenCaptureKit, same permission as the stream).
enum Shots {
    static func display(_ id: UInt32, maxWidth: CGFloat) async -> NSImage? {
        guard let c = try? await SCShareableContent.excludingDesktopWindows(false, onScreenWindowsOnly: true),
              let d = c.displays.first(where: { $0.displayID == id }) else { return nil }
        let own = c.applications.filter { $0.processID == ProcessInfo.processInfo.processIdentifier || $0.bundleIdentifier == Bundle.main.bundleIdentifier }
        let filter = SCContentFilter(display: d, excludingApplications: own, exceptingWindows: [])
        let cfg = SCStreamConfiguration()
        let scale = maxWidth / CGFloat(max(d.width, 1))
        cfg.width = Int(maxWidth)
        cfg.height = Int(CGFloat(d.height) * scale)
        cfg.showsCursor = false
        guard let img = try? await SCScreenshotManager.captureImage(contentFilter: filter, configuration: cfg) else { return nil }
        return NSImage(cgImage: img, size: NSSize(width: img.width, height: img.height))
    }

    static func windows(_ ids: [UInt32], maxWidth: CGFloat) async -> [UInt32: NSImage] {
        guard let c = try? await SCShareableContent.excludingDesktopWindows(false, onScreenWindowsOnly: false) else { return [:] }
        var out: [UInt32: NSImage] = [:]
        for id in ids {
            guard let w = c.windows.first(where: { $0.windowID == id }), w.isOnScreen else { continue }
            let filter = SCContentFilter(desktopIndependentWindow: w)
            let cfg = SCStreamConfiguration()
            let scale = min(1, maxWidth / max(w.frame.width, 1))
            cfg.width = max(2, Int(w.frame.width * scale * 2))
            cfg.height = max(2, Int(w.frame.height * scale * 2))
            cfg.showsCursor = false
            if let img = try? await SCScreenshotManager.captureImage(contentFilter: filter, configuration: cfg) {
                out[id] = NSImage(cgImage: img, size: NSSize(width: img.width, height: img.height))
            }
        }
        return out
    }

    static func appIcon(_ name: String) -> NSImage? {
        NSWorkspace.shared.runningApplications.first { $0.localizedName == name }?.icon
    }
}

/// Receives preview frames from ScreenCaptureKit (off the main thread).
private final class FrameSink: NSObject, SCStreamOutput, @unchecked Sendable {
    let ctx = CIContext(options: [.cacheIntermediates: false])
    var onFrame: ((CGImage) -> Void)?

    func stream(_ stream: SCStream, didOutputSampleBuffer sb: CMSampleBuffer, of type: SCStreamOutputType) {
        guard type == .screen, sb.isValid, let pb = sb.imageBuffer else { return }
        if let att = CMSampleBufferGetSampleAttachmentsArray(sb, createIfNecessary: false) as? [[SCStreamFrameInfo: Any]],
           let raw = att.first?[.status] as? Int, SCFrameStatus(rawValue: raw) != .complete { return }
        let ci = CIImage(cvPixelBuffer: pb)
        guard let cg = ctx.createCGImage(ci, from: ci.extent) else { return }
        onFrame?(cg)
    }
}

/// Live, low-resolution preview of a display (what the TV would show), updated ~12 times a second.
@MainActor
final class LivePreview: ObservableObject {
    @Published var image: CGImage?
    @Published var failed = false
    private var stream: SCStream?
    private let sink = FrameSink()
    private let queue = DispatchQueue(label: "tvcast.preview")
    private var current: UInt32?

    init() {
        sink.onFrame = { [weak self] img in
            DispatchQueue.main.async { self?.image = img }
        }
    }

    func start(display id: UInt32, maxWidth: CGFloat) async {
        if current == id, stream != nil { return }
        await stop()
        current = id
        guard let c = try? await SCShareableContent.excludingDesktopWindows(false, onScreenWindowsOnly: true),
              let d = c.displays.first(where: { $0.displayID == id }) else { failed = true; return }
        let own = c.applications.filter { $0.processID == ProcessInfo.processInfo.processIdentifier || $0.bundleIdentifier == Bundle.main.bundleIdentifier }
        let filter = SCContentFilter(display: d, excludingApplications: own, exceptingWindows: [])
        let cfg = SCStreamConfiguration()
        let scale = maxWidth / CGFloat(max(d.width, 1))
        cfg.width = Int(maxWidth)
        cfg.height = Int(CGFloat(d.height) * scale)
        cfg.minimumFrameInterval = CMTime(value: 1, timescale: 12)
        cfg.queueDepth = 3
        cfg.showsCursor = true
        cfg.pixelFormat = kCVPixelFormatType_32BGRA
        let s = SCStream(filter: filter, configuration: cfg, delegate: nil)
        do {
            try s.addStreamOutput(sink, type: .screen, sampleHandlerQueue: queue)
            try await s.startCapture()
            stream = s
            failed = false
        } catch {
            failed = true
        }
    }

    func stop() async {
        if let s = stream { try? await s.stopCapture() }
        stream = nil
        current = nil
    }
}
