// tvcast-capture: ScreenCaptureKit helper for TV Cast.
//
//   tvcast-capture list
//       Prints one JSON object with the displays and windows that can be captured.
//   tvcast-capture stream (--display <id> | --window <id>) [--width 1920] [--height 1080]
//                         [--fps 30] [--audio-fifo <path>] [--no-cursor]
//                         [--source-rect x,y,w,h]
//       Writes raw NV12 frames (exactly width x height, no padding) to stdout at a steady
//       wall-clock rate, and optionally float32 stereo 48 kHz PCM to a FIFO.
//       --source-rect (only with --display) captures just that area of the display, given in
//       display points (top-left origin); it is scaled aspect-fit and letterboxed into
//       width x height. Frames are never burst: after a stall the schedule skips ahead.
//       The helper exits on its own when its parent process dies.
//
// Exit codes: 0 ok / stdout closed / SIGTERM, 1 usage or other error, 2 no Screen Recording
// permission, 3 the captured window disappeared. Diagnostics go to stderr only.

import AppKit
import CoreGraphics
import CoreMedia
import CoreVideo
import Foundation
import ScreenCaptureKit

// MARK: - Small utilities

func eprint(_ s: String) {
    FileHandle.standardError.write((s + "\n").data(using: .utf8)!)
}

func die(_ code: Int32, _ message: String) -> Never {
    eprint("tvcast-capture: " + message)
    exit(code)
}

@inline(__always) func nowNs() -> UInt64 { clock_gettime_nsec_np(CLOCK_UPTIME_RAW) }

func sleepUntil(_ deadline: UInt64) {
    let now = nowNs()
    if deadline <= now { return }
    let d = deadline - now
    var ts = timespec(tv_sec: Int(d / 1_000_000_000), tv_nsec: Int(d % 1_000_000_000))
    var rem = timespec()
    while nanosleep(&ts, &rem) == -1 && errno == EINTR { ts = rem }
}

enum WriteResult { case ok, closed }

/// Writes the whole buffer to fd, retrying on EINTR / partial writes.
func writeAll(_ fd: Int32, _ ptr: UnsafeRawPointer, _ count: Int) -> WriteResult {
    var off = 0
    while off < count {
        let n = write(fd, ptr + off, count - off)
        if n > 0 { off += n; continue }
        if n < 0 && errno == EINTR { continue }
        return .closed  // EPIPE or any other error: the reader is gone
    }
    return .ok
}

func shareableContent() -> SCShareableContent? {
    final class Box: @unchecked Sendable { var content: SCShareableContent?; var error: Error? }
    let box = Box()
    let sem = DispatchSemaphore(value: 0)
    SCShareableContent.getExcludingDesktopWindows(true, onScreenWindowsOnly: false) { content, error in
        box.content = content
        box.error = error
        sem.signal()
    }
    sem.wait()
    if let e = box.error { eprint("tvcast-capture: SCShareableContent: \(e.localizedDescription)") }
    return box.content
}

let ownBundleIDs: Set<String> = ["local.tvcast.app"]
let ownAppNames: Set<String> = ["tv cast", "tvcast", "tvcast-capture"]

func isOwn(_ app: SCRunningApplication?) -> Bool {
    guard let app else { return false }
    if app.processID == getpid() { return true }
    if ownBundleIDs.contains(app.bundleIdentifier) { return true }
    return ownAppNames.contains(app.applicationName.lowercased())
}

nonisolated(unsafe) var policyCache: [pid_t: Bool] = [:]
func regularPolicy(_ pid: pid_t) -> Bool? {
    if let v = policyCache[pid] { return v }
    guard let app = NSRunningApplication(processIdentifier: pid) else { return nil }
    let v = app.activationPolicy == .regular
    policyCache[pid] = v
    return v
}

func listableWindows(_ content: SCShareableContent) -> [SCWindow] {
    content.windows.filter { w in
        guard w.windowLayer == 0, let app = w.owningApplication else { return false }
        if app.applicationName.isEmpty || isOwn(app) { return false }
        guard w.frame.width >= 120 && w.frame.height >= 80 else { return false }
        // Only real apps (Dock apps), not XPC services such as "AutoFill (Safari)" or menu-bar agents.
        if regularPolicy(app.processID) == false { return false }
        // Hidden untitled helper windows that apps keep off-screen (often 500x500 placeholders).
        if !w.isOnScreen && (w.title ?? "").isEmpty { return false }
        return true
    }
}

// MARK: - list

func runList() -> Never {
    _ = CGMainDisplayID()  // makes sure we have a window-server connection
    guard let content = shareableContent() else {
        let obj: [String: Any] = [
            "error": "permission",
            "message": "Nu am acces la înregistrarea ecranului. Activează TV Cast în Setări de sistem → Confidențialitate și securitate → Înregistrare ecran și audio.",
        ]
        let data = try! JSONSerialization.data(withJSONObject: obj, options: [.withoutEscapingSlashes])
        FileHandle.standardOutput.write(data + Data("\n".utf8))
        exit(2)
    }

    // Keep the system order of displays (main display first).
    var displays = content.displays
    let main = CGMainDisplayID()
    displays.sort { a, b in (a.displayID == main ? 0 : 1, a.displayID) < (b.displayID == main ? 0 : 1, b.displayID) }
    let displayObjs: [[String: Any]] = displays.enumerated().map { i, d in
        ["id": d.displayID, "name": "Ecranul \(i + 1)", "width": d.width, "height": d.height]
    }

    let windows = listableWindows(content).sorted { a, b in
        if a.isOnScreen != b.isOnScreen { return a.isOnScreen }
        let an = a.owningApplication?.applicationName ?? "", bn = b.owningApplication?.applicationName ?? ""
        let c = an.localizedCaseInsensitiveCompare(bn)
        if c != .orderedSame { return c == .orderedAscending }
        return (a.title ?? "").localizedCaseInsensitiveCompare(b.title ?? "") == .orderedAscending
    }
    let windowObjs: [[String: Any]] = windows.map { w in
        [
            "id": w.windowID,
            "app": w.owningApplication?.applicationName ?? "",
            "title": w.title ?? "",
            "width": Int(w.frame.width.rounded()),
            "height": Int(w.frame.height.rounded()),
            "onScreen": w.isOnScreen,
        ]
    }
    let obj: [String: Any] = ["displays": displayObjs, "windows": windowObjs]
    let data = try! JSONSerialization.data(withJSONObject: obj, options: [.withoutEscapingSlashes])
    FileHandle.standardOutput.write(data + Data("\n".utf8))
    exit(0)
}

// MARK: - Frame store (latest captured frame, already letterboxed to the output size)

final class FrameStore: @unchecked Sendable {
    let width: Int, height: Int
    let size: Int
    private let lock = NSLock()
    private var frame: UnsafeMutableRawPointer
    private(set) var frames = 0

    init(width: Int, height: Int) {
        self.width = width
        self.height = height
        size = width * height * 3 / 2
        frame = UnsafeMutableRawPointer.allocate(byteCount: size, alignment: 64)
        FrameStore.fillBlack(frame, width: width, height: height)
    }

    static func fillBlack(_ p: UnsafeMutableRawPointer, width: Int, height: Int) {
        memset(p, 16, width * height)
        memset(p + width * height, 128, width * height / 2)
    }

    /// Copies an NV12 pixel buffer into the output frame, centered (letterboxed with black).
    func update(from pb: CVPixelBuffer) {
        guard CVPixelBufferGetPlaneCount(pb) == 2 else { return }
        CVPixelBufferLockBaseAddress(pb, .readOnly)
        defer { CVPixelBufferUnlockBaseAddress(pb, .readOnly) }
        guard let y = CVPixelBufferGetBaseAddressOfPlane(pb, 0),
              let uv = CVPixelBufferGetBaseAddressOfPlane(pb, 1) else { return }
        let bw = CVPixelBufferGetWidthOfPlane(pb, 0) & ~1
        let bh = CVPixelBufferGetHeightOfPlane(pb, 0) & ~1
        let yStride = CVPixelBufferGetBytesPerRowOfPlane(pb, 0)
        let uvStride = CVPixelBufferGetBytesPerRowOfPlane(pb, 1)
        let cw = min(bw, width), ch = min(bh, height)
        let ox = ((width - cw) / 2) & ~1, oy = ((height - ch) / 2) & ~1

        lock.lock()
        defer { lock.unlock() }
        if cw != width || ch != height { FrameStore.fillBlack(frame, width: width, height: height) }
        for r in 0..<ch {
            memcpy(frame + (oy + r) * width + ox, y + r * yStride, cw)
        }
        let uvBase = frame + width * height
        for r in 0..<(ch / 2) {
            memcpy(uvBase + (oy / 2 + r) * width + ox, uv + r * uvStride, cw)
        }
        frames += 1
    }

    func copyLatest(into dst: UnsafeMutableRawPointer) {
        lock.lock()
        memcpy(dst, frame, size)
        lock.unlock()
    }
}

// MARK: - Audio ring buffer (interleaved float32 stereo)

/// Keeps latency low: the level is held around `target`; whenever it grows above `high`
/// (capture delivered a burst, or the reader stalled) the oldest audio is dropped back to
/// `target`, and nothing older than `maxSamples` is ever kept.
final class AudioRing: @unchecked Sendable {
    static let samplesPerMs = 48 * 2  // stereo samples per millisecond at 48 kHz
    let maxSamples = 80 * AudioRing.samplesPerMs   // 80 ms hard cap
    let high = 60 * AudioRing.samplesPerMs         // above this, trim ...
    let target = 30 * AudioRing.samplesPerMs       // ... back down to this
    private let lock = NSLock()
    private var samples: [Float] = []
    // Debug statistics (level in samples, sampled at every pop).
    private(set) var minLevel = Int.max, maxLevel = 0, dropped = 0, underruns = 0

    func push(_ s: UnsafeBufferPointer<Float>) {
        lock.lock()
        samples.append(contentsOf: s)
        if samples.count > maxSamples {
            let extra = samples.count - target
            dropped += extra
            samples.removeFirst(extra)
        }
        lock.unlock()
    }

    func clear() {
        lock.lock()
        samples.removeAll(keepingCapacity: true)
        minLevel = Int.max; maxLevel = 0; dropped = 0; underruns = 0
        lock.unlock()
    }

    /// Fills dst with exactly dst.count samples, padding with silence.
    func pop(into dst: UnsafeMutableBufferPointer<Float>) {
        lock.lock()
        if samples.count > high {
            let extra = samples.count - target
            dropped += extra
            samples.removeFirst(extra)
        }
        minLevel = min(minLevel, samples.count)
        maxLevel = max(maxLevel, samples.count)
        let n = min(samples.count, dst.count)
        if n > 0 {
            samples.withUnsafeBufferPointer { src in
                _ = memcpy(dst.baseAddress!, src.baseAddress!, n * MemoryLayout<Float>.size)
            }
            samples.removeFirst(n)
        }
        if n < dst.count { underruns += 1 }
        lock.unlock()
        for i in n..<dst.count { dst[i] = 0 }
    }

    /// Returns and resets the statistics: (min ms, max ms, dropped ms, underruns).
    func takeStats() -> (Double, Double, Double, Int) {
        lock.lock()
        defer {
            minLevel = Int.max; maxLevel = 0; dropped = 0; underruns = 0
            lock.unlock()
        }
        let ms = { (v: Int) in Double(v) / Double(AudioRing.samplesPerMs) }
        return (ms(minLevel == Int.max ? 0 : minLevel), ms(maxLevel), ms(dropped), underruns)
    }
}

// MARK: - Capture

final class Capture: NSObject, SCStreamOutput, SCStreamDelegate, @unchecked Sendable {
    let store: FrameStore
    let ring: AudioRing?
    let isWindow: Bool
    var stream: SCStream?
    let videoQueue = DispatchQueue(label: "tvcast.video", qos: .userInteractive)
    let audioQueue = DispatchQueue(label: "tvcast.audio", qos: .userInteractive)
    private var interleaveBuf: [Float] = []

    init(store: FrameStore, ring: AudioRing?, isWindow: Bool) {
        self.store = store
        self.ring = ring
        self.isWindow = isWindow
    }

    func stream(_ stream: SCStream, didOutputSampleBuffer sb: CMSampleBuffer, of type: SCStreamOutputType) {
        guard sb.isValid else { return }
        switch type {
        case .screen: handleVideo(sb)
        case .audio: handleAudio(sb)
        default: break
        }
    }

    private func handleVideo(_ sb: CMSampleBuffer) {
        if let attachments = CMSampleBufferGetSampleAttachmentsArray(sb, createIfNecessary: false) as? [[SCStreamFrameInfo: Any]],
           let raw = attachments.first?[.status] as? Int,
           let status = SCFrameStatus(rawValue: raw), status != .complete {
            if debug { eprint("tvcast-capture: frame status \(raw)") }
            return  // idle / blank / suspended: keep repeating the last frame
        }
        guard let pb = CMSampleBufferGetImageBuffer(sb) else { return }
        store.update(from: pb)
        if debug && (store.frames == 1 || store.frames % 30 == 0) {
            eprint("tvcast-capture: \(store.frames) frames \(CVPixelBufferGetWidth(pb))x\(CVPixelBufferGetHeight(pb))")
        }
    }

    private func handleAudio(_ sb: CMSampleBuffer) {
        guard let ring, let fmt = CMSampleBufferGetFormatDescription(sb),
              let asbdPtr = CMAudioFormatDescriptionGetStreamBasicDescription(fmt) else { return }
        let asbd = asbdPtr.pointee
        guard asbd.mFormatID == kAudioFormatLinearPCM, asbd.mFormatFlags & kAudioFormatFlagIsFloat != 0,
              asbd.mBitsPerChannel == 32 else { return }
        let frames = CMSampleBufferGetNumSamples(sb)
        if frames <= 0 { return }
        let channels = Int(asbd.mChannelsPerFrame)
        let nonInterleaved = asbd.mFormatFlags & kAudioFormatFlagIsNonInterleaved != 0
        do {
            try sb.withAudioBufferList { abl, _ in
                if interleaveBuf.count != frames * 2 { interleaveBuf = [Float](repeating: 0, count: frames * 2) }
                interleaveBuf.withUnsafeMutableBufferPointer { out in
                    if nonInterleaved {
                        let l = abl[0].mData?.assumingMemoryBound(to: Float.self)
                        let r = (abl.count > 1 ? abl[1].mData : abl[0].mData)?.assumingMemoryBound(to: Float.self)
                        guard let l, let r else { return }
                        for i in 0..<frames { out[2 * i] = l[i]; out[2 * i + 1] = r[i] }
                    } else {
                        guard let p = abl[0].mData?.assumingMemoryBound(to: Float.self) else { return }
                        if channels == 2 {
                            for i in 0..<(frames * 2) { out[i] = p[i] }
                        } else if channels == 1 {
                            for i in 0..<frames { out[2 * i] = p[i]; out[2 * i + 1] = p[i] }
                        } else {
                            for i in 0..<frames { out[2 * i] = p[i * channels]; out[2 * i + 1] = p[i * channels + 1] }
                        }
                    }
                }
                interleaveBuf.withUnsafeBufferPointer { ring.push($0) }
            }
        } catch {
            eprint("tvcast-capture: audio buffer: \(error)")
        }
    }

    func stream(_ stream: SCStream, didStopWithError error: Error) {
        let ns = error as NSError
        eprint("tvcast-capture: captura s-a oprit: \(ns.domain) \(ns.code) \(ns.localizedDescription)")
        if ns.domain == SCStreamErrorDomain && ns.code == SCStreamError.userDeclined.rawValue { exit(2) }
        exit(isWindow ? 3 : 1)
    }
}

// MARK: - stream

struct StreamOptions {
    var displayID: UInt32?
    var windowID: UInt32?
    var width = 1920, height = 1080, fps = 30
    var audioFifo: String?
    var cursor = true
    var sourceRect: CGRect?  // display points, top-left origin
}

func parseStreamOptions(_ args: ArraySlice<String>) -> StreamOptions {
    var o = StreamOptions()
    var it = args.makeIterator()
    func value(_ name: String) -> String {
        guard let v = it.next() else { die(1, "lipsește valoarea pentru \(name)") }
        return v
    }
    func int(_ name: String) -> Int {
        guard let v = Int(value(name)), v > 0 else { die(1, "valoare invalidă pentru \(name)") }
        return v
    }
    while let a = it.next() {
        switch a {
        case "--display": o.displayID = UInt32(int(a))
        case "--window": o.windowID = UInt32(int(a))
        case "--width": o.width = int(a)
        case "--height": o.height = int(a)
        case "--fps": o.fps = int(a)
        case "--audio-fifo": o.audioFifo = value(a)
        case "--no-cursor": o.cursor = false
        case "--source-rect":
            let v = value(a)
            let parts = v.split(separator: ",").map { Double($0.trimmingCharacters(in: .whitespaces)) }
            guard parts.count == 4, let x = parts[0], let y = parts[1], let w = parts[2], let h = parts[3],
                  x >= 0, y >= 0, w >= 2, h >= 2 else {
                die(1, "valoare invalidă pentru --source-rect (aștept x,y,w,h în puncte): \(v)")
            }
            o.sourceRect = CGRect(x: x, y: y, width: w, height: h)
        default: die(1, "argument necunoscut: \(a)")
        }
    }
    if (o.displayID == nil) == (o.windowID == nil) { die(1, "folosește exact una dintre --display <id> și --window <id>") }
    if o.sourceRect != nil && o.windowID != nil { die(1, "--source-rect merge doar cu --display") }
    o.width = max(2, o.width & ~1)
    o.height = max(2, o.height & ~1)
    o.fps = min(max(o.fps, 1), 120)
    return o
}

/// Largest even size with the source aspect ratio that fits inside maxW x maxH.
func fitted(srcW: Double, srcH: Double, maxW: Int, maxH: Int) -> (Int, Int) {
    guard srcW > 0, srcH > 0 else { return (maxW, maxH) }
    let s = min(Double(maxW) / srcW, Double(maxH) / srcH)
    let w = min(maxW, max(2, Int((srcW * s).rounded()) & ~1))
    let h = min(maxH, max(2, Int((srcH * s).rounded()) & ~1))
    return (w, h)
}

func runStream(_ o: StreamOptions) -> Never {
    signal(SIGPIPE, SIG_IGN)  // writes return EPIPE instead of killing us silently
    _ = CGMainDisplayID()

    guard let content = shareableContent() else {
        die(2, "lipsește permisiunea de înregistrare a ecranului (Screen Recording)")
    }

    let filter: SCContentFilter
    var srcW: Double, srcH: Double
    var sourceRect: CGRect?
    if let wid = o.windowID {
        guard let w = content.windows.first(where: { $0.windowID == wid }) else {
            die(3, "fereastra \(wid) nu există")
        }
        filter = SCContentFilter(desktopIndependentWindow: w)
        srcW = w.frame.width; srcH = w.frame.height
    } else {
        guard let d = content.displays.first(where: { $0.displayID == o.displayID! }) else {
            die(1, "ecranul \(o.displayID!) nu există")
        }
        // Do not show the helper / TV Cast windows on the TV.
        let own = content.applications.filter { isOwn($0) }
        filter = SCContentFilter(display: d, excludingApplications: own, exceptingWindows: [])
        srcW = Double(d.width); srcH = Double(d.height)  // SCDisplay size is in points
        if let r = o.sourceRect {
            let clipped = r.intersection(CGRect(x: 0, y: 0, width: srcW, height: srcH))
            guard !clipped.isNull, clipped.width >= 2, clipped.height >= 2 else {
                die(1, "--source-rect \(r) este în afara ecranului (\(d.width)x\(d.height) puncte)")
            }
            sourceRect = clipped
            srcW = clipped.width; srcH = clipped.height
        }
    }

    let (cw, ch) = fitted(srcW: srcW, srcH: srcH, maxW: o.width, maxH: o.height)
    let cfg = SCStreamConfiguration()
    cfg.width = cw
    cfg.height = ch
    if let sourceRect { cfg.sourceRect = sourceRect }
    if debug { eprint("tvcast-capture: capture \(cw)x\(ch) out \(o.width)x\(o.height) source \(sourceRect.map { "\($0)" } ?? "full")") }
    cfg.pixelFormat = kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange
    cfg.minimumFrameInterval = CMTime(value: 1, timescale: CMTimeScale(o.fps))
    cfg.queueDepth = 3
    cfg.showsCursor = o.cursor
    cfg.scalesToFit = true
    cfg.backgroundColor = blackColor
    if #available(macOS 14.0, *) { cfg.preservesAspectRatio = true }
    cfg.colorSpaceName = CGColorSpace.itur_709
    cfg.colorMatrix = CGDisplayStream.yCbCrMatrix_ITU_R_709_2
    if o.audioFifo != nil {
        cfg.capturesAudio = true
        cfg.excludesCurrentProcessAudio = true
        cfg.sampleRate = 48000
        cfg.channelCount = 2
    }

    let store = FrameStore(width: o.width, height: o.height)
    let ring: AudioRing? = o.audioFifo != nil ? AudioRing() : nil
    let capture = Capture(store: store, ring: ring, isWindow: o.windowID != nil)
    let stream = SCStream(filter: filter, configuration: cfg, delegate: capture)
    capture.stream = stream
    do {
        try stream.addStreamOutput(capture, type: .screen, sampleHandlerQueue: capture.videoQueue)
        if ring != nil { try stream.addStreamOutput(capture, type: .audio, sampleHandlerQueue: capture.audioQueue) }
    } catch {
        die(1, "addStreamOutput: \(error.localizedDescription)")
    }
    stream.startCapture { error in
        if let error {
            let ns = error as NSError
            if ns.domain == SCStreamErrorDomain && ns.code == SCStreamError.userDeclined.rawValue {
                die(2, "lipsește permisiunea de înregistrare a ecranului: \(ns.localizedDescription)")
            }
            die(o.windowID != nil ? 3 : 1, "startCapture: \(ns.localizedDescription)")
        }
    }

    // SIGTERM / SIGINT: stop cleanly.
    for sig in [SIGTERM, SIGINT] {
        signal(sig, SIG_IGN)
        let src = DispatchSource.makeSignalSource(signal: sig, queue: .main)
        src.setEventHandler { exit(0) }
        src.resume()
        signalSources.append(src)
    }

    // The window can vanish without SCStream reporting it (e.g. app quits): poll every 2 s.
    if let wid = o.windowID {
        Thread.detachNewThread {
            while true {
                sleep(2)
                let list = CGWindowListCopyWindowInfo([.optionIncludingWindow], CGWindowID(wid)) as? [[String: Any]] ?? []
                if list.isEmpty { die(3, "fereastra \(wid) a dispărut") }
            }
        }
    }

    // Audio writer: steady 480 frames every 10 ms.
    if let fifo = o.audioFifo, let ring {
        Thread.detachNewThread {
            let fd = open(fifo, O_WRONLY)  // blocks until ffmpeg opens the FIFO for reading
            if fd < 0 { eprint("tvcast-capture: nu pot deschide \(fifo): \(String(cString: strerror(errno)))"); return }
            // Everything captured while waiting for the reader is stale: start from "now".
            ring.clear()
            let chunkFrames = 480
            let period: UInt64 = 10_000_000
            let buf = UnsafeMutableBufferPointer<Float>.allocate(capacity: chunkFrames * 2)
            var next = nowNs()
            var lastStats = next
            var resyncs = 0
            while true {
                ring.pop(into: buf)
                if writeAll(fd, UnsafeRawPointer(buf.baseAddress!), buf.count * 4) == .closed {
                    eprint("tvcast-capture: cititorul audio a închis FIFO-ul")
                    close(fd)
                    return
                }
                next += period
                let now = nowNs()
                // Behind by more than a few chunks (reader stalled): restart the schedule from
                // now instead of bursting the missed chunks; the ring trims the stale audio.
                if now > next + 3 * period { next = now; resyncs += 1 }
                if debug && now - lastStats >= 1_000_000_000 {
                    let (mn, mx, dr, un) = ring.takeStats()
                    eprint(String(format: "tvcast-capture: audio ring %.1f–%.1f ms, dropped %.1f ms, underruns %d, resyncs %d",
                                  mn, mx, dr, un, resyncs))
                    resyncs = 0
                    lastStats = now
                }
                sleepUntil(next)
            }
        }
    }

    // Video writer: one frame every 1/fps s on a wall-clock schedule.
    Thread.detachNewThread {
        Thread.current.qualityOfService = .userInteractive
        let out = UnsafeMutableRawPointer.allocate(byteCount: store.size, alignment: 64)
        let period = UInt64(1_000_000_000 / o.fps)
        var next = nowNs()
        var lastStats = next
        var skipped: UInt64 = 0
        while true {
            store.copyLatest(into: out)
            if writeAll(1, out, store.size) == .closed {
                stream.stopCapture { _ in }
                exit(0)
            }
            next += period
            let now = nowNs()
            if now > next + period / 2 {
                // Late (reader stalled or slow): never burst catch-up frames, skip the missed
                // slots and stay on the same cadence. (Less than half a slot late: just send.)
                let missed = (now - next) / period + 1
                next += missed * period
                skipped += missed
            }
            if debug && now - lastStats >= 1_000_000_000 {
                if skipped > 0 { eprint("tvcast-capture: video skipped \(skipped) frame slots") }
                skipped = 0
                lastStats = now
            }
            sleepUntil(next)
        }
    }

    dispatchMain()
}

let debug = ProcessInfo.processInfo.environment["TVCAST_CAPTURE_DEBUG"] != nil
let blackColor = CGColor(red: 0, green: 0, blue: 0, alpha: 1)  // kept alive: the config holds it unretained
nonisolated(unsafe) var signalSources: [DispatchSourceSignal] = []

// MARK: - main

/// Exits when the parent dies (we get reparented to launchd), so a crashed or killed TV Cast
/// never leaves a capturing helper behind.
func startParentWatchdog() {
    let original = getppid()
    Thread.detachNewThread {
        while true {
            usleep(500_000)
            let p = getppid()
            if p == 1 || p != original {
                eprint("tvcast-capture: procesul părinte s-a închis, ies")
                exit(0)
            }
        }
    }
}

let args = CommandLine.arguments
if args.count > 1 && getppid() != 1 { startParentWatchdog() }
switch args.count > 1 ? args[1] : "" {
case "list": runList()
case "stream": runStream(parseStreamOptions(args.dropFirst(2)))
default:
    eprint("""
    folosire:
      tvcast-capture list
      tvcast-capture stream (--display <id> | --window <id>) [--width 1920] [--height 1080] [--fps 30] [--audio-fifo <path>] [--no-cursor] [--source-rect x,y,w,h]
    """)
    exit(1)
}
