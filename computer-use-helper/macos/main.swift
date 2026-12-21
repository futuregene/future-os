import Foundation
import AppKit
import ApplicationServices
import CoreGraphics
import Carbon
import ScreenCaptureKit
import CoreMedia
import CoreVideo
import Darwin

// ─── FutureOS Computer Use Helper ──────────────────────────────────────────
//
// A small LSUIElement app that owns the macOS TCC identity for Computer Use.
// FutureOS (desktop or CLI) talks to it over a user-private Unix socket with
// newline-delimited JSON. It deliberately does not depend on AppleScript /
// Automation permissions: screenshot + AX + CGEvent cover the contract.

let helperVersion = "1.5.0"
let protocolVersion = 1

struct HelperError: Error {
    let code: String
    let message: String
}

func envSocketPath() -> String {
    let env = ProcessInfo.processInfo.environment
    if let explicit = env["FUTURE_COMPUTER_USE_SOCKET"], !explicit.isEmpty {
        return explicit
    }
    if let h = env["FUTURE_HOME"], !h.isEmpty {
        // FUTURE_HOME replaces the whole ~/.future root (same contract as the
        // Agent's future_home()), so the run directory sits directly under it.
        return (h as NSString).appendingPathComponent("run/computer-use.sock")
    }
    let home = env["HOME"].flatMap { $0.isEmpty ? nil : $0 } ?? NSHomeDirectory()
    return (home as NSString).appendingPathComponent(".future/run/computer-use.sock")
}

func jsonReply(_ object: [String: Any]) -> Data {
    let data = (try? JSONSerialization.data(withJSONObject: object, options: [])) ?? Data("{\"ok\":false,\"error\":\"serialize\"}".utf8)
    var out = data
    out.append(0x0A)
    return out
}

func writeAll(_ fd: Int32, _ data: Data) {
    data.withUnsafeBytes { raw in
        guard let base = raw.bindMemory(to: UInt8.self).baseAddress else { return }
        var offset = 0
        while offset < data.count {
            let n = write(fd, base.advanced(by: offset), data.count - offset)
            if n <= 0 { break }
            offset += n
        }
    }
}

func readLine(_ fd: Int32) -> String? {
    var data = Data()
    var buf = [UInt8](repeating: 0, count: 4096)
    while data.count < 8 * 1024 * 1024 {
        let n = read(fd, &buf, buf.count)
        if n <= 0 { break }
        if let nl = buf[0..<n].firstIndex(of: 0x0A) {
            data.append(contentsOf: buf[0..<nl])
            return String(data: data, encoding: .utf8)
        }
        data.append(contentsOf: buf[0..<n])
    }
    return data.isEmpty ? nil : String(data: data, encoding: .utf8)
}

func number(_ req: [String: Any], _ key: String) -> Double? {
    if let n = req[key] as? NSNumber { return n.doubleValue }
    if let s = req[key] as? String { return Double(s) }
    return nil
}

func string(_ req: [String: Any], _ key: String) -> String? {
    if let s = req[key] as? String { return s }
    if let n = req[key] as? NSNumber { return n.stringValue }
    return nil
}

func boolResult(_ value: Bool) -> NSNumber { NSNumber(value: value) }

// ─── Display / screen capture ──────────────────────────────────────────────

struct ScreenFrame {
    let imageWidth: CGFloat
    let imageHeight: CGFloat
    let screenBounds: CGRect
}

/// Un-zoomed base screenshot. Every `zoom` crops from these two values, so
/// consecutive zooms address the same coordinate space no matter how often the
/// view was zoomed. A new full-screen or window screenshot replaces both.
var baseFrame: ScreenFrame?
var baseImage: CGImage?
/// Active view for coordinate mapping. Pointer coordinates map through this
/// frame: after a zoom it is the zoomed view; a new screenshot replaces it.
var currentFrame: ScreenFrame?
/// The app whose main window is the active frame. Post-action refreshes use
/// it to stay window-scoped instead of falling back to a full-screen capture.
var currentFrameApp: NSRunningApplication?
/// Window metadata for the active window-scoped frame, preserved across zoom.
/// `nil` when the active frame is a full-screen capture.
var currentFrameWindowId: String?
var currentFrameWindowTitle: String?
/// Most recently observed target application (tree or screenshot), used as the
/// default recipient for app-directed keyboard input even if focus changes.
var lastObservedApp: NSRunningApplication?
/// Pixels of the active view (the zoomed crop after a zoom). `zoom` itself
/// crops `baseImage` so a per-window frame stays window-scoped even when
/// another window covers it.
var currentImage: CGImage?

// P2 observation versions and request receipts (same contract as the shared
// Rust helper): every fresh screenshot/zoom gets a monotonic frameId, every
// accessibility tree gets a monotonic treeRevision per target, and a request
// carrying requestId can be resolved through command:"receipt" without replay.
var protocolFrameSequence: UInt64 = 0
var protocolCurrentFrameId: UInt64?
var protocolBaseFrameId: UInt64?
var protocolTreeSequence: UInt64 = 0
var protocolTreeRevisions: [String: UInt64] = [:]
struct ProtocolReceipt {
    let requestId: String
    let response: [String: Any]
    let createdAt: TimeInterval
}
var protocolReceipts: [ProtocolReceipt] = []
let protocolMaxReceipts = 32
let protocolReceiptTtl: TimeInterval = 60

func nextProtocolFrameId() -> UInt64 {
    protocolFrameSequence &+= 1
    return protocolFrameSequence
}

func protocolFrameIdForRequest(base: Bool) -> UInt64? {
    if base { return protocolBaseFrameId ?? protocolCurrentFrameId }
    return protocolCurrentFrameId
}

func protocolTreeTargetKey(_ req: [String: Any]) -> String {
    if let wid = string(req, "windowId")?.trimmingCharacters(in: .whitespacesAndNewlines), !wid.isEmpty {
        return "w:\(wid)"
    }
    if let app = string(req, "app")?.trimmingCharacters(in: .whitespacesAndNewlines), !app.isEmpty {
        return "a:\(app)"
    }
    return "default"
}

/// A batch carries only one top-level expectedTreeRevision; when its items all
/// address the same explicit app/window, validate at that target rather than
/// the request-level "default".
func protocolBatchTreeTargetKey(_ req: [String: Any]) -> String {
    let parent = protocolTreeTargetKey(req)
    if parent != "default" { return parent }
    guard let actions = req["actions"] as? [[String: Any]] else { return parent }
    var common: String?
    for action in actions {
        let key = protocolTreeTargetKey(action)
        if key == "default" { continue }
        if let existing = common, existing != key { return parent }
        common = key
    }
    return common ?? parent
}

func protocolExpectedUInt(_ req: [String: Any], _ key: String) throws -> UInt64? {
    guard let raw = req[key], !(raw is NSNull) else { return nil }
    if let number = raw as? NSNumber {
        if CFGetTypeID(number) == CFBooleanGetTypeID() {
            throw HelperError(code: "bad_request", message: "\(key) must be a non-negative integer")
        }
        let value = number.doubleValue
        guard value >= 0, value.rounded() == value else {
            throw HelperError(code: "bad_request", message: "\(key) must be a non-negative integer")
        }
        return number.uint64Value
    }
    if let text = raw as? String, let value = UInt64(text.trimmingCharacters(in: .whitespacesAndNewlines)) {
        return value
    }
    throw HelperError(code: "bad_request", message: "\(key) must be a non-negative integer")
}

func validateProtocolGuards(_ req: [String: Any], command: String) throws {
    if let expected = try protocolExpectedUInt(req, "expectedFrameId") {
        let current = protocolFrameIdForRequest(base: command == "zoom")
        if current != expected {
            let actual = current.map(String.init) ?? "none"
            throw HelperError(code: "stale_target", message: "expectedFrameId \(expected) does not match the current frame (\(actual))")
        }
    }
    if let expected = try protocolExpectedUInt(req, "expectedTreeRevision") {
        let target = command == "batch" ? protocolBatchTreeTargetKey(req) : protocolTreeTargetKey(req)
        let current = protocolTreeRevisions[target]
        if current != expected {
            let actual = current.map(String.init) ?? "none"
            throw HelperError(code: "stale_target", message: "expectedTreeRevision \(expected) does not match the current tree revision for \(target) (\(actual))")
        }
    }
}

func pruneProtocolReceipts(now: TimeInterval = Date().timeIntervalSince1970) {
    protocolReceipts.removeAll { now - $0.createdAt > protocolReceiptTtl }
}

func lookupProtocolReceipt(_ requestId: String) -> [String: Any]? {
    pruneProtocolReceipts()
    return protocolReceipts.first(where: { $0.requestId == requestId })?.response
}

func recordProtocolReceipt(_ requestId: String, response: [String: Any]) {
    pruneProtocolReceipts()
    protocolReceipts.removeAll { $0.requestId == requestId }
    protocolReceipts.append(ProtocolReceipt(requestId: requestId, response: response, createdAt: Date().timeIntervalSince1970))
    while protocolReceipts.count > protocolMaxReceipts {
        protocolReceipts.removeFirst()
    }
}

func screenshotDirectory() -> String {
    if let home = ProcessInfo.processInfo.environment["FUTURE_HOME"], !home.isEmpty {
        return (home as NSString).appendingPathComponent("cua-screenshots")
    }
    return (NSTemporaryDirectory() as NSString).appendingPathComponent("futureos-cua-screenshots")
}

func saveScreenshotFile(_ jpeg: Data) -> String? {
    let dir = screenshotDirectory()
    try? FileManager.default.createDirectory(atPath: dir, withIntermediateDirectories: true)
    let stamp = Int64(Date().timeIntervalSince1970 * 1000)
    let token = UUID().uuidString.prefix(8)
    let path = (dir as NSString).appendingPathComponent("screenshot-\(stamp)-\(token).jpg")
    do {
        try jpeg.write(to: URL(fileURLWithPath: path), options: .atomic)
    } catch {
        return nil
    }
    if let entries = try? FileManager.default.contentsOfDirectory(atPath: dir) {
        let files = entries.filter { $0.hasSuffix(".jpg") || $0.hasSuffix(".jpeg") }
            .map { (dir as NSString).appendingPathComponent($0) }
            .sorted { left, right in
                let l = (try? FileManager.default.attributesOfItem(atPath: left)[.modificationDate] as? Date) ?? .distantPast
                let r = (try? FileManager.default.attributesOfItem(atPath: right)[.modificationDate] as? Date) ?? .distantPast
                return l > r
            }
        for old in files.dropFirst(64) {
            try? FileManager.default.removeItem(atPath: old)
        }
    }
    return path
}

/// Install a fresh un-zoomed screenshot as both the base and the active view.
func installScreenshotBase(image: CGImage, frame: ScreenFrame, app: NSRunningApplication?, windowId: String?, windowTitle: String?) {
    baseFrame = frame
    baseImage = image
    currentFrame = frame
    currentImage = image
    currentFrameApp = app
    currentFrameWindowId = windowId
    currentFrameWindowTitle = windowTitle
    let frameId = nextProtocolFrameId()
    protocolCurrentFrameId = frameId
    protocolBaseFrameId = frameId
}

func frontmostInfo() -> [String: Any] {
    let app = NSWorkspace.shared.frontmostApplication
    return [
        "app": app?.localizedName ?? "",
        "bundleId": app?.bundleIdentifier ?? "",
        "pid": Int(app?.processIdentifier ?? 0),
    ]
}

func blockedFrontmostReason() -> String? {
    guard let app = NSWorkspace.shared.frontmostApplication else { return nil }
    let bundle = app.bundleIdentifier ?? ""
    if app.processIdentifier == getpid() || bundle.hasPrefix("com.futureos.") {
        let name = app.localizedName ?? bundle
        return "Computer Use will not control FutureOS itself (\(name)). Bring the target application to the front first."
    }
    return nil
}

func scaleImage(_ image: CGImage, maxEdge: CGFloat, allowUpscale: Bool) -> CGImage? {
    let ow = image.width
    let oh = image.height
    guard ow > 0, oh > 0 else { return nil }
    let longest = CGFloat(max(ow, oh))
    let scale = allowUpscale ? (maxEdge / longest) : min(1.0, maxEdge / longest)
    let nw = max(1, Int((CGFloat(ow) * scale).rounded()))
    let nh = max(1, Int((CGFloat(oh) * scale).rounded()))
    let colorSpace = CGColorSpaceCreateDeviceRGB()
    guard let ctx = CGContext(
        data: nil,
        width: nw,
        height: nh,
        bitsPerComponent: 8,
        bytesPerRow: 0,
        space: colorSpace,
        bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue
    ) else { return nil }
    ctx.interpolationQuality = .high
    ctx.draw(image, in: CGRect(x: 0, y: 0, width: nw, height: nh))
    return ctx.makeImage()
}

func encodeJpeg(_ image: CGImage) throws -> Data {
    let rep = NSBitmapImageRep(cgImage: image)
    guard let jpeg = rep.representation(using: .jpeg, properties: [.compressionFactor: 0.85]) else {
        throw HelperError(code: "capture_failed", message: "could not encode screenshot as JPEG")
    }
    return jpeg
}

/// Fields every screenshot/zoom response carries to match the shared protocol.
func screenshotDimensionFields(width: Int, height: Int) -> [String: Any] {
    [
        "width": width,
        "height": height,
        "imageWidth": width,
        "imageHeight": height,
        "pixelWidth": width,
        "pixelHeight": height,
    ]
}

func screenRecordingPermissionError() -> HelperError {
    HelperError(code: "permission_screen_recording", message: "Screen Recording permission is not granted to FutureOS Computer Use. Open System Settings → Privacy & Security → Screen Recording and enable FutureOS Computer Use, then retry.")
}

// ─── ScreenCaptureKit in-process capture (macOS 14+) ──────────────────────

/// Cap how long an in-process capture waits before falling back to the legacy
/// process path. Requests are handled on the socket dispatch queue, never on
/// the main thread, so waiting on a semaphore here cannot deadlock the main
/// run loop.
let screenCaptureKitTimeout: TimeInterval = 5.0

final class ScreenCaptureKitResult: @unchecked Sendable {
    private let lock = NSLock()
    private var image: CGImage?
    private var error: NSError?

    func store(image: CGImage?, error: NSError?) {
        lock.lock()
        self.image = image
        self.error = error
        lock.unlock()
    }

    func read() -> (CGImage?, NSError?) {
        lock.lock()
        defer { lock.unlock() }
        return (image, error)
    }
}

func isScreenCapturePermissionError(_ error: NSError) -> Bool {
    // SCStreamErrorUserDeclined (-3801) means the user refused capture.
    error.domain == SCStreamErrorDomain && error.code == -3801
}

/// Capture the main display (`displayID`) or one window (`windowID`) directly
/// in-process with ScreenCaptureKit. Returns an image, or a nil image so the
/// caller can fall back to the screencapture path (an error is reported only
/// when it is meaningful, such as the user declining permission).
@available(macOS 14.0, *)
func screenCaptureKitImage(displayID: CGDirectDisplayID?, windowID: UInt32?, timeout: TimeInterval) -> (CGImage?, NSError?) {
    let result = ScreenCaptureKitResult()
    let done = DispatchSemaphore(value: 0)
    let task = Task.detached {
        defer { done.signal() }
        do {
            let content = try await SCShareableContent.current
            let filter: SCContentFilter
            let configuration = SCStreamConfiguration()
            configuration.showsCursor = false
            configuration.capturesAudio = false
            configuration.scalesToFit = true
            if let windowID {
                guard let window = content.windows.first(where: { $0.windowID == windowID }) else {
                    result.store(image: nil, error: nil)
                    return
                }
                filter = SCContentFilter(desktopIndependentWindow: window)
                let scale = max(1.0, CGFloat(filter.pointPixelScale))
                configuration.width = max(1, Int((window.frame.width * scale).rounded()))
                configuration.height = max(1, Int((window.frame.height * scale).rounded()))
                configuration.ignoreShadowsSingleWindow = true
            } else {
                let targetDisplayID = displayID ?? CGMainDisplayID()
                guard let display = content.displays.first(where: { $0.displayID == targetDisplayID }) else {
                    result.store(image: nil, error: nil)
                    return
                }
                filter = SCContentFilter(display: display, excludingWindows: [])
                let scale = max(1.0, CGFloat(filter.pointPixelScale))
                configuration.width = max(1, Int((CGFloat(display.width) * scale).rounded()))
                configuration.height = max(1, Int((CGFloat(display.height) * scale).rounded()))
            }
            let image = try await SCScreenshotManager.captureImage(contentFilter: filter, configuration: configuration)
            result.store(image: image, error: nil)
        } catch {
            result.store(image: nil, error: error as NSError)
        }
    }
    if done.wait(timeout: .now() + timeout) == .timedOut {
        task.cancel()
        return (nil, nil)
    }
    return result.read()
}

/// Legacy fallback used only when ScreenCaptureKit is unavailable or fails.
/// `/usr/sbin/screencapture` only writes files, so this path alone uses a
/// temporary PNG; the normal capture path never reaches it.
func runScreencapture(arguments: [String], timeout: TimeInterval = 10.0) throws -> CGImage {
    let tmp = (NSTemporaryDirectory() as NSString).appendingPathComponent("future-cua-\(UUID().uuidString).png")
    defer { try? FileManager.default.removeItem(atPath: tmp) }
    let proc = Process()
    proc.executableURL = URL(fileURLWithPath: "/usr/sbin/screencapture")
    proc.arguments = arguments + [tmp]
    proc.standardError = FileHandle.nullDevice
    do {
        try proc.run()
    } catch {
        throw HelperError(code: "capture_failed", message: "Could not launch screencapture: \(error.localizedDescription)")
    }
    let deadline = Date().addingTimeInterval(timeout)
    while proc.isRunning && Date() < deadline {
        usleep(20_000)
    }
    if proc.isRunning {
        proc.terminate()
        let grace = Date().addingTimeInterval(1.0)
        while proc.isRunning && Date() < grace {
            usleep(20_000)
        }
        if proc.isRunning { kill(proc.processIdentifier, SIGKILL) }
        throw HelperError(code: "capture_failed", message: "screencapture timed out after \(Int(timeout))s")
    }
    guard proc.terminationStatus == 0 else {
        throw HelperError(code: "capture_failed", message: "screencapture failed with exit code \(proc.terminationStatus)")
    }
    guard let source = CGImageSourceCreateWithURL(URL(fileURLWithPath: tmp) as CFURL, nil),
          let original = CGImageSourceCreateImageAtIndex(source, 0, nil) else {
        throw HelperError(code: "capture_failed", message: "screencapture produced no readable image")
    }
    return original
}

// ─── Short-burst SCStream latest-frame fast path (macOS 14+) ──────────────
//
// `screenshot` with `stream: true` opts into a short-lived SCStream of the
// main display. While the stream runs only the newest frame is retained (older
// frames are dropped, queueDepth = 1), a frame is returned only when its
// timestamp is at or after the request start so a mutating action never gets a
// pre-action frame, and the stream stops itself after a bounded idle period
// (~1.5 s) so no long-running capture service persists. Any start/freshness
// failure falls back to the SCScreenshotManager single capture.

/// A single stream frame kept by `LatestFrameBuffer`.
struct BufferedStreamFrame {
    let image: CGImage
    let timestamp: CMTime
    let receivedUptime: TimeInterval
    let sequence: UInt64
}

/// Requirement a stream frame must satisfy to answer a screenshot request.
/// `hostTime` is compared against the frame capture timestamp; `uptime` is the
/// fallback when a frame carries no usable host-domain timestamp.
struct FrameFreshnessBarrier {
    let hostTime: CMTime
    let uptime: TimeInterval

    static func now() -> FrameFreshnessBarrier {
        FrameFreshnessBarrier(
            hostTime: CMClockGetTime(CMClockGetHostTimeClock()),
            uptime: ProcessInfo.processInfo.systemUptime
        )
    }
}

func frameIsFresh(_ frame: BufferedStreamFrame, since barrier: FrameFreshnessBarrier) -> Bool {
    if frame.timestamp.isNumeric && barrier.hostTime.isNumeric {
        return CMTimeCompare(frame.timestamp, barrier.hostTime) >= 0
    }
    return frame.receivedUptime >= barrier.uptime
}

/// SCStream sample-buffer presentation timestamps are host-clock times on
/// macOS. A frame whose timestamp is invalid or far outside the host clock
/// domain (for example a relative time) uses the delivery host time instead,
/// so freshness checks never silently accept a stale frame.
func normalizedFrameTimestamp(presentation: CMTime, hostNow: CMTime) -> CMTime {
    guard presentation.isNumeric, hostNow.isNumeric else { return hostNow }
    let delta = abs(CMTimeGetSeconds(presentation) - CMTimeGetSeconds(hostNow))
    if delta.isFinite && delta <= 5.0 { return presentation }
    return hostNow
}

/// Latest-frame store with a single slot: every new frame replaces the slot,
/// older frames are dropped (never queued), and reads are thread-safe because
/// frames arrive on the SCStream output queue while requests run on the socket
/// dispatch queue.
final class LatestFrameBuffer {
    private let lock = NSLock()
    private var latestFrame: BufferedStreamFrame?
    private var sequenceValue: UInt64 = 0
    private var storedCountValue = 0
    private var droppedCountValue = 0
    private var clearCountValue = 0

    @discardableResult
    func store(image: CGImage, timestamp: CMTime, receivedUptime: TimeInterval) -> BufferedStreamFrame {
        lock.lock()
        defer { lock.unlock() }
        if latestFrame != nil { droppedCountValue += 1 }
        sequenceValue &+= 1
        storedCountValue += 1
        let frame = BufferedStreamFrame(
            image: image,
            timestamp: timestamp,
            receivedUptime: receivedUptime,
            sequence: sequenceValue
        )
        latestFrame = frame
        return frame
    }

    func latest(freshSince barrier: FrameFreshnessBarrier) -> BufferedStreamFrame? {
        lock.lock()
        defer { lock.unlock() }
        guard let frame = latestFrame, frameIsFresh(frame, since: barrier) else { return nil }
        return frame
    }

    func current() -> BufferedStreamFrame? {
        lock.lock()
        defer { lock.unlock() }
        return latestFrame
    }

    func clear() {
        lock.lock()
        defer { lock.unlock() }
        if latestFrame != nil { clearCountValue += 1 }
        latestFrame = nil
    }

    var sequence: UInt64 {
        lock.lock()
        defer { lock.unlock() }
        return sequenceValue
    }

    var storedCount: Int {
        lock.lock()
        defer { lock.unlock() }
        return storedCountValue
    }

    var droppedCount: Int {
        lock.lock()
        defer { lock.unlock() }
        return droppedCountValue
    }

    var clearCount: Int {
        lock.lock()
        defer { lock.unlock() }
        return clearCountValue
    }
}

/// Idle-stop bookkeeping. Every request bumps `generation`; a scheduled idle
/// check only stops the stream when its generation still matches and no
/// request is in flight, so a late timer can never stop a stream that was
/// just reused. Pure value logic, exercised by the self-test.
struct StreamIdleTracker {
    let idleInterval: TimeInterval
    private(set) var lastRequestUptime: TimeInterval = 0
    private(set) var generation: UInt64 = 0

    init(idleInterval: TimeInterval) {
        self.idleInterval = max(0.05, idleInterval)
    }

    @discardableResult
    mutating func touch(now: TimeInterval) -> UInt64 {
        lastRequestUptime = now
        generation &+= 1
        return generation
    }

    @discardableResult
    mutating func invalidate() -> UInt64 {
        generation &+= 1
        return generation
    }

    func shouldStop(generation: UInt64, now: TimeInterval, activeRequests: Int) -> Bool {
        guard generation == self.generation, activeRequests == 0 else { return false }
        return now - lastRequestUptime >= idleInterval
    }
}

/// Convert an SCStream BGRA/ARGB pixel buffer into a self-contained CGImage
/// (its own backing storage, so the pixel buffer can be reused immediately).
func cgImageFromPixelBuffer(_ pixelBuffer: CVPixelBuffer) -> CGImage? {
    CVPixelBufferLockBaseAddress(pixelBuffer, .readOnly)
    defer { CVPixelBufferUnlockBaseAddress(pixelBuffer, .readOnly) }
    let width = CVPixelBufferGetWidth(pixelBuffer)
    let height = CVPixelBufferGetHeight(pixelBuffer)
    guard width > 0, height > 0, let base = CVPixelBufferGetBaseAddress(pixelBuffer) else { return nil }
    let sourceStride = CVPixelBufferGetBytesPerRow(pixelBuffer)
    let pixelFormat = CVPixelBufferGetPixelFormatType(pixelBuffer)
    let bitmapInfo: UInt32
    switch pixelFormat {
    case kCVPixelFormatType_32BGRA:
        bitmapInfo = CGImageAlphaInfo.noneSkipFirst.rawValue | CGBitmapInfo.byteOrder32Little.rawValue
    case kCVPixelFormatType_32ARGB:
        bitmapInfo = CGImageAlphaInfo.noneSkipFirst.rawValue | CGBitmapInfo.byteOrder32Big.rawValue
    default:
        bitmapInfo = CGImageAlphaInfo.noneSkipFirst.rawValue | CGBitmapInfo.byteOrder32Little.rawValue
    }
    let colorSpace = CGColorSpaceCreateDeviceRGB()
    guard let ctx = CGContext(
        data: nil,
        width: width,
        height: height,
        bitsPerComponent: 8,
        bytesPerRow: 0,
        space: colorSpace,
        bitmapInfo: bitmapInfo
    ), let destination = ctx.data else { return nil }
    let destinationStride = ctx.bytesPerRow
    let copyBytes = min(sourceStride, destinationStride)
    for row in 0..<height {
        memcpy(destination.advanced(by: row * destinationStride), base.advanced(by: row * sourceStride), copyBytes)
    }
    return ctx.makeImage()
}

@available(macOS 14.0, *)
final class LatestFrameStreamOutput: NSObject, SCStreamOutput, SCStreamDelegate {
    let buffer: LatestFrameBuffer
    let frameSignal: DispatchSemaphore
    var onStop: ((SCStream) -> Void)?

    init(buffer: LatestFrameBuffer, frameSignal: DispatchSemaphore) {
        self.buffer = buffer
        self.frameSignal = frameSignal
    }

    func stream(_ stream: SCStream, didOutputSampleBuffer sampleBuffer: CMSampleBuffer, of outputType: SCStreamOutputType) {
        guard outputType == .screen, sampleBuffer.isValid else { return }
        if let attachments = CMSampleBufferGetSampleAttachmentsArray(sampleBuffer, createIfNecessary: false) as? [[SCStreamFrameInfo: Any]],
           let attachment = attachments.first,
           let statusNumber = attachment[SCStreamFrameInfo.status] as? NSNumber,
           let status = SCFrameStatus(rawValue: statusNumber.intValue),
           status != .complete {
            return
        }
        guard let pixelBuffer = CMSampleBufferGetImageBuffer(sampleBuffer),
              let image = cgImageFromPixelBuffer(pixelBuffer) else { return }
        let hostNow = CMClockGetTime(CMClockGetHostTimeClock())
        let timestamp = normalizedFrameTimestamp(
            presentation: CMSampleBufferGetPresentationTimeStamp(sampleBuffer),
            hostNow: hostNow
        )
        buffer.store(image: image, timestamp: timestamp, receivedUptime: ProcessInfo.processInfo.systemUptime)
        frameSignal.signal()
    }

    func stream(_ stream: SCStream, didStopWithError error: Error) {
        onStop?(stream)
        frameSignal.signal()
    }
}

struct StreamFrameMetadata {
    let sequence: UInt64
    let ageMs: Double
}

enum StreamCaptureOutcome {
    case frame(CGImage, StreamFrameMetadata)
    case fallback
    case permissionDenied
}

final class StreamStartResultBox: @unchecked Sendable {
    private let lock = NSLock()
    private var error: NSError?

    func store(error: NSError?) {
        lock.lock()
        self.error = error
        lock.unlock()
    }

    func read() -> NSError? {
        lock.lock()
        defer { lock.unlock() }
        return error
    }
}

@available(macOS 14.0, *)
final class StreamStopBox: @unchecked Sendable {
    let stream: SCStream
    let output: LatestFrameStreamOutput?

    init(stream: SCStream, output: LatestFrameStreamOutput?) {
        self.stream = stream
        self.output = output
    }
}

/// Stop an SCStream and detach its output without blocking the caller.
@available(macOS 14.0, *)
func stopStreamDetached(_ stream: SCStream, output: LatestFrameStreamOutput?, completion: DispatchSemaphore? = nil) {
    let box = StreamStopBox(stream: stream, output: output)
    Task.detached {
        try? await box.stream.stopCapture()
        if let output = box.output {
            try? box.stream.removeStreamOutput(output, type: .screen)
        }
        completion?.signal()
    }
}

/// Identity check used by stream stop callbacks so a late stop from an older
/// stream cannot clear the shared buffer or reset state belonging to a newer
/// stream.
func isCurrentStream<T: AnyObject>(_ current: T?, stopped: T) -> Bool {
    guard let current else { return false }
    return current === stopped
}

@available(macOS 14.0, *)
final class FullScreenStreamCapture {
    static let shared = FullScreenStreamCapture()
    /// Bounded idle period before the stream stops itself (kept in 1–2 s).
    static let defaultIdleInterval: TimeInterval = 1.5
    /// Bounded wait for stream start plus the first fresh frame.
    static let startTimeout: TimeInterval = 1.5
    /// Bounded wait for a post-barrier frame on an already running stream.
    static let freshFrameTimeout: TimeInterval = 0.45

    let idleInterval: TimeInterval
    var idleIntervalMs: Int { Int((idleInterval * 1000.0).rounded()) }

    private let lock = NSLock()
    private let frameSignal = DispatchSemaphore(value: 0)
    private let controlQueue = DispatchQueue(label: "com.futureos.computer-use.stream-idle")
    private let frameBuffer = LatestFrameBuffer()
    private var idleTracker: StreamIdleTracker
    private var stream: SCStream?
    private var streamOutput: LatestFrameStreamOutput?
    private var activeRequests = 0
    private var startToken: UInt64 = 0
    private var lastStartError: NSError?
    private var idleStopCountValue = 0

    init(idleInterval: TimeInterval = FullScreenStreamCapture.defaultIdleInterval) {
        self.idleInterval = idleInterval
        self.idleTracker = StreamIdleTracker(idleInterval: idleInterval)
    }

    var isRunning: Bool {
        lock.lock()
        defer { lock.unlock() }
        return stream != nil
    }

    var idleStopCount: Int {
        lock.lock()
        defer { lock.unlock() }
        return idleStopCountValue
    }

    /// Return a fresh frame no older than `barrier`, starting the stream on
    /// demand and scheduling its idle stop. Never blocks the main thread; the
    /// caller runs on the socket dispatch queue.
    func capture(
        maxEdge: CGFloat,
        barrier: FrameFreshnessBarrier,
        freshTimeout: TimeInterval = FullScreenStreamCapture.freshFrameTimeout
    ) -> StreamCaptureOutcome {
        lock.lock()
        activeRequests += 1
        let _ = idleTracker.touch(now: ProcessInfo.processInfo.systemUptime)
        let wasRunning = stream != nil
        lock.unlock()

        defer {
            lock.lock()
            activeRequests = max(0, activeRequests - 1)
            let generation = idleTracker.touch(now: ProcessInfo.processInfo.systemUptime)
            let idle = idleTracker.idleInterval
            let stillRunning = stream != nil
            lock.unlock()
            if stillRunning {
                scheduleIdleStop(generation: generation, after: idle)
            }
        }

        if !wasRunning {
            let started = startStream()
            if !started.started {
                if let error = started.error, isScreenCapturePermissionError(error) {
                    return .permissionDenied
                }
                return .fallback
            }
        }

        // Wait up to the bounded freshness timeout for a frame at or after the
        // request barrier. A frame older than the barrier is stale (captured
        // before a mutating action) and is ignored.
        let waitDeadline = Date().addingTimeInterval(freshTimeout)
        var drainedStaleSignals = false
        while true {
            if let frame = frameBuffer.latest(freshSince: barrier) {
                return scaledOutcome(frame, maxEdge: maxEdge)
            }
            if !drainedStaleSignals {
                // Drain wakeups from frames buffered before this request.
                drainedStaleSignals = true
                while frameSignal.wait(timeout: .now()) == .success {}
                if let frame = frameBuffer.latest(freshSince: barrier) {
                    return scaledOutcome(frame, maxEdge: maxEdge)
                }
            }
            let remaining = waitDeadline.timeIntervalSinceNow
            if remaining <= 0 { break }
            _ = frameSignal.wait(timeout: .now() + min(remaining, 0.05))
            lock.lock()
            let running = stream != nil
            lock.unlock()
            if !running {
                if let frame = frameBuffer.latest(freshSince: barrier) {
                    return scaledOutcome(frame, maxEdge: maxEdge)
                }
                break
            }
        }
        return .fallback
    }

    /// Stop the stream immediately (used by `shutdown`). Bounded wait so the
    /// helper exits cleanly without hanging the socket queue.
    func stopNow() {
        lock.lock()
        let streamToStop = stream
        let outputToStop = streamOutput
        stream = nil
        streamOutput = nil
        startToken &+= 1
        let _ = idleTracker.invalidate()
        frameBuffer.clear()
        lock.unlock()
        guard let streamToStop else { return }
        let stopped = DispatchSemaphore(value: 0)
        stopStreamDetached(streamToStop, output: outputToStop, completion: stopped)
        _ = stopped.wait(timeout: .now() + 0.5)
    }

    private func scaledOutcome(_ frame: BufferedStreamFrame, maxEdge: CGFloat) -> StreamCaptureOutcome {
        guard let scaled = scaleImage(frame.image, maxEdge: maxEdge, allowUpscale: false) else {
            return .fallback
        }
        let hostNow = CMClockGetTime(CMClockGetHostTimeClock())
        let ageMs: Double
        if frame.timestamp.isNumeric && hostNow.isNumeric {
            ageMs = max(0, (CMTimeGetSeconds(hostNow) - CMTimeGetSeconds(frame.timestamp)) * 1000.0)
        } else {
            ageMs = 0
        }
        return .frame(scaled, StreamFrameMetadata(sequence: frame.sequence, ageMs: ageMs))
    }

    private func scheduleIdleStop(generation: UInt64, after delay: TimeInterval) {
        controlQueue.asyncAfter(deadline: .now() + delay + 0.02) { [weak self] in
            self?.stopIfIdle(generation: generation)
        }
    }

    private func stopIfIdle(generation: UInt64) {
        lock.lock()
        let now = ProcessInfo.processInfo.systemUptime
        let shouldStop = stream != nil
            && idleTracker.shouldStop(generation: generation, now: now, activeRequests: activeRequests)
        guard shouldStop else {
            lock.unlock()
            return
        }
        let streamToStop = stream
        let outputToStop = streamOutput
        stream = nil
        streamOutput = nil
        startToken &+= 1
        let _ = idleTracker.invalidate()
        idleStopCountValue += 1
        frameBuffer.clear()
        lock.unlock()
        guard let streamToStop else { return }
        stopStreamDetached(streamToStop, output: outputToStop)
    }

    private func streamDidStop(_ stopped: SCStream) {
        lock.lock()
        if isCurrentStream(stream, stopped: stopped) {
            stream = nil
            streamOutput = nil
            startToken &+= 1
            let _ = idleTracker.invalidate()
            frameBuffer.clear()
        }
        lock.unlock()
    }

    private func startStream() -> (started: Bool, error: NSError?) {
        lock.lock()
        if stream != nil {
            lock.unlock()
            return (true, nil)
        }
        startToken &+= 1
        let token = startToken
        lastStartError = nil
        lock.unlock()

        let ready = DispatchSemaphore(value: 0)
        let box = StreamStartResultBox()
        let buffer = frameBuffer
        let signal = frameSignal
        let timeout = FullScreenStreamCapture.startTimeout
        Task.detached { [weak self] in
            do {
                let content = try await SCShareableContent.current
                let targetDisplayID = CGMainDisplayID()
                guard let display = content.displays.first(where: { $0.displayID == targetDisplayID }) else {
                    _ = self?.finishStart(token: token, stream: nil, output: nil, error: nil)
                    box.store(error: nil)
                    ready.signal()
                    return
                }
                let filter = SCContentFilter(display: display, excludingWindows: [])
                let configuration = SCStreamConfiguration()
                configuration.showsCursor = false
                configuration.capturesAudio = false
                configuration.scalesToFit = true
                configuration.pixelFormat = kCVPixelFormatType_32BGRA
                // Bounded queue and frame rate: frames older than the newest
                // are dropped in LatestFrameBuffer as well.
                configuration.queueDepth = 1
                configuration.minimumFrameInterval = CMTime(value: 1, timescale: 15)
                let scale = max(1.0, CGFloat(filter.pointPixelScale))
                configuration.width = max(1, Int((CGFloat(display.width) * scale).rounded()))
                configuration.height = max(1, Int((CGFloat(display.height) * scale).rounded()))
                let output = LatestFrameStreamOutput(buffer: buffer, frameSignal: signal)
                let stream = SCStream(filter: filter, configuration: configuration, delegate: output)
                output.onStop = { [weak self] stopped in
                    self?.streamDidStop(stopped)
                }
                let frameQueue = DispatchQueue(label: "com.futureos.computer-use.stream-frames", qos: .userInitiated)
                try stream.addStreamOutput(output, type: .screen, sampleHandlerQueue: frameQueue)
                try await stream.startCapture()
                let installed = self?.finishStart(token: token, stream: stream, output: output, error: nil) ?? false
                if !installed {
                    stopStreamDetached(stream, output: output)
                }
                box.store(error: nil)
            } catch {
                let nsError = error as NSError
                _ = self?.finishStart(token: token, stream: nil, output: nil, error: nsError)
                box.store(error: nsError)
            }
            ready.signal()
        }

        if ready.wait(timeout: .now() + timeout) == .timedOut {
            lock.lock()
            if startToken == token {
                // Invalidate the late starter; it stops its own stream.
                startToken &+= 1
            }
            let alreadyRunning = stream != nil
            lock.unlock()
            if alreadyRunning {
                return (true, nil)
            }
            return (false, nil)
        }
        let error = box.read()
        lock.lock()
        let started = stream != nil && error == nil
        lock.unlock()
        return (started, error)
    }

    /// Install a started stream if its start token is still current. Returns
    /// false when the start timed out or was cancelled, so the caller stops
    /// the late stream itself.
    private func finishStart(token: UInt64, stream newStream: SCStream?, output: LatestFrameStreamOutput?, error: NSError?) -> Bool {
        lock.lock()
        defer { lock.unlock() }
        guard startToken == token else { return false }
        if let newStream, let output {
            stream = newStream
            streamOutput = output
            lastStartError = nil
            return true
        }
        lastStartError = error
        return false
    }
}

/// Capture the main display and scale the longest edge to at most maxEdge.
/// Does not mutate currentFrame; callers decide which frame becomes active.
/// The returned mode names the path: `screenshot_manager` (SCScreenshotManager)
/// or `screencapture` (legacy process fallback).
func captureScaledImage(maxEdge: CGFloat) throws -> (CGImage, CGRect, String) {
    if !CGPreflightScreenCaptureAccess() {
        throw screenRecordingPermissionError()
    }
    var original: CGImage?
    var mode = "screenshot_manager"
    if #available(macOS 14.0, *) {
        let (image, error) = screenCaptureKitImage(displayID: CGMainDisplayID(), windowID: nil, timeout: screenCaptureKitTimeout)
        if let image {
            original = image
        } else if let error, isScreenCapturePermissionError(error) {
            throw screenRecordingPermissionError()
        }
    }
    if original == nil {
        original = try runScreencapture(arguments: ["-x", "-t", "png", "-D", "1"])
        mode = "screencapture"
    }
    guard let original else {
        throw HelperError(code: "capture_failed", message: "screencapture produced no readable image")
    }
    guard let scaled = scaleImage(original, maxEdge: maxEdge, allowUpscale: false) else {
        throw HelperError(code: "capture_failed", message: "could not resample screenshot")
    }
    let bounds = CGDisplayBounds(CGMainDisplayID())
    return (scaled, bounds, mode)
}

func captureJpeg(maxEdge: CGFloat) throws -> (Data, Int, Int, ScreenFrame, String) {
    let (scaled, bounds, mode) = try captureScaledImage(maxEdge: maxEdge)
    let jpeg = try encodeJpeg(scaled)
    let frame = ScreenFrame(imageWidth: CGFloat(scaled.width), imageHeight: CGFloat(scaled.height), screenBounds: bounds)
    installScreenshotBase(image: scaled, frame: frame, app: nil, windowId: nil, windowTitle: nil)
    if let front = NSWorkspace.shared.frontmostApplication { lastObservedApp = front }
    return (jpeg, scaled.width, scaled.height, frame, mode)
}

/// Crop the region (given as x/y/w/h in the un-zoomed base frame pixels)
/// from the stored base image and upscale it so small controls are easier to
/// see. Cropping the stored base image (instead of taking a fresh full-screen
/// capture) keeps a per-window screenshot window-scoped while another window
/// covers it, and keeping the base separate from the active zoomed view lets
/// consecutive zooms address different regions of the same base frame.
func captureZoomJpeg(base: ScreenFrame, x: Double, y: Double, w: Double, h: Double, maxEdge: CGFloat) throws -> (Data, Int, Int, ScreenFrame) {
    guard w > 0, h > 0, x >= 0, y >= 0,
          x + w <= Double(base.imageWidth), y + h <= Double(base.imageHeight) else {
        throw HelperError(code: "bad_request", message: "zoom region x/y/w/h must lie inside the latest screenshot \(Int(base.imageWidth))x\(Int(base.imageHeight)) pixels")
    }
    guard let source = baseImage,
          source.width == Int(base.imageWidth), source.height == Int(base.imageHeight) else {
        throw HelperError(code: "no_screenshot", message: "The latest screenshot is no longer available. Call action=screenshot first.")
    }
    let cropRect = CGRect(x: x.rounded(), y: y.rounded(), width: max(1, w.rounded()), height: max(1, h.rounded()))
        .intersection(CGRect(x: 0, y: 0, width: source.width, height: source.height))
    guard !cropRect.isNull, cropRect.width >= 1, cropRect.height >= 1,
          let cropped = source.cropping(to: cropRect) else {
        throw HelperError(code: "capture_failed", message: "could not crop zoom region")
    }
    guard let zoomed = scaleImage(cropped, maxEdge: maxEdge, allowUpscale: true) else {
        throw HelperError(code: "capture_failed", message: "could not scale zoom region")
    }
    let jpeg = try encodeJpeg(zoomed)
    let screenBounds = CGRect(
        x: base.screenBounds.origin.x + cropRect.origin.x / base.imageWidth * base.screenBounds.width,
        y: base.screenBounds.origin.y + cropRect.origin.y / base.imageHeight * base.screenBounds.height,
        width: cropRect.width / base.imageWidth * base.screenBounds.width,
        height: cropRect.height / base.imageHeight * base.screenBounds.height
    )
    let frame = ScreenFrame(imageWidth: CGFloat(zoomed.width), imageHeight: CGFloat(zoomed.height), screenBounds: screenBounds)
    currentFrame = frame
    currentImage = zoomed
    protocolCurrentFrameId = nextProtocolFrameId()
    return (jpeg, zoomed.width, zoomed.height, frame)
}

func pointForLatestFrame(_ req: [String: Any], xKey: String = "x", yKey: String = "y") throws -> CGPoint {
    guard let frame = currentFrame else {
        throw HelperError(code: "no_screenshot", message: "No screenshot frame is active. Call action=screenshot before sending pointer coordinates.")
    }
    guard let x = number(req, xKey), let y = number(req, yKey) else {
        throw HelperError(code: "bad_request", message: "\(xKey) and \(yKey) are required pixels in the latest screenshot")
    }
    var px = CGFloat(x)
    var py = CGFloat(y)
    if (req["relative"] as? Bool) == true {
        let wholeX = px.rounded()
        let wholeY = py.rounded()
        guard px == wholeX, py == wholeY, px >= 0, py >= 0, px <= 999, py <= 999 else {
            throw HelperError(code: "bad_request", message: "Relative \(xKey)/\(yKey) must be integers in 0..999 (thousandths of the latest frame).")
        }
        px = frame.imageWidth <= 1 ? 0 : (px / 999.0 * (frame.imageWidth - 1)).rounded()
        py = frame.imageHeight <= 1 ? 0 : (py / 999.0 * (frame.imageHeight - 1)).rounded()
    }
    guard px >= 0, py >= 0, px <= frame.imageWidth, py <= frame.imageHeight else {
        throw HelperError(code: "coords_out_of_bounds", message: "Coordinates (\(Int(px)),\(Int(py))) are outside the latest screenshot \(Int(frame.imageWidth))x\(Int(frame.imageHeight)) pixels.")
    }
    let sx = frame.screenBounds.origin.x + px * frame.screenBounds.width / frame.imageWidth
    let sy = frame.screenBounds.origin.y + py * frame.screenBounds.height / frame.imageHeight
    return CGPoint(x: sx, y: sy)
}

// ─── Application resolution / AX tree / window capture ────────────────────

func sessionIsLocked() -> Bool {
    guard let dict = CGSessionCopyCurrentDictionary() as? [String: Any] else { return false }
    if let value = dict["CGSSessionScreenIsLocked"] as? Bool { return value }
    if let value = dict["CGSSessionScreenIsLocked"] as? NSNumber { return value.boolValue }
    return false
}

func runningAppPayload(_ app: NSRunningApplication) -> [String: Any] {
    let bundleId = app.bundleIdentifier ?? ""
    let identity = app.bundleURL?.path ?? app.executableURL?.path ?? ""
    let name = app.localizedName ?? (bundleId.isEmpty ? identity : bundleId)
    let id = bundleId.isEmpty ? identity : bundleId
    return [
        "id": id,
        "bundleId": bundleId,
        "displayName": name,
        "name": name,
        "app": name,
        "pid": Int(app.processIdentifier),
        "isRunning": true,
        "identity": identity,
    ]
}

func findRunningApp(_ selector: String?) -> NSRunningApplication? {
    let apps = NSWorkspace.shared.runningApplications
    let trimmed = selector?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
    if trimmed.isEmpty { return NSWorkspace.shared.frontmostApplication }
    if let pid = Int32(trimmed), let app = apps.first(where: { $0.processIdentifier == pid }) {
        return app
    }
    let lower = trimmed.lowercased()
    if let app = apps.first(where: { app in
        (app.bundleIdentifier ?? "").lowercased() == lower ||
        (app.localizedName ?? "").lowercased() == lower ||
        (app.executableURL?.lastPathComponent.lowercased() == lower) ||
        ((app.bundleURL?.deletingPathExtension().lastPathComponent ?? "").lowercased() == lower)
    }) {
        return app
    }
    if lower.hasSuffix(".app") {
        let expanded = URL(fileURLWithPath: (trimmed as NSString).expandingTildeInPath).standardizedFileURL
        if let app = apps.first(where: { $0.bundleURL?.standardizedFileURL == expanded }) {
            return app
        }
    }
    return nil
}

func standardAppURLs() -> [URL] {
    var dirs = ["/Applications", "/Applications/Utilities", "/System/Applications", "/System/Applications/Utilities"]
    dirs.append(FileManager.default.homeDirectoryForCurrentUser.appendingPathComponent("Applications").path)
    var urls: [URL] = []
    var seen = Set<String>()
    for dir in dirs {
        guard let items = try? FileManager.default.contentsOfDirectory(
            at: URL(fileURLWithPath: dir),
            includingPropertiesForKeys: [.isDirectoryKey],
            options: [.skipsHiddenFiles]
        ) else { continue }
        for item in items where item.pathExtension.lowercased() == "app" {
            let path = item.standardizedFileURL.path
            if seen.insert(path).inserted { urls.append(item.standardizedFileURL) }
        }
    }
    return urls
}

func installedAppMetadata(_ url: URL, runningApps: [NSRunningApplication]) -> [String: Any] {
    let bundle = Bundle(url: url)
    let bundleId = bundle?.bundleIdentifier ?? ""
    let displayName = (bundle?.localizedInfoDictionary?["CFBundleDisplayName"] as? String)
        ?? (bundle?.infoDictionary?["CFBundleDisplayName"] as? String)
        ?? (bundle?.infoDictionary?["CFBundleName"] as? String)
        ?? url.deletingPathExtension().lastPathComponent
    let standardized = url.standardizedFileURL
    let running = runningApps.first(where: { app in
        (!bundleId.isEmpty && app.bundleIdentifier == bundleId) ||
        app.bundleURL?.standardizedFileURL == standardized
    })
    let id = bundleId.isEmpty ? standardized.path : bundleId
    var info: [String: Any] = [
        "id": id,
        "bundleId": bundleId,
        "displayName": displayName,
        "name": displayName,
        "app": displayName,
        "isRunning": running != nil,
        "identity": standardized.path,
    ]
    if let running {
        info["pid"] = Int(running.processIdentifier)
    } else {
        info["pid"] = NSNull()
    }
    return info
}

func listAppsPayload() -> [[String: Any]] {
    NSWorkspace.shared.runningApplications
        .filter { !$0.isTerminated && $0.processIdentifier != getpid() && $0.activationPolicy != .prohibited }
        .map(runningAppPayload)
        .sorted { ($0["displayName"] as? String ?? "").localizedCaseInsensitiveCompare($1["displayName"] as? String ?? "") == .orderedAscending }
}

func findAppsPayload(_ query: String) -> [[String: Any]] {
    let trimmed = query.trimmingCharacters(in: .whitespacesAndNewlines)
    if trimmed.isEmpty { return listAppsPayload() }
    let lower = trimmed.lowercased()
    let running = NSWorkspace.shared.runningApplications
    var results: [[String: Any]] = []
    var seen = Set<String>()
    func matches(_ info: [String: Any]) -> Bool {
        for key in ["displayName", "name", "bundleId", "id", "identity"] {
            if let value = info[key] as? String, !value.isEmpty, value.lowercased().contains(lower) {
                return true
            }
        }
        return false
    }
    func add(_ info: [String: Any]) {
        let key = (info["id"] as? String) ?? (info["identity"] as? String) ?? ""
        if !key.isEmpty && seen.insert(key).inserted { results.append(info) }
    }
    for app in running {
        let info = runningAppPayload(app)
        if matches(info) { add(info) }
    }
    for url in standardAppURLs() {
        let info = installedAppMetadata(url, runningApps: running)
        if !matches(info) { continue }
        let key = (info["id"] as? String) ?? url.path
        if !seen.contains(key) { add(info) }
    }
    return results.sorted { lhs, rhs in
        let lRun = lhs["isRunning"] as? Bool ?? false
        let rRun = rhs["isRunning"] as? Bool ?? false
        if lRun != rRun { return lRun }
        let ln = lhs["displayName"] as? String ?? ""
        let rn = rhs["displayName"] as? String ?? ""
        return ln.localizedCaseInsensitiveCompare(rn) == .orderedAscending
    }
}

func listWindowsPayload(appSelector: String?) throws -> [String: Any] {
    var targetPid: Int? = nil
    if let trimmed = appSelector?.trimmingCharacters(in: .whitespacesAndNewlines), !trimmed.isEmpty {
        guard let app = findRunningApp(trimmed) else { return ["ok": true, "windows": []] }
        targetPid = Int(app.processIdentifier)
    }
    let all = (CGWindowListCopyWindowInfo([.optionAll, .excludeDesktopElements], kCGNullWindowID) as? [[String: Any]]) ?? []
    let onScreenList = (CGWindowListCopyWindowInfo([.optionOnScreenOnly, .excludeDesktopElements], kCGNullWindowID) as? [[String: Any]]) ?? []
    var onScreen = Set<Int>()
    for item in onScreenList {
        if let number = item[kCGWindowNumber as String] as? Int { onScreen.insert(number) }
    }
    var windows: [[String: Any]] = []
    for window in all {
        guard let pid = window[kCGWindowOwnerPID as String] as? Int else { continue }
        if let targetPid, pid != targetPid { continue }
        let layer = (window[kCGWindowLayer as String] as? Int) ?? 0
        if layer != 0 { continue }
        let number = window[kCGWindowNumber as String] as? Int ?? 0
        if number <= 0 { continue }
        guard let boundsDict = window[kCGWindowBounds as String] as? NSDictionary,
              let rect = CGRect(dictionaryRepresentation: boundsDict) else { continue }
        let isOn = onScreen.contains(number)
        windows.append([
            "windowId": String(number),
            "appName": (window[kCGWindowOwnerName as String] as? String) ?? "",
            "title": (window[kCGWindowName as String] as? String) ?? "",
            "bounds": [
                "x": Int(rect.origin.x.rounded()),
                "y": Int(rect.origin.y.rounded()),
                "width": Int(rect.width.rounded()),
                "height": Int(rect.height.rounded()),
            ],
            "isOnScreen": isOn,
            "onCurrentSpace": isOn ? true : NSNull(),
        ])
    }
    return ["ok": true, "windows": windows]
}

func windowDetailsForID(_ windowID: UInt32) -> (pid: Int, bounds: CGRect, title: String)? {
    let list = (CGWindowListCopyWindowInfo([.optionIncludingWindow, .excludeDesktopElements], CGWindowID(windowID)) as? [[String: Any]]) ?? []
    for window in list {
        let number = window[kCGWindowNumber as String] as? Int ?? 0
        if number != Int(windowID) { continue }
        guard let pid = window[kCGWindowOwnerPID as String] as? Int,
              let boundsDict = window[kCGWindowBounds as String] as? NSDictionary,
              let rect = CGRect(dictionaryRepresentation: boundsDict) else { continue }
        return (pid, rect, (window[kCGWindowName as String] as? String) ?? "")
    }
    return nil
}

func capabilitiesPayload() -> [String: Any] {
    let ax = AXIsProcessTrusted()
    let sr = CGPreflightScreenCaptureAccess()
    let methods = [
        "activate", "click", "drag", "findApps", "getActionSchema", "getApp",
        "getCapabilities", "getState", "invoke", "launchApp", "listActions",
        "listApps", "listWindows", "mouseMove", "paste", "performAction",
        "pressKey", "screenshot", "scroll", "selectText", "sendKeyEvent",
        "setValue", "show", "toggleMouse", "typeText",
    ]
    return [
        "ok": true,
        "platform": "macos",
        "permissions": ["accessibility": ax, "screenRecording": sr],
        "appLevelAccessibility": ax,
        "systemInput": true,
        "keyboard": ["app"],
        "sessionLocked": sessionIsLocked(),
        "methods": methods,
        "coordinateSpace": "screenshot-pixels",
        "browser": false,
    ]
}

func statePayload() -> [String: Any] {
    var payload = statusPayload()
    payload["sessionLocked"] = sessionIsLocked()
    payload["apps"] = listAppsPayload()
    if let windows = try? listWindowsPayload(appSelector: nil)["windows"] {
        payload["windows"] = windows
    }
    return payload
}

func activateApp(_ selector: String) throws -> [String: Any] {
    let app = try resolveRunningApp(selector)
    if app.isHidden { app.unhide() }
    let activated = app.activate(options: [.activateAllWindows])
    usleep(180_000)
    return [
        "ok": true,
        "text": "Activated \(app.localizedName ?? selector).",
        "activated": activated,
        "app": appInfo(app),
    ]
}

func launchApp(_ selector: String) throws -> [String: Any] {
    let wasRunning = findRunningApp(selector) != nil
    let app = try resolveRunningApp(selector)
    if !wasRunning {
        if app.isHidden { app.unhide() }
        _ = app.activate(options: [.activateAllWindows])
        usleep(300_000)
    }
    return [
        "ok": true,
        "text": "Launched \(app.localizedName ?? selector).",
        "app": appInfo(app),
    ]
}

func showWindow(_ req: [String: Any]) throws -> [String: Any] {
    let selector = string(req, "app")?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
    let windowIDString = string(req, "windowId")?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
    var requestedWindowID: UInt32? = nil
    if !windowIDString.isEmpty {
        guard let id = UInt32(windowIDString) else {
            throw HelperError(code: "bad_request", message: "windowId must be a numeric CGWindow id")
        }
        requestedWindowID = id
    }
    var app: NSRunningApplication? = nil
    if !selector.isEmpty {
        app = try resolveRunningApp(selector)
    } else if let requestedWindowID, let details = windowDetailsForID(requestedWindowID) {
        app = NSRunningApplication(processIdentifier: pid_t(details.pid))
    } else {
        app = NSWorkspace.shared.frontmostApplication
    }
    guard let app else {
        throw HelperError(code: "app_not_found", message: "No application matched the show request.")
    }
    if app.isHidden { app.unhide() }
    let axApp = AXUIElementCreateApplication(app.processIdentifier)
    var value: AnyObject?
    let copied = AXUIElementCopyAttributeValue(axApp, "AXWindows" as CFString, &value)
    var windows: [AXUIElement] = []
    if copied == .success, let raw = value as? [AXUIElement] {
        windows = raw
    }
    if let requestedWindowID {
        if let match = windows.first(where: {
            ((axAttribute($0, "AXWindowNumber") as? NSNumber)?.uint32Value) == requestedWindowID
        }) {
            windows = [match]
        }
    }
    guard let target = windows.first else {
        // If AX has no window yet, bringing the app forward is the only useful fallback.
        if app.isHidden { app.unhide() }
        _ = app.activate(options: [.activateAllWindows])
        usleep(150_000)
        return ["ok": true, "text": "Activated \(app.localizedName ?? selector) (no accessible window to restore).", "app": appInfo(app)]
    }
    AXUIElementSetAttributeValue(target, "AXMinimized" as CFString, kCFBooleanFalse)
    usleep(150_000)
    return [
        "ok": true,
        "text": "Showed window of \(app.localizedName ?? selector).",
        "app": appInfo(app),
    ]
}

func pasteText(_ text: String, req: [String: Any]) throws -> [String: Any] {
    if IsSecureEventInputEnabled() {
        throw HelperError(code: "secure_input", message: "Secure keyboard input is active (for example, a password field). Computer Use will not paste into a secure field; ask the user to type it.")
    }
    let pasteboard = NSPasteboard.general
    pasteboard.clearContents()
    guard pasteboard.setString(text, forType: .string) else {
        throw HelperError(code: "clipboard_failed", message: "Could not write text to the system pasteboard.")
    }
    let target = try keyboardTargetApp(req)
    let mode = inputMode(req)
    let refreshTree = (req["refreshTree"] as? Bool) ?? false
    var directed = false
    if mode != "system", directedInputAvailable(), let app = target, !app.isTerminated,
       !isBlockedControlApp(app), postDirectedKey("cmd+v", pid: app.processIdentifier) {
        lastObservedApp = app
        directed = true
    }
    if !directed {
        if let reason = blockedFrontmostReason() {
            throw HelperError(code: "blocked_app", message: reason)
        }
        postKeyCode(9, flags: .maskCommand)
    }
    usleep(80_000)
    return keyboardTreeReply(prefix: "Pasted \(text.count) characters.", app: target, refresh: refreshTree, targetKey: protocolTreeTargetKey(req))
}

func mouseMovePoint(_ req: [String: Any]) throws -> [String: Any] {
    let point = try pointForLatestFrame(req)
    let src = CGEventSource(stateID: .hidSystemState)
    if let move = CGEvent(mouseEventSource: src, mouseType: .mouseMoved, mouseCursorPosition: point, mouseButton: .left) {
        move.post(tap: .cghidEventTap)
    }
    usleep(20_000)
    return ["ok": true, "text": "ok"]
}

func toggleMouseButton(_ req: [String: Any]) throws -> [String: Any] {
    let down = (req["down"] as? Bool) ?? true
    let buttonName = (string(req, "button") ?? "left").trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
    let button: CGMouseButton
    switch buttonName {
    case "right": button = .right
    case "middle": button = .center
    case "left": button = .left
    default:
        throw HelperError(code: "bad_request", message: "toggle_mouse button must be left, right or middle, got \(buttonName)")
    }
    let point: CGPoint
    if number(req, "x") != nil && number(req, "y") != nil {
        point = try pointForLatestFrame(req)
    } else {
        point = CGEvent(source: nil)?.location ?? .zero
    }
    let type: CGEventType = down ? mouseDownType(button) : mouseUpType(button)
    let src = CGEventSource(stateID: .hidSystemState)
    if let event = CGEvent(mouseEventSource: src, mouseType: type, mouseCursorPosition: point, mouseButton: button) {
        event.post(tap: .cghidEventTap)
    }
    usleep(20_000)
    return ["ok": true, "text": "ok"]
}

let modifierKeyMap: [String: CGKeyCode] = [
    "cmd": 55, "command": 55, "super": 55,
    "shift": 56,
    "alt": 58, "option": 58,
    "ctrl": 59, "control": 59,
    "fn": 63,
]

func parseKeyEventChord(_ key: String) -> (CGKeyCode, CGEventFlags)? {
    if let code = modifierKeyMap[key.lowercased()] {
        let flag: CGEventFlags
        switch code {
        case 55: flag = .maskCommand
        case 56: flag = .maskShift
        case 58: flag = .maskAlternate
        case 59: flag = .maskControl
        case 63: flag = .maskSecondaryFn
        default: flag = []
        }
        return (code, flag)
    }
    return parseCombo(key)
}

func sendKeyEventRequest(_ req: [String: Any]) throws -> [String: Any] {
    let key = string(req, "key") ?? ""
    guard !key.isEmpty, let (code, flags) = parseKeyEventChord(key) else {
        throw HelperError(code: "bad_request", message: "Unknown key for sendKeyEvent: \(key)")
    }
    let down = (req["down"] as? Bool) ?? true
    let target = try keyboardTargetApp(req)
    let mode = inputMode(req)
    var directed = false
    if mode != "system", directedInputAvailable(), let app = target, !app.isTerminated,
       !isBlockedControlApp(app) {
        let src = CGEventSource(stateID: .combinedSessionState) ?? CGEventSource(stateID: .hidSystemState)
        if let event = CGEvent(keyboardEventSource: src, virtualKey: code, keyDown: down) {
            event.flags = flags
            postEventToPid(event, app.processIdentifier)
            lastObservedApp = app
            directed = true
        }
    }
    if !directed {
        if let reason = blockedFrontmostReason() {
            throw HelperError(code: "blocked_app", message: reason)
        }
        let src = CGEventSource(stateID: .hidSystemState)
        if let event = CGEvent(keyboardEventSource: src, virtualKey: code, keyDown: down) {
            event.flags = flags
            event.post(tap: .cghidEventTap)
        }
    }
    usleep(30_000)
    let refreshTree = (req["refreshTree"] as? Bool) ?? false
    return keyboardTreeReply(prefix: "Key \(key) \(down ? "down" : "up").", app: target, refresh: refreshTree, targetKey: protocolTreeTargetKey(req))
}


/// Resolve a running app by localized name, bundle id, PID, or .app path.
/// A stopped app whose bundle id (or .app path) is given is launched in the
/// background without activating it, mirroring the object API's getApp().
func resolveRunningApp(_ selector: String?) throws -> NSRunningApplication {
    let trimmed = selector?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
    if trimmed.isEmpty {
        guard let front = NSWorkspace.shared.frontmostApplication else {
            throw HelperError(code: "app_not_found", message: "No frontmost application is available.")
        }
        return front
    }
    if let running = findRunningApp(trimmed) { return running }
    let lower = trimmed.lowercased()
    var url: URL?
    if lower.hasSuffix(".app") {
        let expanded = (trimmed as NSString).expandingTildeInPath
        if FileManager.default.fileExists(atPath: expanded) {
            url = URL(fileURLWithPath: expanded)
        }
    }
    if url == nil {
        url = NSWorkspace.shared.urlForApplication(withBundleIdentifier: trimmed)
    }
    if url == nil {
        let runningApps = NSWorkspace.shared.runningApplications
        for candidate in standardAppURLs() {
            let info = installedAppMetadata(candidate, runningApps: runningApps)
            let names = [info["displayName"], info["bundleId"], info["name"]].compactMap { $0 as? String }
            if names.contains(where: { $0.lowercased() == lower }) {
                url = candidate
                break
            }
        }
    }
    guard let appURL = url else {
        throw HelperError(code: "app_not_found", message: "No running or installed application matched \"\(trimmed)\". Use its exact name, bundle id, PID, or .app path.")
    }
    let config = NSWorkspace.OpenConfiguration()
    config.activates = false
    let semaphore = DispatchSemaphore(value: 0)
    var launched: NSRunningApplication?
    var launchError: Error?
    NSWorkspace.shared.openApplication(at: appURL, configuration: config) { app, error in
        launched = app
        launchError = error
        semaphore.signal()
    }
    _ = semaphore.wait(timeout: .now() + 5.0)
    if let launched { return launched }
    if let launchError {
        throw HelperError(code: "app_launch_failed", message: "Could not launch \(trimmed): \(launchError.localizedDescription)")
    }
    let bundleId = Bundle(url: appURL)?.bundleIdentifier
    for _ in 0..<25 {
        if let app = NSWorkspace.shared.runningApplications.first(where: { app in
            (bundleId != nil && app.bundleIdentifier == bundleId) ||
            app.bundleURL?.standardizedFileURL == appURL.standardizedFileURL
        }) {
            return app
        }
        usleep(100_000)
    }
    throw HelperError(code: "app_launch_failed", message: "Launched \(trimmed) but it never appeared in the running application list.")
}

func appInfo(_ app: NSRunningApplication) -> [String: Any] {
    [
        "app": app.localizedName ?? app.bundleIdentifier ?? "Application",
        "bundleId": app.bundleIdentifier ?? "",
        "pid": Int(app.processIdentifier),
    ]
}

func asAXElement(_ value: AnyObject?) -> AXUIElement? {
    guard let value else { return nil }
    let cf = value as CFTypeRef
    guard CFGetTypeID(cf) == AXUIElementGetTypeID() else { return nil }
    return (value as! AXUIElement)
}

func axAttribute(_ element: AXUIElement, _ name: String) -> AnyObject? {
    var value: AnyObject?
    let error = AXUIElementCopyAttributeValue(element, name as CFString, &value)
    return error == .success ? value : nil
}

func axString(_ element: AXUIElement, _ name: String) -> String {
    if let value = axAttribute(element, name) as? String { return value }
    if let number = axAttribute(element, name) as? NSNumber { return number.stringValue }
    return ""
}

/// Read several attributes in one AX round trip (the same performance shape as
/// the reference macOS helper). Returns nil so callers can fall back to single
/// attribute reads when the batch API is unavailable or returns an error.
func axBatchAttributes(_ element: AXUIElement, names: [String]) -> [String: AnyObject]? {
    var output: CFArray?
    let error = AXUIElementCopyMultipleAttributeValues(element, names as CFArray, [], &output)
    guard error == .success, let output else { return nil }
    let values = output as [AnyObject]
    guard values.count == names.count else { return nil }
    var result: [String: AnyObject] = [:]
    for (name, raw) in zip(names, values) {
        if CFGetTypeID(raw) == CFNullGetTypeID() { continue }
        if CFGetTypeID(raw) == AXValueGetTypeID() {
            let wrapped = unsafeDowncast(raw, to: AXValue.self)
            if AXValueGetType(wrapped) == .axError {
                var wrappedError = AXError.success
                guard AXValueGetValue(wrapped, .axError, &wrappedError) else { return nil }
                if wrappedError == .success { continue }
                if wrappedError == .attributeUnsupported || wrappedError == .noValue || wrappedError == .notImplemented { continue }
                return nil
            }
        }
        result[name] = raw
    }
    return result
}

func axRawString(_ raw: AnyObject?) -> String {
    if let value = raw as? String { return value }
    if let number = raw as? NSNumber { return number.stringValue }
    return ""
}

let axNodeAttributeNames = [
    kAXRoleAttribute, "AXSubrole", kAXTitleAttribute, kAXDescriptionAttribute,
    kAXValueAttribute, "AXPlaceholderValue", kAXEnabledAttribute, kAXFocusedAttribute,
    "AXSelected",
]

func axChildren(_ element: AXUIElement) -> [AXUIElement] {
    guard let raw = axAttribute(element, kAXChildrenAttribute) as? [AnyObject] else { return [] }
    return raw.compactMap { asAXElement($0) }
}

func axActionNames(_ element: AXUIElement) -> [String] {
    var names: CFArray?
    let error = AXUIElementCopyActionNames(element, &names)
    guard error == .success, let names else { return [] }
    return (names as? [String]) ?? []
}

func axIsSettable(_ element: AXUIElement, _ name: String) -> Bool {
    var settable: DarwinBoolean = false
    let error = AXUIElementIsAttributeSettable(element, name as CFString, &settable)
    return error == .success && settable.boolValue
}

func axRoleName(_ raw: String) -> String {
    let stripped = raw.hasPrefix("AX") ? String(raw.dropFirst(2)) : raw
    return stripped.lowercased()
}

func axEscape(_ text: String, limit: Int = 160) -> String {
    var value = text
        .replacingOccurrences(of: "\\", with: "\\\\")
        .replacingOccurrences(of: "\"", with: "\\\"")
        .replacingOccurrences(of: "\n", with: "\\n")
        .replacingOccurrences(of: "\r", with: "\\r")
        .replacingOccurrences(of: "\t", with: "\\t")
    if value.count > limit {
        value = String(value.prefix(limit)) + "…"
    }
    return value
}

struct AXBuildResult {
    let text: String
    let count: Int
    let truncated: Bool
    let windowTitle: String
    let elements: [String: AXUIElement]
}

func buildAXTree(appElement: AXUIElement, maxElements: Int, maxDepth: Int) -> AXBuildResult {
    var lines: [String] = []
    var elements: [String: AXUIElement] = [:]
    var nextId = 0
    var visitedCount = 0
    var truncated = false
    var visited = Set<CFHashCode>()

    let windows = (axAttribute(appElement, kAXWindowsAttribute) as? [AnyObject])?
        .compactMap { asAXElement($0) } ?? []
    let nonMenuChild = axChildren(appElement).first { child in
        axRoleName(axString(child, kAXRoleAttribute)) != "menubar"
    }
    let root = asAXElement(axAttribute(appElement, kAXFocusedWindowAttribute))
        ?? asAXElement(axAttribute(appElement, kAXMainWindowAttribute))
        ?? windows.first
        ?? nonMenuChild
        ?? appElement
    let windowTitle = axString(root, kAXTitleAttribute)

    func visit(_ element: AXUIElement, depth: Int) {
        if visitedCount >= maxElements {
            truncated = true
            return
        }
        let hash = CFHash(element)
        if visited.contains(hash) { return }
        visited.insert(hash)
        visitedCount += 1

        let batch = axBatchAttributes(element, names: axNodeAttributeNames)
        func attr(_ name: String) -> AnyObject? {
            if let batch { return batch[name] }
            return axAttribute(element, name)
        }
        let role = axRoleName(axRawString(attr(kAXRoleAttribute)))
        let roleDisplay = role.isEmpty ? "element" : role
        let title = axRawString(attr(kAXTitleAttribute))
        let description = axRawString(attr(kAXDescriptionAttribute))
        let value = axRawString(attr(kAXValueAttribute))
        let placeholder = axRawString(attr("AXPlaceholderValue"))
        let disabled = (attr(kAXEnabledAttribute) as? NSNumber)?.boolValue == false
        let focused = (attr(kAXFocusedAttribute) as? NSNumber)?.boolValue == true
        let selected = (attr("AXSelected") as? NSNumber)?.boolValue == true
        let actions = axActionNames(element)
        let pressable = actions.contains(kAXPressAction) || actions.contains("AXPick")
            || actions.contains("AXOpen") || actions.contains("AXConfirm")
        let selectable = !pressable && (role == "row" || role == "cell" || role == "listitem")
            && axIsSettable(element, kAXSelectedAttribute)
        let addressable = pressable || selectable
        let hasMeaning = !title.isEmpty || !description.isEmpty || !value.isEmpty
            || !placeholder.isEmpty || disabled || focused || selected
        // Pure layout wrappers (the group/splitgroup stacks AppKit puts around
        // every view) carry no information for the model; flatten them so only
        // real controls and their labelled containers remain. Menu bars are
        // skipped when the root was the application element because no window
        // was available.
        let transparent = (role == "group" || role == "scrollarea") && !hasMeaning && !addressable

        if !transparent {
            var parts: [String] = []
            if addressable {
                let id = String(nextId)
                nextId += 1
                elements[id] = element
                parts.append("[\(id)]")
            }
            parts.append(roleDisplay)
            if !title.isEmpty { parts.append("\"\(axEscape(title))\"") }
            if !description.isEmpty && description != title {
                parts.append("desc \"\(axEscape(description))\"")
            }
            if !value.isEmpty && value != title {
                parts.append("= \"\(axEscape(value))\"")
            }
            if !placeholder.isEmpty {
                parts.append("placeholder \"\(axEscape(placeholder))\"")
            }
            if disabled { parts.append("(disabled)") }
            if selected { parts.append("(selected)") }
            if focused && role != "cell" { parts.append("(focused)") }
            let indent = String(repeating: "  ", count: min(depth, 32))
            lines.append(indent + parts.joined(separator: " "))
        }

        let children = axChildren(element)
        if children.isEmpty { return }
        if depth >= maxDepth {
            truncated = true
            return
        }
        let childDepth = transparent ? depth : depth + 1
        for child in children {
            if role == "application", axRoleName(axString(child, kAXRoleAttribute)) == "menubar" {
                continue
            }
            visit(child, depth: childDepth)
        }
    }

    visit(root, depth: 0)
    return AXBuildResult(
        text: lines.joined(separator: "\n"),
        count: visitedCount,
        truncated: truncated,
        windowTitle: windowTitle,
        elements: elements
    )
}

var axElements: [String: AXUIElement] = [:]
var axTargetPid: pid_t = 0
var axTargetInfo: [String: Any] = [:]
var axLastMaxElements = 300
var axLastMaxDepth = 12
var axLastTreeKey: String?
var axLastTreeLines: [String] = []
var axLastTreeRevision: UInt64?

func axNormalizedLineForDiff(_ line: String) -> String {
    let trimmed = line.drop(while: { $0 == " " })
    let indent = String(line.prefix(line.count - trimmed.count))
    var rest = String(trimmed)
    if rest.hasPrefix("["), let close = rest.range(of: "] ") {
        rest = String(rest[close.upperBound...])
    }
    return indent + rest
}

func diffAXLines(previous: [String], current: [String]) -> [String] {
    let prevNorm = previous.map(axNormalizedLineForDiff)
    let currNorm = current.map(axNormalizedLineForDiff)
    var out: [String] = []
    if prevNorm.count * currNorm.count > 1_000_000 {
        let prevSet = Set(prevNorm)
        let currSet = Set(currNorm)
        for line in prevNorm where !currSet.contains(line) { out.append("- " + line) }
        for (index, line) in currNorm.enumerated() where !prevSet.contains(line) {
            out.append("+ " + current[index])
        }
        return out
    }
    let m = prevNorm.count
    let n = currNorm.count
    var dp = Array(repeating: Array(repeating: 0, count: n + 1), count: m + 1)
    if m > 0 && n > 0 {
        for i in stride(from: m - 1, through: 0, by: -1) {
            for j in stride(from: n - 1, through: 0, by: -1) {
                dp[i][j] = prevNorm[i] == currNorm[j]
                    ? dp[i + 1][j + 1] + 1
                    : max(dp[i + 1][j], dp[i][j + 1])
            }
        }
    }
    var i = 0
    var j = 0
    while i < m && j < n {
        if prevNorm[i] == currNorm[j] {
            i += 1
            j += 1
        } else if dp[i + 1][j] >= dp[i][j + 1] {
            out.append("- " + prevNorm[i])
            i += 1
        } else {
            out.append("+ " + current[j])
            j += 1
        }
    }
    while i < m {
        out.append("- " + prevNorm[i])
        i += 1
    }
    while j < n {
        out.append("+ " + current[j])
        j += 1
    }
    return out
}

func captureAXTree(app: NSRunningApplication, maxElements: Int, maxDepth: Int, showDiff: Bool = false, targetKey: String = "default") -> [String: Any] {
    let appElement = AXUIElementCreateApplication(app.processIdentifier)
    _ = AXUIElementSetMessagingTimeout(appElement, 1.5)
    // Ask AppKit/Electron apps to expose their accessibility tree even when
    // they are running in the background. Unsupported apps ignore it.
    if AXUIElementSetAttributeValue(appElement, "AXManualAccessibility" as CFString, kCFBooleanTrue as CFTypeRef) == .attributeUnsupported {
        _ = AXUIElementSetAttributeValue(appElement, "AXEnhancedUserInterface" as CFString, kCFBooleanTrue as CFTypeRef)
    }
    let built = buildAXTree(appElement: appElement, maxElements: maxElements, maxDepth: maxDepth)
    axElements = built.elements
    axTargetPid = app.processIdentifier
    axTargetInfo = appInfo(app)
    lastObservedApp = app
    axLastMaxElements = maxElements
    axLastMaxDepth = maxDepth
    let lines = built.text.isEmpty ? [] : built.text.components(separatedBy: "\n")
    let key = "\(app.processIdentifier)|\(app.bundleIdentifier ?? "")|\(app.localizedName ?? "")|\(built.windowTitle)|\(maxElements)|\(maxDepth)"
    let previousRevision = (showDiff && axLastTreeKey == key) ? axLastTreeRevision : nil
    let body: String
    var changed = true
    if showDiff {
        if axLastTreeKey == key {
            let diff = diffAXLines(previous: axLastTreeLines, current: lines)
            changed = !diff.isEmpty
            body = changed
                ? "Changes since the previous accessibility tree (+ added, - removed):\n" + diff.joined(separator: "\n")
                : "No accessibility tree changes since the previous comparable observation."
        } else {
            body = "No comparable previous tree; showing full tree.\n" + built.text
        }
    } else {
        body = built.text
    }
    protocolTreeSequence &+= 1
    let revision = protocolTreeSequence
    protocolTreeRevisions[targetKey] = revision
    axLastTreeKey = key
    axLastTreeLines = lines
    axLastTreeRevision = revision
    let name = app.localizedName ?? app.bundleIdentifier ?? "Application"
    let windowPart = built.windowTitle.isEmpty ? "" : ", window \"\(axEscape(built.windowTitle, limit: 120))\""
    let countPart = built.truncated
        ? "\(built.count) elements, truncated (raise maxElements/maxDepth for more)"
        : "\(built.count) elements"
    let header = "Accessibility tree for \(name) (\(app.bundleIdentifier ?? "unknown")) pid \(app.processIdentifier)\(windowPart) — \(countPart):"
    var text = body.isEmpty ? header : header + "\n" + body
    text += "\ntreeRevision: \(revision)"
    var payload: [String: Any] = [
        "ok": true,
        "text": text,
        "app": axTargetInfo,
        "windowTitle": built.windowTitle,
        "elementCount": built.count,
        "actionableCount": built.elements.count,
        "truncated": built.truncated,
        "treeRevision": Int(revision),
    ]
    if showDiff {
        payload["diff"] = true
        payload["changed"] = changed
        if let previousRevision {
            payload["previousTreeRevision"] = Int(previousRevision)
        }
    }
    return payload
}

func buildAXTreePayload(req: [String: Any]) throws -> [String: Any] {
    if !AXIsProcessTrusted() {
        throw HelperError(code: "permission_accessibility", message: "Accessibility permission is not granted to FutureOS Computer Use. Enable it in System Settings → Privacy & Security → Accessibility and retry.")
    }
    let selector = string(req, "app")
    let app = try resolveRunningApp(selector)
    let maxElements = Int(max(20.0, min(1000.0, number(req, "maxElements") ?? 300.0)))
    let maxDepth = Int(max(1.0, min(32.0, number(req, "maxDepth") ?? 12.0)))
    let showDiff = (req["showDiff"] as? Bool) ?? false
    return captureAXTree(app: app, maxElements: maxElements, maxDepth: maxDepth, showDiff: showDiff, targetKey: protocolTreeTargetKey(req))
}

func invokeElement(_ req: [String: Any]) throws -> [String: Any] {
    if !AXIsProcessTrusted() {
        throw HelperError(code: "permission_accessibility", message: "Accessibility permission is not granted to FutureOS Computer Use. Enable it in System Settings → Privacy & Security → Accessibility and retry.")
    }
    guard let id = string(req, "id"), !id.isEmpty else {
        throw HelperError(code: "bad_request", message: "Action=invoke requires `id` from the latest action=tree result.")
    }
    guard let element = axElements[id] else {
        throw HelperError(code: "stale_element", message: "No element id \(id) in the latest accessibility tree. Call action=tree again.")
    }
    let role = axRoleName(axString(element, kAXRoleAttribute))
    let title = axString(element, kAXTitleAttribute)
    let actions = axActionNames(element)
    let action: String
    if actions.contains(kAXPressAction) {
        action = kAXPressAction
    } else if actions.contains("AXPick") {
        action = "AXPick"
    } else if actions.contains("AXOpen") {
        action = "AXOpen"
    } else if actions.contains("AXConfirm") {
        action = "AXConfirm"
    } else {
        throw HelperError(code: "no_action", message: "Element \(id) (\(role.isEmpty ? "element" : role) \"\(title)\") advertises no supported action (AXPress/AXPick/AXOpen/AXConfirm). Actions: \(actions.joined(separator: ", "))")
    }
    let error = AXUIElementPerformAction(element, action as CFString)
    guard error == .success else {
        throw HelperError(code: "ax_action_failed", message: "AX \(action) failed on element \(id) (AXError \(error.rawValue)).")
    }
    let label = title.isEmpty ? (role.isEmpty ? "element" : role) : "\(role.isEmpty ? "element" : role) \"\(title)\""
    var text = "Invoked \(label) [\(id)] with \(action)."
    var payload: [String: Any] = ["ok": true, "dispatched": true, "elementId": id, "text": text]
    let shouldRefresh = (req["refresh"] as? Bool) ?? true
    if shouldRefresh, axTargetPid > 0, let app = NSRunningApplication(processIdentifier: axTargetPid) {
        let fresh = captureAXTree(app: app, maxElements: axLastMaxElements, maxDepth: axLastMaxDepth, targetKey: protocolTreeTargetKey(req))
        if let freshText = fresh["text"] as? String {
            text += "\n" + freshText
            payload["text"] = text
        }
        payload["elementCount"] = fresh["elementCount"]
        payload["truncated"] = fresh["truncated"]
        payload["app"] = axTargetInfo
        payload["treeRevision"] = fresh["treeRevision"]
    }
    payload["frontmost"] = frontmostInfo()
    return payload
}

func selectElement(_ req: [String: Any]) throws -> [String: Any] {
    if !AXIsProcessTrusted() {
        throw HelperError(code: "permission_accessibility", message: "Accessibility permission is not granted to FutureOS Computer Use. Enable it in System Settings → Privacy & Security → Accessibility and retry.")
    }
    guard let id = string(req, "id"), !id.isEmpty else {
        throw HelperError(code: "bad_request", message: "Action=select requires `id` from the latest action=tree result.")
    }
    guard let element = axElements[id] else {
        throw HelperError(code: "stale_element", message: "No element id \(id) in the latest accessibility tree. Call action=tree again.")
    }
    var target = element
    if !axIsSettable(target, kAXSelectedAttribute) {
        var current = element
        for _ in 0..<4 {
            guard let parent = asAXElement(axAttribute(current, kAXParentAttribute)) else { break }
            if axIsSettable(parent, kAXSelectedAttribute) { target = parent; break }
            current = parent
        }
    }
    guard axIsSettable(target, kAXSelectedAttribute) else {
        let role = axRoleName(axString(element, kAXRoleAttribute))
        throw HelperError(code: "no_action", message: "Element \(id) (\(role.isEmpty ? "element" : role)) is not selectable (AXSelected is not settable).")
    }
    let error = AXUIElementSetAttributeValue(target, kAXSelectedAttribute as CFString, kCFBooleanTrue)
    guard error == .success else {
        throw HelperError(code: "ax_action_failed", message: "AXSelected failed on element \(id) (AXError \(error.rawValue)).")
    }
    let role = axRoleName(axString(element, kAXRoleAttribute))
    let title = axString(element, kAXTitleAttribute)
    let label = title.isEmpty ? (role.isEmpty ? "element" : role) : "\(role.isEmpty ? "element" : role) \"\(title)\""
    var text = "Selected \(label) [\(id)]."
    var payload: [String: Any] = ["ok": true, "dispatched": true, "elementId": id, "text": text]
    let shouldRefresh = (req["refresh"] as? Bool) ?? true
    if shouldRefresh, axTargetPid > 0, let app = NSRunningApplication(processIdentifier: axTargetPid) {
        let fresh = captureAXTree(app: app, maxElements: axLastMaxElements, maxDepth: axLastMaxDepth, targetKey: protocolTreeTargetKey(req))
        if let freshText = fresh["text"] as? String {
            text += "\n" + freshText
            payload["text"] = text
        }
        payload["elementCount"] = fresh["elementCount"]
        payload["actionableCount"] = fresh["actionableCount"]
        payload["truncated"] = fresh["truncated"]
        payload["app"] = axTargetInfo
        payload["treeRevision"] = fresh["treeRevision"]
    }
    payload["frontmost"] = frontmostInfo()
    return payload
}

func axElementForAction(_ req: [String: Any], action: String) throws -> (String, AXUIElement) {
    if !AXIsProcessTrusted() {
        throw HelperError(code: "permission_accessibility", message: "Accessibility permission is not granted to FutureOS Computer Use. Enable it in System Settings → Privacy & Security → Accessibility and retry.")
    }
    guard let id = string(req, "id"), !id.isEmpty else {
        throw HelperError(code: "bad_request", message: "Action=\(action) requires `id` from the latest action=tree result.")
    }
    guard let element = axElements[id] else {
        throw HelperError(code: "stale_element", message: "No element id \(id) in the latest accessibility tree. Call action=tree again.")
    }
    return (id, element)
}

func axElementLabel(_ element: AXUIElement, _ id: String) -> String {
    let role = axRoleName(axString(element, kAXRoleAttribute))
    let title = axString(element, kAXTitleAttribute)
    let base = role.isEmpty ? "element" : role
    return title.isEmpty ? "\(base) [\(id)]" : "\(base) \"\(title)\" [\(id)]"
}

func axValueFromJSON(_ raw: Any) -> CFTypeRef? {
    if let value = raw as? String { return value as CFString }
    if let value = raw as? NSNumber { return value }
    if let value = raw as? Bool { return NSNumber(value: value) }
    return nil
}

func refreshAXAfterAction(_ req: [String: Any], prefix: String) -> [String: Any] {
    let refresh = (req["refreshTree"] as? Bool) ?? true
    var payload: [String: Any] = ["ok": true, "dispatched": true, "text": prefix]
    if refresh {
        let target: NSRunningApplication? = lastObservedApp
            ?? (axTargetPid > 0 ? NSRunningApplication(processIdentifier: axTargetPid) : nil)
            ?? NSWorkspace.shared.frontmostApplication
        if let app = target, !app.isTerminated {
            let fresh = captureAXTree(app: app, maxElements: axLastMaxElements, maxDepth: axLastMaxDepth, targetKey: protocolTreeTargetKey(req))
            if let freshText = fresh["text"] as? String {
                payload["text"] = prefix + "\n" + freshText
            }
            for key in ["elementCount", "actionableCount", "truncated", "app", "windowTitle", "treeRevision"] {
                if let value = fresh[key] { payload[key] = value }
            }
        }
    }
    payload["frontmost"] = frontmostInfo()
    return payload
}

func setValueElement(_ req: [String: Any]) throws -> [String: Any] {
    let (id, element) = try axElementForAction(req, action: "set_value")
    guard let raw = req["value"] else {
        throw HelperError(code: "bad_request", message: "Action=set_value requires a `value`.")
    }
    guard let cfValue = axValueFromJSON(raw) else {
        throw HelperError(code: "bad_request", message: "Action=set_value expects a string, number, or boolean value.")
    }
    var attribute = kAXValueAttribute
    if !axIsSettable(element, attribute) {
        if axIsSettable(element, "AXSelectedText") && raw is String {
            attribute = "AXSelectedText"
        } else {
            throw HelperError(code: "no_action", message: "Element \(axElementLabel(element, id)) is not settable (AXValue is not settable).")
        }
    }
    let error = AXUIElementSetAttributeValue(element, attribute as CFString, cfValue)
    guard error == .success else {
        throw HelperError(code: "ax_action_failed", message: "AX \(attribute) set failed on element \(id) (AXError \(error.rawValue)).")
    }
    return refreshAXAfterAction(req, prefix: "Set value of \(axElementLabel(element, id)).")
}

func performActionElement(_ req: [String: Any]) throws -> [String: Any] {
    let (id, element) = try axElementForAction(req, action: "perform_action")
    guard let requested = (string(req, "axAction") ?? string(req, "action_name"))?.trimmingCharacters(in: .whitespacesAndNewlines), !requested.isEmpty else {
        throw HelperError(code: "bad_request", message: "Action=perform_action requires `axAction` from action=list_actions.")
    }
    let actions = axActionNames(element)
    guard let action = actions.first(where: { $0 == requested })
        ?? actions.first(where: { $0.caseInsensitiveCompare(requested) == .orderedSame }) else {
        throw HelperError(code: "no_action", message: "Element \(axElementLabel(element, id)) does not advertise action `\(requested)`. Actions: \(actions.isEmpty ? "(none)" : actions.joined(separator: ", "))")
    }
    let error = AXUIElementPerformAction(element, action as CFString)
    guard error == .success else {
        throw HelperError(code: "ax_action_failed", message: "AX \(action) failed on element \(id) (AXError \(error.rawValue)).")
    }
    return refreshAXAfterAction(req, prefix: "Performed \(action) on \(axElementLabel(element, id)).")
}

func selectTextElement(_ req: [String: Any]) throws -> [String: Any] {
    let (id, element) = try axElementForAction(req, action: "select_text")
    guard let needle = string(req, "text"), !needle.isEmpty else {
        throw HelperError(code: "bad_request", message: "Action=select_text requires non-empty `text`.")
    }
    let selectionType = (string(req, "selectionType") ?? "text").lowercased()
    guard ["text", "cursor_before", "cursor_after"].contains(selectionType) else {
        throw HelperError(code: "bad_request", message: "`selectionType` must be text, cursor_before, or cursor_after.")
    }
    let value = axRawString(axAttribute(element, kAXValueAttribute))
    let ns = value as NSString
    let prefix = string(req, "prefix")
    let suffix = string(req, "suffix")
    var search = NSRange(location: 0, length: ns.length)
    var found: NSRange?
    while search.length > 0 {
        let candidate = ns.range(of: needle, options: [.literal], range: search)
        if candidate.location == NSNotFound { break }
        let before = ns.substring(to: candidate.location)
        let after = ns.substring(from: NSMaxRange(candidate))
        let prefixOK = prefix == nil || before.hasSuffix(prefix!)
        let suffixOK = suffix == nil || after.hasPrefix(suffix!)
        if prefixOK && suffixOK {
            found = candidate
            break
        }
        let next = NSMaxRange(candidate)
        if next >= ns.length { break }
        search = NSRange(location: next, length: ns.length - next)
    }
    guard let occurrence = found else {
        throw HelperError(code: "text_not_found", message: "Text `\(needle)` was not found in element \(axElementLabel(element, id)).")
    }
    guard axIsSettable(element, "AXSelectedTextRange") else {
        throw HelperError(code: "no_action", message: "Element \(axElementLabel(element, id)) does not support AXSelectedTextRange.")
    }
    let selected: NSRange
    switch selectionType {
    case "cursor_before":
        selected = NSRange(location: occurrence.location, length: 0)
    case "cursor_after":
        selected = NSRange(location: NSMaxRange(occurrence), length: 0)
    default:
        selected = occurrence
    }
    var cfRange = CFRange(location: selected.location, length: selected.length)
    guard let axRange = AXValueCreate(.cfRange, &cfRange) else {
        throw HelperError(code: "ax_action_failed", message: "Could not create AX range value.")
    }
    let error = AXUIElementSetAttributeValue(element, "AXSelectedTextRange" as CFString, axRange as CFTypeRef)
    guard error == .success else {
        throw HelperError(code: "ax_action_failed", message: "AXSelectedTextRange failed on element \(id) (AXError \(error.rawValue)).")
    }
    let verb = selectionType == "text" ? "Selected text on" : "Placed cursor on"
    return refreshAXAfterAction(req, prefix: "\(verb) \(axElementLabel(element, id)).")
}

func listActionsElement(_ req: [String: Any]) throws -> [String: Any] {
    let (id, element) = try axElementForAction(req, action: "list_actions")
    let actions = axActionNames(element)
    let text = actions.isEmpty
        ? "Element [\(id)] advertises no accessibility actions."
        : "Actions for element [\(id)]: " + actions.joined(separator: ", ")
    return ["ok": true, "text": text, "elementId": id, "actions": actions]
}

/// Largest non-zero-layer on-screen window owned by the app, from the window
/// server list. Bounds are global points with the main display's top-left at 0,0.
func mainWindowInfo(for app: NSRunningApplication) -> (windowID: UInt32, bounds: CGRect, title: String)? {
    guard let list = CGWindowListCopyWindowInfo([.optionOnScreenOnly, .excludeDesktopElements], kCGNullWindowID) as? [[String: Any]] else {
        return nil
    }
    var best: (windowID: UInt32, bounds: CGRect, title: String)?
    var bestArea: CGFloat = 0
    for window in list {
        guard let pid = window[kCGWindowOwnerPID as String] as? Int, pid == Int(app.processIdentifier) else { continue }
        let layer = (window[kCGWindowLayer as String] as? Int) ?? 0
        if layer != 0 { continue }
        if let alpha = window[kCGWindowAlpha as String] as? Double, alpha <= 0 { continue }
        guard let boundsDict = window[kCGWindowBounds as String] as? NSDictionary,
              let rect = CGRect(dictionaryRepresentation: boundsDict) else { continue }
        if rect.width < 40 || rect.height < 40 { continue }
        let area = rect.width * rect.height
        if area > bestArea {
            bestArea = area
            let number = window[kCGWindowNumber as String] as? Int ?? 0
            if number > 0 {
                best = (UInt32(number), rect, (window[kCGWindowName as String] as? String) ?? "")
            }
        }
    }
    return best
}

/// Capture one app's main window at its native pixel size (even when another
/// window covers it), scale only if its longest edge exceeds `maxEdge`, and
/// record a frame whose bounds map screenshot pixels back to global points.
func captureAppWindowJpeg(app: NSRunningApplication, maxEdge: CGFloat, windowID: UInt32? = nil) throws -> (Data, Int, Int, ScreenFrame, String) {
    if !CGPreflightScreenCaptureAccess() {
        throw screenRecordingPermissionError()
    }
    let info: (windowID: UInt32, bounds: CGRect, title: String)
    if let windowID {
        guard let details = windowDetailsForID(windowID) else {
            throw HelperError(code: "no_window", message: "No visible window with id \(windowID). Call action=list_windows to refresh window ids.")
        }
        info = (windowID, details.bounds, details.title)
    } else {
        guard let main = mainWindowInfo(for: app) else {
            let name = app.localizedName ?? app.bundleIdentifier ?? "the app"
            throw HelperError(code: "no_window", message: "No visible window for \(name). Bring its window on screen, or call action=screenshot without `app` for the full screen.")
        }
        info = main
    }
    var original: CGImage?
    if #available(macOS 14.0, *) {
        let (image, error) = screenCaptureKitImage(displayID: nil, windowID: info.windowID, timeout: screenCaptureKitTimeout)
        if let image {
            original = image
        } else if let error, isScreenCapturePermissionError(error) {
            throw screenRecordingPermissionError()
        }
    }
    if original == nil {
        original = try runScreencapture(arguments: ["-x", "-o", "-t", "png", "-l", String(info.windowID)])
    }
    guard let original else {
        throw HelperError(code: "capture_failed", message: "screencapture produced no readable image")
    }
    guard let scaled = scaleImage(original, maxEdge: maxEdge, allowUpscale: false) else {
        throw HelperError(code: "capture_failed", message: "could not resample window screenshot")
    }
    let jpeg = try encodeJpeg(scaled)
    let frame = ScreenFrame(imageWidth: CGFloat(scaled.width), imageHeight: CGFloat(scaled.height), screenBounds: info.bounds)
    installScreenshotBase(
        image: scaled,
        frame: frame,
        app: app,
        windowId: windowID.map { String($0) },
        windowTitle: info.title
    )
    lastObservedApp = app
    return (jpeg, scaled.width, scaled.height, frame, info.title)
}

func windowScreenshotPayload(app: NSRunningApplication, maxEdge: CGFloat, windowID: UInt32? = nil, persist: Bool = true) throws -> [String: Any] {
    let (jpeg, w, h, frame, title) = try captureAppWindowJpeg(app: app, maxEdge: maxEdge, windowID: windowID)
    let name = app.localizedName ?? app.bundleIdentifier ?? "Application"
    let windowLabel = title.isEmpty ? "" : "window \"\(title)\" owned by "
    let savedPath = persist ? saveScreenshotFile(jpeg) : nil
    var text = "Screenshot attached: \(w)x\(h) pixels of \(windowLabel)\(name). Coordinates for the next action are integer pixels in THIS image, origin (0,0) at the top-left."
    if let savedPath { text += "\nSaved image: \(savedPath)" }
    if let frameId = protocolCurrentFrameId { text += "\nframeId: \(frameId)" }
    var payload: [String: Any] = [
        "ok": true,
        "text": text,
        "image": jpeg.base64EncodedString(),
        "frontmost": frontmostInfo(),
        "app": appInfo(app),
        "windowTitle": title,
        "windowId": windowID.map { String($0) } ?? NSNull(),
        "screenPoints": [
            "width": Int(frame.screenBounds.width),
            "height": Int(frame.screenBounds.height),
        ],
    ]
    payload.merge(screenshotDimensionFields(width: w, height: h)) { _, new in new }
    if let savedPath { payload["path"] = savedPath }
    if let frameId = protocolCurrentFrameId { payload["frameId"] = Int(frameId) }
    return payload
}

// ─── Input events ──────────────────────────────────────────────────────────

func postKeyCode(_ code: CGKeyCode, flags: CGEventFlags) {
    let src = CGEventSource(stateID: .hidSystemState)
    guard let down = CGEvent(keyboardEventSource: src, virtualKey: code, keyDown: true),
          let up = CGEvent(keyboardEventSource: src, virtualKey: code, keyDown: false) else { return }
    down.flags = flags
    down.post(tap: .cghidEventTap)
    usleep(40000)
    up.flags = flags
    up.post(tap: .cghidEventTap)
    usleep(40000)
}

func postText(_ text: String) {
    let src = CGEventSource(stateID: .hidSystemState)
    let chars = Array(text.utf16)
    var idx = 0
    while idx < chars.count {
        let end = min(idx + 16, chars.count)
        let chunk = Array(chars[idx..<end])
        guard let down = CGEvent(keyboardEventSource: src, virtualKey: 0, keyDown: true),
              let up = CGEvent(keyboardEventSource: src, virtualKey: 0, keyDown: false) else { break }
        down.keyboardSetUnicodeString(stringLength: chunk.count, unicodeString: chunk)
        down.post(tap: .cghidEventTap)
        usleep(15000)
        up.keyboardSetUnicodeString(stringLength: chunk.count, unicodeString: chunk)
        up.post(tap: .cghidEventTap)
        usleep(25000)
        idx = end
    }
}

func clickAt(_ point: CGPoint, button: CGMouseButton, count: Int) {
    let src = CGEventSource(stateID: .hidSystemState)
    guard let move = CGEvent(mouseEventSource: src, mouseType: .mouseMoved, mouseCursorPosition: point, mouseButton: button) else { return }
    move.post(tap: .cghidEventTap)
    usleep(60000)
    let downType: CGEventType = mouseDownType(button)
    let upType: CGEventType = mouseUpType(button)
    for c in 1...max(1, count) {
        guard let down = CGEvent(mouseEventSource: src, mouseType: downType, mouseCursorPosition: point, mouseButton: button),
              let up = CGEvent(mouseEventSource: src, mouseType: upType, mouseCursorPosition: point, mouseButton: button) else { return }
        down.setIntegerValueField(.mouseEventClickState, value: Int64(c))
        down.post(tap: .cghidEventTap)
        usleep(50000)
        up.setIntegerValueField(.mouseEventClickState, value: Int64(c))
        up.post(tap: .cghidEventTap)
        usleep(60000)
    }
}


// ─── App / window-directed input (SkyLight) ────────────────────────────────
// Mirrors DSH's background input path: events are posted to the target PID
// and stamped with the destination window + window-local point, so clicks and
// keystrokes go to the observed app without stealing focus or moving the
// system pointer. Falls back to global HID events when unavailable.

typealias PostToPIDFn = @convention(c) (pid_t, CGEvent) -> Void
typealias SetWindowLocationFn = @convention(c) (CGEvent, CGFloat, CGFloat) -> Void
typealias SetIntegerFieldFn = @convention(c) (CGEvent, UInt32, Int64) -> Void

let skyLightHandle: UnsafeMutableRawPointer? = dlopen(
    "/System/Library/PrivateFrameworks/SkyLight.framework/SkyLight",
    RTLD_LAZY | RTLD_LOCAL
)
func skySymbol<T>(_ name: String, _ type: T.Type) -> T? {
    guard let handle = skyLightHandle, let symbol = dlsym(handle, name) else { return nil }
    return unsafeBitCast(symbol, to: T.self)
}
let skyPostToPid: PostToPIDFn? = skySymbol("SLEventPostToPid", PostToPIDFn.self)
let skySetWindowLocation: SetWindowLocationFn? = skySymbol("CGEventSetWindowLocation", SetWindowLocationFn.self)
let skySetIntegerField: SetIntegerFieldFn? = skySymbol("SLEventSetIntegerValueField", SetIntegerFieldFn.self)

func directedInputAvailable() -> Bool {
    skyPostToPid != nil && skySetWindowLocation != nil && skySetIntegerField != nil
}

func postEventToPid(_ event: CGEvent, _ pid: pid_t) {
    event.timestamp = DispatchTime.now().uptimeNanoseconds
    event.setIntegerValueField(.eventTargetUnixProcessID, value: Int64(pid))
    if let post = skyPostToPid {
        post(pid, event)
    } else {
        event.postToPid(pid)
    }
}

func stampWindow(_ event: CGEvent, pid: pid_t, windowID: UInt32, local: CGPoint) -> Bool {
    guard let setLocation = skySetWindowLocation, let setInt = skySetIntegerField else { return false }
    setLocation(event, local.x, local.y)
    setInt(event, 40, Int64(pid))
    for field: UInt32 in [51, 91, 92] {
        setInt(event, field, Int64(windowID))
    }
    return true
}

struct DirectedWindow {
    let app: NSRunningApplication
    let windowID: UInt32
    let bounds: CGRect
}

func isBlockedControlApp(_ app: NSRunningApplication) -> Bool {
    if app.processIdentifier == getpid() { return true }
    let bundle = (app.bundleIdentifier ?? "").lowercased()
    let name = (app.localizedName ?? "").lowercased()
    return bundle.hasPrefix("com.futureos.") || name == "futureos"
}

func inputMode(_ req: [String: Any]) -> String {
    (string(req, "input") ?? "auto").lowercased()
}

/// Most recently observed application is the default keyboard recipient, so a
/// later focus change (notification, user click) does not misroute typing.
func keyboardTargetApp(_ req: [String: Any]) throws -> NSRunningApplication? {
    if let selector = string(req, "app")?.trimmingCharacters(in: .whitespacesAndNewlines), !selector.isEmpty {
        return try resolveRunningApp(selector)
    }
    if let app = currentFrameApp, !app.isTerminated { return app }
    if let app = lastObservedApp, !app.isTerminated { return app }
    if axTargetPid > 0, let app = NSRunningApplication(processIdentifier: axTargetPid), !app.isTerminated { return app }
    return NSWorkspace.shared.frontmostApplication
}

/// Resolve the destination window for a pointer action. A window-scoped
/// screenshot targets that app's window even when covered; a full-screen frame
/// resolves the topmost layer-0 window under the click point.
func directedWindowForPoint(_ req: [String: Any], screenPoint: CGPoint) -> DirectedWindow? {
    if let selector = string(req, "app")?.trimmingCharacters(in: .whitespacesAndNewlines), !selector.isEmpty {
        guard let app = try? resolveRunningApp(selector), let info = mainWindowInfo(for: app) else { return nil }
        return DirectedWindow(app: app, windowID: info.windowID, bounds: info.bounds)
    }
    if let app = currentFrameApp, !app.isTerminated, let info = mainWindowInfo(for: app) {
        return DirectedWindow(app: app, windowID: info.windowID, bounds: info.bounds)
    }
    guard let list = CGWindowListCopyWindowInfo([.optionOnScreenOnly, .excludeDesktopElements], kCGNullWindowID) as? [[String: Any]] else {
        return nil
    }
    for window in list {
        guard let pid = window[kCGWindowOwnerPID as String] as? Int, pid != Int(getpid()) else { continue }
        let layer = (window[kCGWindowLayer as String] as? Int) ?? 0
        if layer != 0 { continue }
        if let alpha = window[kCGWindowAlpha as String] as? Double, alpha <= 0 { continue }
        guard let boundsDict = window[kCGWindowBounds as String] as? NSDictionary,
              let rect = CGRect(dictionaryRepresentation: boundsDict), rect.width >= 40, rect.height >= 40,
              rect.contains(screenPoint) else { continue }
        guard let number = window[kCGWindowNumber as String] as? Int, number > 0,
              let app = NSRunningApplication(processIdentifier: pid_t(pid)), !app.isTerminated else { continue }
        return DirectedWindow(app: app, windowID: UInt32(number), bounds: rect)
    }
    return nil
}

func directedMouseEvent(_ type: CGEventType, screen: CGPoint, local: CGPoint, button: CGMouseButton, window: DirectedWindow,
                        clickState: Int64, group: Int64, number: Int64?) -> Bool {
    let src = CGEventSource(stateID: .combinedSessionState) ?? CGEventSource(stateID: .hidSystemState)
    guard let event = CGEvent(mouseEventSource: src, mouseType: type, mouseCursorPosition: screen, mouseButton: button) else { return false }
    event.flags = []
    guard let setInt = skySetIntegerField,
          stampWindow(event, pid: window.app.processIdentifier, windowID: window.windowID, local: local) else { return false }
    let fields: [(UInt32, Int64)] = [(1, clickState), (3, Int64(button.rawValue)), (7, 3), (58, group)]
    for (field, value) in fields { setInt(event, field, value) }
    if let number { setInt(event, 0, number) }
    postEventToPid(event, window.app.processIdentifier)
    return true
}

func mouseDownType(_ button: CGMouseButton) -> CGEventType {
    switch button {
    case .right: return .rightMouseDown
    case .center: return .otherMouseDown
    default: return .leftMouseDown
    }
}
func mouseUpType(_ button: CGMouseButton) -> CGEventType {
    switch button {
    case .right: return .rightMouseUp
    case .center: return .otherMouseUp
    default: return .leftMouseUp
    }
}
func mouseDragType(_ button: CGMouseButton) -> CGEventType {
    switch button {
    case .right: return .rightMouseDragged
    case .center: return .otherMouseDragged
    default: return .leftMouseDragged
    }
}

func postDirectedClick(screen: CGPoint, window: DirectedWindow, button: CGMouseButton, count: Int) -> Bool {
    let local = CGPoint(x: screen.x - window.bounds.origin.x, y: screen.y - window.bounds.origin.y)
    let group = Int64(bitPattern: DispatchTime.now().uptimeNanoseconds)
    guard directedMouseEvent(.mouseMoved, screen: screen, local: local, button: .left, window: window,
                             clickState: 0, group: group, number: button == .left ? 2 : nil) else { return false }
    usleep(15_000)
    for index in 1...max(1, count) {
        guard directedMouseEvent(mouseDownType(button), screen: screen, local: local, button: button, window: window,
                                 clickState: Int64(index), group: group, number: button == .left ? 3 : nil) else { return false }
        usleep(20_000)
        guard directedMouseEvent(mouseUpType(button), screen: screen, local: local, button: button, window: window,
                                 clickState: Int64(index), group: group, number: button == .left ? 3 : nil) else { return false }
        usleep(70_000)
    }
    return true
}

func postDirectedDrag(from: CGPoint, to: CGPoint, window: DirectedWindow, steps: Int) -> Bool {
    let group = Int64(bitPattern: DispatchTime.now().uptimeNanoseconds)
    func local(_ p: CGPoint) -> CGPoint { CGPoint(x: p.x - window.bounds.origin.x, y: p.y - window.bounds.origin.y) }
    guard directedMouseEvent(.mouseMoved, screen: from, local: local(from), button: .left, window: window,
                             clickState: 1, group: group, number: 2) else { return false }
    usleep(30_000)
    guard directedMouseEvent(.leftMouseDown, screen: from, local: local(from), button: .left, window: window,
                             clickState: 1, group: group, number: 3) else { return false }
    usleep(30_000)
    for i in 1...steps {
        let t = CGFloat(i) / CGFloat(steps)
        let p = CGPoint(x: from.x + (to.x - from.x) * t, y: from.y + (to.y - from.y) * t)
        guard directedMouseEvent(.leftMouseDragged, screen: p, local: local(p), button: .left, window: window,
                                 clickState: 1, group: group, number: 3) else { return false }
        usleep(20_000)
    }
    usleep(30_000)
    return directedMouseEvent(.leftMouseUp, screen: to, local: local(to), button: .left, window: window,
                              clickState: 1, group: group, number: 3)
}

func postDirectedScroll(point: CGPoint?, dy: Int32, dx: Int32, window: DirectedWindow) -> Bool {
    let screen: CGPoint
    if let point { screen = point } else {
        screen = CGPoint(x: window.bounds.midX, y: window.bounds.midY)
    }
    let local = CGPoint(x: screen.x - window.bounds.origin.x, y: screen.y - window.bounds.origin.y)
    let src = CGEventSource(stateID: .combinedSessionState) ?? CGEventSource(stateID: .hidSystemState)
    let group = Int64(bitPattern: DispatchTime.now().uptimeNanoseconds)
    guard directedMouseEvent(.mouseMoved, screen: screen, local: local, button: .left, window: window,
                             clickState: 0, group: group, number: 2) else { return false }
    usleep(15_000)
    guard let wheel = CGEvent(scrollWheelEvent2Source: src, units: .pixel, wheelCount: 2, wheel1: dy, wheel2: dx, wheel3: 0) else { return false }
    wheel.location = screen
    wheel.flags = []
    guard stampWindow(wheel, pid: window.app.processIdentifier, windowID: window.windowID, local: local) else { return false }
    postEventToPid(wheel, window.app.processIdentifier)
    usleep(30_000)
    return true
}

func parseDirectedChord(_ combo: String) -> (keyCode: CGKeyCode, mods: [(CGKeyCode, CGEventFlags)])? {
    if combo == "+" {
        return (24, [(56, .maskShift)])
    }
    var parts = combo.lowercased().split(separator: "+").map(String.init)
    guard let key = parts.popLast(), let code = keyMap[key] else { return nil }
    var mods: [(CGKeyCode, CGEventFlags)] = []
    for name in parts {
        switch name {
        case "cmd", "command", "super": mods.append((55, .maskCommand))
        case "shift": mods.append((56, .maskShift))
        case "alt", "option": mods.append((58, .maskAlternate))
        case "ctrl", "control": mods.append((59, .maskControl))
        case "fn": mods.append((63, .maskSecondaryFn))
        default: break
        }
    }
    return (code, mods)
}

func postDirectedKey(_ combo: String, pid: pid_t) -> Bool {
    guard let chord = parseDirectedChord(combo) else { return false }
    let src = CGEventSource(stateID: .combinedSessionState) ?? CGEventSource(stateID: .hidSystemState)
    var flags: CGEventFlags = []
    var events: [(down: CGEvent, up: CGEvent)] = []
    for (modCode, modFlag) in chord.mods {
        let releasedFlags = flags
        flags.insert(modFlag)
        guard let down = CGEvent(keyboardEventSource: src, virtualKey: modCode, keyDown: true),
              let up = CGEvent(keyboardEventSource: src, virtualKey: modCode, keyDown: false) else { return false }
        down.flags = flags
        up.flags = releasedFlags
        events.append((down, up))
    }
    let releasedFlags = flags
    guard let down = CGEvent(keyboardEventSource: src, virtualKey: chord.keyCode, keyDown: true),
          let up = CGEvent(keyboardEventSource: src, virtualKey: chord.keyCode, keyDown: false) else { return false }
    down.flags = flags
    up.flags = releasedFlags
    events.append((down, up))
    for event in events {
        postEventToPid(event.down, pid)
        usleep(8_000)
    }
    for event in events.reversed() {
        postEventToPid(event.up, pid)
        usleep(8_000)
    }
    return true
}

func postDirectedText(_ text: String, pid: pid_t) -> Bool {
    if text.isEmpty { return true }
    let src = CGEventSource(stateID: .combinedSessionState) ?? CGEventSource(stateID: .hidSystemState)
    let scalars = text.replacingOccurrences(of: "\r\n", with: "\n").unicodeScalars
    for scalar in scalars {
        let code: CGKeyCode = scalar == "\n" ? 36 : (scalar == "\t" ? 48 : 0)
        guard let down = CGEvent(keyboardEventSource: src, virtualKey: code, keyDown: true),
              let up = CGEvent(keyboardEventSource: src, virtualKey: code, keyDown: false) else { return false }
        down.flags = []
        up.flags = []
        if code == 0 {
            let units = Array(String(scalar).utf16)
            units.withUnsafeBufferPointer { buffer in
                down.keyboardSetUnicodeString(stringLength: buffer.count, unicodeString: buffer.baseAddress!)
                up.keyboardSetUnicodeString(stringLength: buffer.count, unicodeString: buffer.baseAddress!)
            }
        }
        postEventToPid(down, pid)
        usleep(700)
        postEventToPid(up, pid)
        usleep(700)
    }
    return true
}

/// Capture a refreshed AX tree for the app that received keyboard input so the
/// tool can return text confirmation instead of an expensive full screenshot.
func keyboardTreeReply(prefix: String, app: NSRunningApplication?, refresh: Bool, targetKey: String = "default") -> [String: Any] {
    var payload: [String: Any] = ["ok": true, "text": prefix]
    guard refresh, let app, !app.isTerminated, !isBlockedControlApp(app) else { return payload }
    let fresh = captureAXTree(app: app, maxElements: axLastMaxElements, maxDepth: axLastMaxDepth, targetKey: targetKey)
    if let freshText = fresh["text"] as? String {
        payload["text"] = prefix + "\n" + freshText
        payload["mode"] = "ax"
        payload["elementCount"] = fresh["elementCount"]
        payload["actionableCount"] = fresh["actionableCount"]
        payload["truncated"] = fresh["truncated"]
        payload["app"] = fresh["app"]
        payload["windowTitle"] = fresh["windowTitle"]
        payload["treeRevision"] = fresh["treeRevision"]
    }
    return payload
}

let keyMap: [String: CGKeyCode] = [
    "a": 0, "s": 1, "d": 2, "f": 3, "h": 4, "g": 5, "z": 6, "x": 7, "c": 8, "v": 9,
    "b": 11, "q": 12, "w": 13, "e": 14, "r": 15, "y": 16, "t": 17,
    "1": 18, "2": 19, "3": 20, "4": 21, "6": 22, "5": 23, "=": 24, "9": 25, "7": 26, "-": 27, "8": 28, "0": 29,
    "]": 30, "o": 31, "u": 32, "[": 33, "i": 34, "p": 35, "return": 36, "enter": 36, "l": 37, "j": 38,
    "'": 39, "k": 40, ";": 41, "\\": 42, ",": 43, "/": 44, "n": 45, "m": 46, ".": 47, "tab": 48, "space": 49,
    "`": 50, "delete": 51, "backspace": 51, "escape": 53, "esc": 53, "left": 123, "right": 124, "down": 125, "up": 126,
    "f1": 122, "f2": 120, "f3": 99, "f4": 118, "f5": 96, "f6": 97, "f7": 98, "f8": 100, "f9": 101, "f10": 109,
    "f11": 103, "f12": 111, "home": 115, "end": 119, "pageup": 116, "pagedown": 121, "+": 24
]

func parseCombo(_ combo: String) -> (CGKeyCode, CGEventFlags)? {
    if combo == "+" { return (24, .maskShift) }
    var parts = combo.lowercased().split(separator: "+").map(String.init)
    guard let key = parts.popLast() else { return nil }
    var flags: CGEventFlags = []
    for m in parts {
        switch m {
        case "cmd", "command", "super": flags.insert(.maskCommand)
        case "shift": flags.insert(.maskShift)
        case "alt", "option": flags.insert(.maskAlternate)
        case "ctrl", "control": flags.insert(.maskControl)
        case "fn": flags.insert(.maskSecondaryFn)
        default: break
        }
    }
    guard let code = keyMap[key] else { return nil }
    return (code, flags)
}

func scrollAt(_ point: CGPoint?, dy: Int32, dx: Int32) {
    let src = CGEventSource(stateID: .hidSystemState)
    if let point, let move = CGEvent(mouseEventSource: src, mouseType: .mouseMoved, mouseCursorPosition: point, mouseButton: .left) {
        move.post(tap: .cghidEventTap)
        usleep(30000)
    }
    if let event = CGEvent(scrollWheelEvent2Source: src, units: .pixel, wheelCount: 2, wheel1: dy, wheel2: dx, wheel3: 0) {
        event.post(tap: .cghidEventTap)
    }
}

// ─── Permissions ───────────────────────────────────────────────────────────

func statusPayload() -> [String: Any] {
    let ax = AXIsProcessTrusted()
    let sr = CGPreflightScreenCaptureAccess()
    let bounds = CGDisplayBounds(CGMainDisplayID())
    var payload: [String: Any] = [
        "ok": true,
        "protocol": protocolVersion,
        "version": helperVersion,
        "platform": "macos",
        "bundleId": Bundle.main.bundleIdentifier ?? "com.futureos.computer-use",
        "permissions": [
            "accessibility": ax,
            "screenRecording": sr,
            "secureInput": IsSecureEventInputEnabled(),
        ],
        "screen": [
            "width": Int(bounds.width),
            "height": Int(bounds.height),
        ],
        "frontmost": frontmostInfo(),
    ]
    if let frame = currentFrame {
        payload["frame"] = [
            "width": Int(frame.imageWidth),
            "height": Int(frame.imageHeight),
        ]
    }
    return payload
}

func openSystemSettings(pane: String) -> [String: Any] {
    let target: String
    switch pane.lowercased() {
    case "accessibility":
        target = "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility"
    default:
        target = "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture"
    }
    if let url = URL(string: target) {
        NSWorkspace.shared.open(url)
    }
    return ["ok": true, "opened": target]
}

func requestPermissions() -> [String: Any] {
    let axOpts = [kAXTrustedCheckOptionPrompt.takeUnretainedValue() as String: true] as CFDictionary
    _ = AXIsProcessTrustedWithOptions(axOpts)
    _ = CGRequestScreenCaptureAccess()
    usleep(350_000)
    return statusPayload()
}

// ─── Request dispatch ──────────────────────────────────────────────────────

let maxBatchActions = 32
let maxBatchWaitMs = 15_000.0

/// Run an ordered list of input (and macOS AX invoke) commands against the
/// current coordinate frame in one request. The whole list is validated
/// before anything runs; on the first failure the error names the step and
/// earlier steps have already run.
func handleBatch(_ req: [String: Any]) throws -> [String: Any] {
    guard let rawActions = req["actions"] as? [Any] else {
        throw HelperError(code: "bad_request", message: "Action=batch requires an `actions` array")
    }
    if rawActions.isEmpty {
        throw HelperError(code: "bad_request", message: "Action=batch requires at least one action")
    }
    if rawActions.count > maxBatchActions {
        throw HelperError(code: "bad_request", message: "Action=batch accepts at most \(maxBatchActions) actions")
    }
    let allowed: Set<String> = ["click", "double_click", "right_click", "drag", "type", "key", "scroll", "wait", "invoke", "select"]
    var totalWaitMs = 0.0
    for (index, raw) in rawActions.enumerated() {
        let step = index + 1
        guard let action = raw as? [String: Any] else {
            throw HelperError(code: "bad_request", message: "Action=batch item \(step) must be an object")
        }
        let sub = (action["command"] as? String ?? "").lowercased()
        if !allowed.contains(sub) {
            throw HelperError(code: "bad_request", message: "Action=batch item \(step): `\(sub.isEmpty ? "unknown" : sub)` is not allowed inside a batch")
        }
        if sub == "wait" {
            let ms = max(0.0, min(10_000.0, number(action, "ms") ?? 500.0))
            totalWaitMs += ms
            if totalWaitMs > maxBatchWaitMs {
                throw HelperError(code: "bad_request", message: "Action=batch waits may total at most \(Int(maxBatchWaitMs)) ms")
            }
        }
        if (sub == "invoke" || sub == "select"), (string(action, "id") ?? "").isEmpty {
            throw HelperError(code: "bad_request", message: "Action=batch item \(step): \(sub) requires `id`")
        }
    }
    let allInvoke = rawActions.allSatisfy { raw in
        let command = ((raw as? [String: Any])?["command"] as? String ?? "").lowercased()
        return command == "invoke" || command == "select"
    }
    for (index, raw) in rawActions.enumerated() {
        let step = index + 1
        var action = raw as! [String: Any]
        let sub = (action["command"] as? String ?? "").lowercased()
        // Element ids refer to the tree the caller already read; do not
        // rebuild it between invokes in the same batch.
        if sub == "invoke" || sub == "select" { action["refresh"] = false }
        let response = handleRequest(action)
        if response["ok"] as? Bool != true {
            let code = response["code"] as? String ?? "helper_error"
            let message = response["error"] as? String ?? "action failed"
            throw HelperError(code: code, message: "Action=batch item \(step): \(message)")
        }
    }
    // An AX-only batch refreshes the tree once at the end, so the model gets
    // textual confirmation without paying for a full-screen screenshot. A
    // pixel batch leaves refreshTree false and the agent captures a frame.
    let refreshTree = (req["refreshTree"] as? Bool) ?? allInvoke
    var payload: [String: Any] = ["ok": true, "text": "ok", "actionsRun": rawActions.count]
    if refreshTree {
        let target: NSRunningApplication? = lastObservedApp
            ?? currentFrameApp
            ?? (axTargetPid > 0 ? NSRunningApplication(processIdentifier: axTargetPid) : nil)
            ?? NSWorkspace.shared.frontmostApplication
        if let app = target, !app.isTerminated, !isBlockedControlApp(app) {
            let fresh = captureAXTree(app: app, maxElements: axLastMaxElements, maxDepth: axLastMaxDepth, targetKey: protocolBatchTreeTargetKey(req))
            if let freshText = fresh["text"] as? String {
                payload["text"] = "ok (\(rawActions.count) actions)\n" + freshText
                payload["mode"] = "ax"
                payload["elementCount"] = fresh["elementCount"]
                payload["actionableCount"] = fresh["actionableCount"]
                payload["truncated"] = fresh["truncated"]
                payload["app"] = fresh["app"]
                payload["windowTitle"] = fresh["windowTitle"]
                payload["treeRevision"] = fresh["treeRevision"]
            }
        }
    }
    return payload
}

/// Build the JSON-lines payload shared by full-screen and zoomed captures:
/// image/text plus the shared protocol dimension fields (`width`, `height`,
/// `imageWidth`, `imageHeight`, `pixelWidth`, `pixelHeight`) and window scope
/// metadata when the active frame belongs to a window.
func screenshotPayload(image: Data, width: Int, height: Int, frame: ScreenFrame, zoom: Bool, captureMode: String? = nil, streamInfo: [String: Any]? = nil, persist: Bool = false) -> [String: Any] {
    let savedPath = persist ? saveScreenshotFile(image) : nil
    var text: String
    if zoom {
        text = "Zoomed screenshot attached: \(width)x\(height) pixels. Coordinates for the next action are integer pixels in THIS zoomed image, origin (0,0) at the top-left. Action=screenshot returns a fresh frame; another zoom selects from the un-zoomed screenshot."
    } else {
        text = "Screenshot attached: \(width)x\(height) pixels. Coordinates for the next action are integer pixels in THIS image, origin (0,0) at the top-left."
    }
    if let savedPath { text += "\nSaved image: \(savedPath)" }
    if let frameId = protocolCurrentFrameId { text += "\nframeId: \(frameId)" }
    var payload: [String: Any] = [
        "ok": true,
        "text": text,
        "image": image.base64EncodedString(),
        "frontmost": frontmostInfo(),
        "screenPoints": [
            "width": Int(frame.screenBounds.width),
            "height": Int(frame.screenBounds.height),
        ],
    ]
    payload.merge(screenshotDimensionFields(width: width, height: height)) { _, new in new }
    if let savedPath { payload["path"] = savedPath }
    if let frameId = protocolCurrentFrameId { payload["frameId"] = Int(frameId) }
    if let captureMode {
        payload["captureMode"] = captureMode
    }
    if let streamInfo {
        payload.merge(streamInfo) { _, new in new }
    }
    if let title = currentFrameWindowTitle {
        payload["windowTitle"] = title
        payload["windowId"] = currentFrameWindowId ?? NSNull()
        if let app = currentFrameApp {
            payload["app"] = appInfo(app)
        }
    }
    return payload
}

func handleRequest(_ req: [String: Any]) -> [String: Any] {
    let command = (req["command"] as? String ?? "").lowercased()
    let requestId = string(req, "requestId")?.trimmingCharacters(in: .whitespacesAndNewlines)
    let effectiveRequestId = (requestId?.isEmpty ?? true) ? nil : requestId
    if command == "receipt" {
        guard let requestId = effectiveRequestId else {
            return ["ok": false, "code": "bad_request", "error": "command receipt requires a requestId"]
        }
        if let cached = lookupProtocolReceipt(requestId) {
            return cached
        }
        return [
            "ok": false,
            "code": "not_found",
            "requestId": requestId,
            "error": "No recent receipt for requestId \(requestId)",
        ]
    }
    if let requestId = effectiveRequestId, let cached = lookupProtocolReceipt(requestId) {
        return cached
    }
    var response: [String: Any]
    do {
        try validateProtocolGuards(req, command: command)
        response = dispatchRequest(req, command: command)
    } catch let error as HelperError {
        response = ["ok": false, "code": error.code, "error": error.message]
    } catch {
        response = ["ok": false, "code": "internal_error", "error": error.localizedDescription]
    }
    if let requestId = effectiveRequestId {
        response["requestId"] = requestId
        recordProtocolReceipt(requestId, response: response)
    }
    return response
}

func dispatchRequest(_ req: [String: Any], command: String) -> [String: Any] {
    do {
        switch command {
        case "status":
            return statusPayload()
        case "request_permissions", "requestpermissions":
            return requestPermissions()
        case "open_settings", "opensettings":
            return openSystemSettings(pane: string(req, "pane") ?? "screen_recording")
        case "frontmost":
            return ["ok": true, "frontmost": frontmostInfo()]
        case "wait":
            let ms = max(0.0, min(10_000.0, number(req, "ms") ?? 500.0))
            usleep(UInt32(ms * 1000.0))
            return ["ok": true, "waitedMs": Int(ms)]
        case "tree", "ax_tree":
            return try buildAXTreePayload(req: req)
        case "invoke":
            return try invokeElement(req)
        case "select":
            return try selectElement(req)
        case "set_value":
            return try setValueElement(req)
        case "perform_action":
            return try performActionElement(req)
        case "select_text":
            return try selectTextElement(req)
        case "list_actions":
            return try listActionsElement(req)
        case "batch":
            return try handleBatch(req)
        case "screenshot", "zoom":
            let maxEdge = CGFloat(max(320.0, min(1920.0, number(req, "maxWidth") ?? 1280.0)))
            let appSelector = string(req, "app")?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
            if command == "screenshot", let widString = string(req, "windowId")?.trimmingCharacters(in: .whitespacesAndNewlines), !widString.isEmpty {
                guard let wid = UInt32(widString) else {
                    throw HelperError(code: "bad_request", message: "windowId must be a numeric CGWindow id")
                }
                guard let details = windowDetailsForID(wid) else {
                    throw HelperError(code: "no_window", message: "No visible window with id \(wid). Call action=list_windows to refresh window ids.")
                }
                guard let app = NSRunningApplication(processIdentifier: pid_t(details.pid)) else {
                    throw HelperError(code: "no_window", message: "Window \(wid) has no running owner application.")
                }
                return try windowScreenshotPayload(app: app, maxEdge: maxEdge, windowID: wid, persist: (req["persist"] as? Bool) ?? true)
            }
            if command == "screenshot", !appSelector.isEmpty {
                let app = try resolveRunningApp(appSelector)
                return try windowScreenshotPayload(app: app, maxEdge: maxEdge, persist: (req["persist"] as? Bool) ?? true)
            }
            if command == "screenshot", (req["followApp"] as? Bool) == true,
               let app = currentFrameApp, !app.isTerminated, mainWindowInfo(for: app) != nil {
                // Keep a post-action refresh on the same window frame the model
                // is working with, so a covered background window stays scoped
                // and pixel coordinates continue to map to that window.
                return try windowScreenshotPayload(app: app, maxEdge: maxEdge, persist: (req["persist"] as? Bool) ?? true)
            }
            var jpeg = Data()
            var w = 0
            var h = 0
            var frame = ScreenFrame(imageWidth: 0, imageHeight: 0, screenBounds: .zero)
            var captureMode: String? = nil
            var streamInfo: [String: Any]? = nil
            if command == "zoom" {
                guard let base = baseFrame else {
                    throw HelperError(code: "no_screenshot", message: "Action=zoom needs a previous screenshot. Call action=screenshot first.")
                }
                guard let x = number(req, "x"), let y = number(req, "y"), let ww = number(req, "w"), let hh = number(req, "h") else {
                    throw HelperError(code: "bad_request", message: "Action=zoom requires x, y, w, h in the latest screenshot pixels")
                }
                (jpeg, w, h, frame) = try captureZoomJpeg(base: base, x: x, y: y, w: ww, h: hh, maxEdge: maxEdge)
            } else {
                let wantsStream = (req["stream"] as? Bool) == true
                let requestBarrier = FrameFreshnessBarrier.now()
                var usedStream = false
                if wantsStream {
                    if !CGPreflightScreenCaptureAccess() {
                        throw screenRecordingPermissionError()
                    }
                    if #available(macOS 14.0, *) {
                        let streamCapture = FullScreenStreamCapture.shared
                        switch streamCapture.capture(maxEdge: maxEdge, barrier: requestBarrier) {
                        case .permissionDenied:
                            throw screenRecordingPermissionError()
                        case .frame(let scaledImage, let meta):
                            let encoded = try encodeJpeg(scaledImage)
                            let bounds = CGDisplayBounds(CGMainDisplayID())
                            let capturedFrame = ScreenFrame(
                                imageWidth: CGFloat(scaledImage.width),
                                imageHeight: CGFloat(scaledImage.height),
                                screenBounds: bounds
                            )
                            installScreenshotBase(image: scaledImage, frame: capturedFrame, app: nil, windowId: nil, windowTitle: nil)
                            if let front = NSWorkspace.shared.frontmostApplication { lastObservedApp = front }
                            (jpeg, w, h, frame) = (encoded, scaledImage.width, scaledImage.height, capturedFrame)
                            captureMode = "stream"
                            usedStream = true
                            streamInfo = [
                                "streamSequence": Int(meta.sequence),
                                "streamFrameAgeMs": Int(meta.ageMs.rounded()),
                                "streamIdleStopMs": streamCapture.idleIntervalMs,
                                "streamIdleStopCount": streamCapture.idleStopCount,
                                "streamActive": streamCapture.isRunning,
                            ]
                        case .fallback:
                            break
                        }
                    }
                }
                if !usedStream {
                    let (encoded, ew, eh, capturedFrame, mode) = try captureJpeg(maxEdge: maxEdge)
                    (jpeg, w, h, frame) = (encoded, ew, eh, capturedFrame)
                    captureMode = mode
                    if wantsStream {
                        var fallbackInfo: [String: Any] = ["streamFallback": true]
                        if #available(macOS 14.0, *) {
                            let streamCapture = FullScreenStreamCapture.shared
                            fallbackInfo["streamIdleStopMs"] = streamCapture.idleIntervalMs
                            fallbackInfo["streamActive"] = streamCapture.isRunning
                        }
                        streamInfo = fallbackInfo
                    }
                }
            }
            return screenshotPayload(
                image: jpeg,
                width: w,
                height: h,
                frame: frame,
                zoom: command == "zoom",
                captureMode: captureMode,
                streamInfo: streamInfo,
                persist: (req["persist"] as? Bool) ?? true
            )
        case "click", "double_click", "right_click":
            let point = try pointForLatestFrame(req)
            let requestedButton: String? = (string(req, "button") ?? string(req, "mouseButton"))?
                .trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
            let button: CGMouseButton
            if let requestedButton = requestedButton, !requestedButton.isEmpty {
                switch requestedButton {
                case "middle": button = .center
                case "right": button = .right
                case "left": button = .left
                default:
                    throw HelperError(code: "bad_request", message: "click button must be left, right or middle, got \(requestedButton)")
                }
            } else {
                button = command == "right_click" ? .right : .left
            }
            let count = command == "double_click" ? 2 : 1
            let mode = inputMode(req)
            if mode != "system", directedInputAvailable(),
               let window = directedWindowForPoint(req, screenPoint: point),
               !isBlockedControlApp(window.app), window.bounds.contains(point),
               postDirectedClick(screen: point, window: window, button: button, count: count) {
                lastObservedApp = window.app
                return ["ok": true, "text": "ok", "input": "directed", "app": appInfo(window.app)]
            }
            if let reason = blockedFrontmostReason() {
                throw HelperError(code: "blocked_app", message: reason)
            }
            clickAt(point, button: button, count: count)
            return ["ok": true, "text": "ok", "input": "system"]
        case "drag":
            let from = try pointForLatestFrame(req, xKey: "x1", yKey: "y1")
            let to = try pointForLatestFrame(req, xKey: "x2", yKey: "y2")
            let mode = inputMode(req)
            let steps = 15
            if mode != "system", directedInputAvailable(),
               let window = directedWindowForPoint(req, screenPoint: from),
               !isBlockedControlApp(window.app), window.bounds.contains(from),
               postDirectedDrag(from: from, to: to, window: window, steps: steps) {
                lastObservedApp = window.app
                return ["ok": true, "text": "ok", "input": "directed", "app": appInfo(window.app)]
            }
            if let reason = blockedFrontmostReason() {
                throw HelperError(code: "blocked_app", message: reason)
            }
            let src = CGEventSource(stateID: .hidSystemState)
            if let move = CGEvent(mouseEventSource: src, mouseType: .mouseMoved, mouseCursorPosition: from, mouseButton: .left) {
                move.post(tap: .cghidEventTap)
                usleep(80000)
            }
            if let down = CGEvent(mouseEventSource: src, mouseType: .leftMouseDown, mouseCursorPosition: from, mouseButton: .left) {
                down.post(tap: .cghidEventTap)
                usleep(80000)
            }
            for i in 1...steps {
                let t = CGFloat(i) / CGFloat(steps)
                let p = CGPoint(x: from.x + (to.x - from.x) * t, y: from.y + (to.y - from.y) * t)
                if let drag = CGEvent(mouseEventSource: src, mouseType: .leftMouseDragged, mouseCursorPosition: p, mouseButton: .left) {
                    drag.post(tap: .cghidEventTap)
                    usleep(20000)
                }
            }
            if let up = CGEvent(mouseEventSource: src, mouseType: .leftMouseUp, mouseCursorPosition: to, mouseButton: .left) {
                up.post(tap: .cghidEventTap)
            }
            return ["ok": true, "text": "ok", "input": "system"]
        case "type":
            if IsSecureEventInputEnabled() {
                throw HelperError(code: "secure_input", message: "Secure keyboard input is active (for example, a password field). Computer Use will not type into a secure field; ask the user to type it.")
            }
            let text = string(req, "text") ?? ""
            let target = try keyboardTargetApp(req)
            let mode = inputMode(req)
            let refreshTree = (req["refreshTree"] as? Bool) ?? false
            var directed = false
            if mode != "system", directedInputAvailable(), let app = target, !app.isTerminated,
               !isBlockedControlApp(app), postDirectedText(text, pid: app.processIdentifier) {
                lastObservedApp = app
                directed = true
            }
            if !directed {
                if let reason = blockedFrontmostReason() {
                    throw HelperError(code: "blocked_app", message: reason)
                }
                postText(text)
            }
            return keyboardTreeReply(prefix: "Typed \(text.count) characters.", app: target, refresh: refreshTree, targetKey: protocolTreeTargetKey(req))
        case "key":
            let combo = string(req, "key") ?? ""
            guard let (code, flags) = parseCombo(combo) else {
                throw HelperError(code: "bad_request", message: "Unknown key combo: \(combo)")
            }
            let target = try keyboardTargetApp(req)
            let mode = inputMode(req)
            let refreshTree = (req["refreshTree"] as? Bool) ?? false
            var directed = false
            if mode != "system", directedInputAvailable(), let app = target, !app.isTerminated,
               !isBlockedControlApp(app), postDirectedKey(combo, pid: app.processIdentifier) {
                lastObservedApp = app
                directed = true
            }
            if !directed {
                if let reason = blockedFrontmostReason() {
                    throw HelperError(code: "blocked_app", message: reason)
                }
                postKeyCode(code, flags: flags)
            }
            return keyboardTreeReply(prefix: "Pressed \(combo).", app: target, refresh: refreshTree, targetKey: protocolTreeTargetKey(req))
        case "scroll":
            let dy = Int32(max(-20000.0, min(20000.0, number(req, "dy") ?? 0)))
            let dx = Int32(max(-20000.0, min(20000.0, number(req, "dx") ?? 0)))
            var point: CGPoint? = nil
            if (req["relative"] as? Bool) == true && (number(req, "x") == nil || number(req, "y") == nil) {
                throw HelperError(code: "bad_request", message: "Relative scroll requires x and y in 0..999.")
            }
            if number(req, "x") != nil && number(req, "y") != nil {
                point = try pointForLatestFrame(req)
            }
            let mode = inputMode(req)
            var window: DirectedWindow? = nil
            if let point {
                window = directedWindowForPoint(req, screenPoint: point)
            } else if let app = try keyboardTargetApp(req), let info = mainWindowInfo(for: app) {
                window = DirectedWindow(app: app, windowID: info.windowID, bounds: info.bounds)
            }
            if mode != "system", directedInputAvailable(), let window, !isBlockedControlApp(window.app),
               postDirectedScroll(point: point, dy: dy, dx: dx, window: window) {
                lastObservedApp = window.app
                return ["ok": true, "text": "ok", "input": "directed", "app": appInfo(window.app)]
            }
            if let reason = blockedFrontmostReason() {
                throw HelperError(code: "blocked_app", message: reason)
            }
            scrollAt(point, dy: dy, dx: dx)
            return ["ok": true, "text": "ok", "input": "system"]
        case "capabilities":
            return capabilitiesPayload()
        case "state":
            return statePayload()
        case "list_apps":
            return ["ok": true, "apps": listAppsPayload()]
        case "find_apps":
            return ["ok": true, "apps": findAppsPayload(string(req, "query") ?? "")]
        case "list_windows":
            return try listWindowsPayload(appSelector: string(req, "app"))
        case "activate":
            let selector = (string(req, "app") ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
            guard !selector.isEmpty else {
                throw HelperError(code: "bad_request", message: "activate requires `app`")
            }
            return try activateApp(selector)
        case "launch_app":
            let selector = (string(req, "app") ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
            guard !selector.isEmpty else {
                throw HelperError(code: "bad_request", message: "launch_app requires `app`")
            }
            return try launchApp(selector)
        case "show":
            return try showWindow(req)
        case "paste":
            return try pasteText(string(req, "text") ?? "", req: req)
        case "mouse_move":
            return try mouseMovePoint(req)
        case "toggle_mouse":
            return try toggleMouseButton(req)
        case "send_key_event":
            return try sendKeyEventRequest(req)
        case "shutdown":
            if #available(macOS 14.0, *) {
                FullScreenStreamCapture.shared.stopNow()
            }
            DispatchQueue.main.asyncAfter(deadline: .now() + 0.1) { exit(0) }
            return ["ok": true, "text": "shutting down"]
        default:
            throw HelperError(code: "unknown_command", message: "Unknown command: \(command)")
        }
    } catch let error as HelperError {
        return ["ok": false, "code": error.code, "error": error.message]
    } catch {
        return ["ok": false, "code": "internal_error", "error": error.localizedDescription]
    }
}

// ─── Socket server ─────────────────────────────────────────────────────────

func existingHelperIsRunning(path: String) -> Bool {
    let fd = socket(AF_UNIX, SOCK_STREAM, 0)
    if fd < 0 { return false }
    defer { close(fd) }
    var addr = sockaddr_un()
    addr.sun_family = sa_family_t(AF_UNIX)
    let bytes = Array(path.utf8)
    if bytes.count >= MemoryLayout.size(ofValue: addr.sun_path) { return false }
    withUnsafeMutableBytes(of: &addr.sun_path) { raw in
        raw.copyBytes(from: bytes)
    }
    let len = socklen_t(MemoryLayout<sockaddr_un>.size)
    let result = withUnsafePointer(to: &addr) {
        $0.withMemoryRebound(to: sockaddr.self, capacity: 1) {
            connect(fd, $0, len)
        }
    }
    return result == 0
}

func startServer(path: String) -> Int32? {
    let dir = (path as NSString).deletingLastPathComponent
    try? FileManager.default.createDirectory(atPath: dir, withIntermediateDirectories: true)
    unlink(path)
    let fd = socket(AF_UNIX, SOCK_STREAM, 0)
    if fd < 0 { return nil }
    var addr = sockaddr_un()
    addr.sun_family = sa_family_t(AF_UNIX)
    let bytes = Array(path.utf8)
    if bytes.count >= MemoryLayout.size(ofValue: addr.sun_path) {
        close(fd)
        return nil
    }
    withUnsafeMutableBytes(of: &addr.sun_path) { raw in
        raw.copyBytes(from: bytes)
    }
    let len = socklen_t(MemoryLayout<sockaddr_un>.size)
    let bound = withUnsafePointer(to: &addr) {
        $0.withMemoryRebound(to: sockaddr.self, capacity: 1) {
            bind(fd, $0, len)
        }
    }
    guard bound == 0, listen(fd, 16) == 0 else {
        close(fd)
        return nil
    }
    chmod(path, 0o600)
    return fd
}

func serve(_ serverFD: Int32) {
    let queue = DispatchQueue(label: "com.futureos.computer-use.ipc")
    queue.async {
        while true {
            var addr = sockaddr_un()
            var len = socklen_t(MemoryLayout<sockaddr_un>.size)
            let client = withUnsafeMutablePointer(to: &addr) {
                $0.withMemoryRebound(to: sockaddr.self, capacity: 1) {
                    accept(serverFD, $0, &len)
                }
            }
            if client < 0 {
                if errno == EINTR { continue }
                break
            }
            autoreleasepool {
                if let line = readLine(client),
                   let data = line.data(using: .utf8),
                   let obj = try? JSONSerialization.jsonObject(with: data) as? [String: Any] {
                    let response = handleRequest(obj)
                    writeAll(client, jsonReply(response))
                }
                close(client)
            }
        }
    }
}

#if !CUA_SELF_TEST
let socketPath = envSocketPath()
if existingHelperIsRunning(path: socketPath) {
    // A helper is already serving this FutureOS home; launching a second copy
    // must not steal its socket or leave two TCC identities racing.
    exit(0)
}
guard let serverFD = startServer(path: socketPath) else {
    FileHandle.standardError.write(Data("FutureOS Computer Use: could not listen on \(socketPath)\n".utf8))
    exit(1)
}
serve(serverFD)

let app = NSApplication.shared
app.setActivationPolicy(.accessory)
app.run()
#endif
