import Foundation
import AppKit
import ApplicationServices
import CoreGraphics
import Carbon
import Darwin

// ─── FutureOS Computer Use Helper ──────────────────────────────────────────
//
// A small LSUIElement app that owns the macOS TCC identity for Computer Use.
// FutureOS (desktop or CLI) talks to it over a user-private Unix socket with
// newline-delimited JSON. It deliberately does not depend on AppleScript /
// Automation permissions: screenshot + AX + CGEvent cover the contract.

let helperVersion = "1.0.0"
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

var currentFrame: ScreenFrame?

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

/// Capture the main display and scale the longest edge to at most maxEdge.
/// Does not mutate currentFrame; callers decide which frame becomes active.
func captureScaledImage(maxEdge: CGFloat) throws -> (CGImage, CGRect) {
    if !CGPreflightScreenCaptureAccess() {
        throw HelperError(code: "permission_screen_recording", message: "Screen Recording permission is not granted to FutureOS Computer Use. Open System Settings → Privacy & Security → Screen Recording and enable FutureOS Computer Use, then retry.")
    }
    let tmp = (NSTemporaryDirectory() as NSString).appendingPathComponent("future-cua-\(UUID().uuidString).png")
    defer { try? FileManager.default.removeItem(atPath: tmp) }
    let proc = Process()
    proc.executableURL = URL(fileURLWithPath: "/usr/sbin/screencapture")
    proc.arguments = ["-x", "-t", "png", "-D", "1", tmp]
    let errPipe = Pipe()
    proc.standardError = errPipe
    do {
        try proc.run()
    } catch {
        throw HelperError(code: "capture_failed", message: "Could not launch screencapture: \(error.localizedDescription)")
    }
    proc.waitUntilExit()
    guard proc.terminationStatus == 0 else {
        throw HelperError(code: "capture_failed", message: "screencapture failed with exit code \(proc.terminationStatus)")
    }
    guard let source = CGImageSourceCreateWithURL(URL(fileURLWithPath: tmp) as CFURL, nil),
          let original = CGImageSourceCreateImageAtIndex(source, 0, nil) else {
        throw HelperError(code: "capture_failed", message: "screencapture produced no readable image")
    }
    guard let scaled = scaleImage(original, maxEdge: maxEdge, allowUpscale: false) else {
        throw HelperError(code: "capture_failed", message: "could not resample screenshot")
    }
    let bounds = CGDisplayBounds(CGMainDisplayID())
    return (scaled, bounds)
}

func captureJpeg(maxEdge: CGFloat) throws -> (Data, Int, Int, ScreenFrame) {
    let (scaled, bounds) = try captureScaledImage(maxEdge: maxEdge)
    let jpeg = try encodeJpeg(scaled)
    let frame = ScreenFrame(imageWidth: CGFloat(scaled.width), imageHeight: CGFloat(scaled.height), screenBounds: bounds)
    currentFrame = frame
    return (jpeg, scaled.width, scaled.height, frame)
}

/// Crop the region (given as x/y/w/h in the currently active frame pixels)
/// from a fresh capture and upscale it so small controls are easier to see.
func captureZoomJpeg(base: ScreenFrame, x: Double, y: Double, w: Double, h: Double, maxEdge: CGFloat) throws -> (Data, Int, Int, ScreenFrame) {
    guard w > 0, h > 0, x >= 0, y >= 0,
          x + w <= Double(base.imageWidth), y + h <= Double(base.imageHeight) else {
        throw HelperError(code: "bad_request", message: "zoom region x/y/w/h must lie inside the latest screenshot \(Int(base.imageWidth))x\(Int(base.imageHeight)) pixels")
    }
    let (scaled, bounds) = try captureScaledImage(maxEdge: 1280)
    let sx = x / Double(base.imageWidth) * Double(scaled.width)
    let sy = y / Double(base.imageHeight) * Double(scaled.height)
    let sw = w / Double(base.imageWidth) * Double(scaled.width)
    let sh = h / Double(base.imageHeight) * Double(scaled.height)
    let cropRect = CGRect(x: sx.rounded(), y: sy.rounded(), width: max(1, sw.rounded()), height: max(1, sh.rounded()))
        .intersection(CGRect(x: 0, y: 0, width: scaled.width, height: scaled.height))
    guard !cropRect.isNull, cropRect.width >= 1, cropRect.height >= 1,
          let cropped = scaled.cropping(to: cropRect) else {
        throw HelperError(code: "capture_failed", message: "could not crop zoom region")
    }
    guard let zoomed = scaleImage(cropped, maxEdge: maxEdge, allowUpscale: true) else {
        throw HelperError(code: "capture_failed", message: "could not scale zoom region")
    }
    let jpeg = try encodeJpeg(zoomed)
    let screenBounds = CGRect(
        x: bounds.origin.x + CGFloat(x) / base.imageWidth * bounds.width,
        y: bounds.origin.y + CGFloat(y) / base.imageHeight * bounds.height,
        width: CGFloat(w) / base.imageWidth * bounds.width,
        height: CGFloat(h) / base.imageHeight * bounds.height
    )
    let frame = ScreenFrame(imageWidth: CGFloat(zoomed.width), imageHeight: CGFloat(zoomed.height), screenBounds: screenBounds)
    currentFrame = frame
    return (jpeg, zoomed.width, zoomed.height, frame)
}

func pointForLatestFrame(_ req: [String: Any], xKey: String = "x", yKey: String = "y") throws -> CGPoint {
    guard let frame = currentFrame else {
        throw HelperError(code: "no_screenshot", message: "No screenshot frame is active. Call action=screenshot before sending pointer coordinates.")
    }
    guard let x = number(req, xKey), let y = number(req, yKey) else {
        throw HelperError(code: "bad_request", message: "\(xKey) and \(yKey) are required pixels in the latest screenshot")
    }
    let px = CGFloat(x)
    let py = CGFloat(y)
    guard px >= 0, py >= 0, px <= frame.imageWidth, py <= frame.imageHeight else {
        throw HelperError(code: "coords_out_of_bounds", message: "Coordinates (\(Int(px)),\(Int(py))) are outside the latest screenshot \(Int(frame.imageWidth))x\(Int(frame.imageHeight)) pixels.")
    }
    let sx = frame.screenBounds.origin.x + px * frame.screenBounds.width / frame.imageWidth
    let sy = frame.screenBounds.origin.y + py * frame.screenBounds.height / frame.imageHeight
    return CGPoint(x: sx, y: sy)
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
    let downType: CGEventType = button == .right ? .rightMouseDown : .leftMouseDown
    let upType: CGEventType = button == .right ? .rightMouseUp : .leftMouseUp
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

func handleRequest(_ req: [String: Any]) -> [String: Any] {
    let command = (req["command"] as? String ?? "").lowercased()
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
        case "screenshot", "zoom":
            let maxEdge = CGFloat(max(320.0, min(1920.0, number(req, "maxWidth") ?? 1280.0)))
            let (jpeg, w, h, frame): (Data, Int, Int, ScreenFrame)
            if command == "zoom" {
                guard let base = currentFrame else {
                    throw HelperError(code: "no_screenshot", message: "Action=zoom needs a previous screenshot. Call action=screenshot first.")
                }
                guard let x = number(req, "x"), let y = number(req, "y"), let ww = number(req, "w"), let hh = number(req, "h") else {
                    throw HelperError(code: "bad_request", message: "Action=zoom requires x, y, w, h in the latest screenshot pixels")
                }
                (jpeg, w, h, frame) = try captureZoomJpeg(base: base, x: x, y: y, w: ww, h: hh, maxEdge: maxEdge)
            } else {
                (jpeg, w, h, frame) = try captureJpeg(maxEdge: maxEdge)
            }
            var payload: [String: Any] = [
                "ok": true,
                "text": "Screenshot attached: \(w)x\(h) pixels. Coordinates for the next action are integer pixels in THIS image, origin (0,0) at the top-left.",
                "image": jpeg.base64EncodedString(),
                "imageWidth": w,
                "imageHeight": h,
                "frontmost": frontmostInfo(),
                "screenPoints": [
                    "width": Int(frame.screenBounds.width),
                    "height": Int(frame.screenBounds.height),
                ],
            ]
            if command == "zoom" {
                payload["text"] = "Zoomed screenshot attached: \(w)x\(h) pixels. Coordinates for the next action are integer pixels in THIS zoomed image, origin (0,0) at the top-left. Action=screenshot returns the full-screen frame."
            }
            return payload
        case "click", "double_click", "right_click":
            if let reason = blockedFrontmostReason() {
                throw HelperError(code: "blocked_app", message: reason)
            }
            let point = try pointForLatestFrame(req)
            let button: CGMouseButton = command == "right_click" ? .right : .left
            let count = command == "double_click" ? 2 : 1
            clickAt(point, button: button, count: count)
            return ["ok": true, "text": "ok"]
        case "drag":
            if let reason = blockedFrontmostReason() {
                throw HelperError(code: "blocked_app", message: reason)
            }
            let from = try pointForLatestFrame(req, xKey: "x1", yKey: "y1")
            let to = try pointForLatestFrame(req, xKey: "x2", yKey: "y2")
            let src = CGEventSource(stateID: .hidSystemState)
            let steps = 15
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
            return ["ok": true, "text": "ok"]
        case "type":
            if let reason = blockedFrontmostReason() {
                throw HelperError(code: "blocked_app", message: reason)
            }
            if IsSecureEventInputEnabled() {
                throw HelperError(code: "secure_input", message: "Secure keyboard input is active (for example, a password field). Computer Use will not type into a secure field; ask the user to type it.")
            }
            let text = string(req, "text") ?? ""
            postText(text)
            return ["ok": true, "text": "ok"]
        case "key":
            if let reason = blockedFrontmostReason() {
                throw HelperError(code: "blocked_app", message: reason)
            }
            let combo = string(req, "key") ?? ""
            guard let (code, flags) = parseCombo(combo) else {
                throw HelperError(code: "bad_request", message: "Unknown key combo: \(combo)")
            }
            postKeyCode(code, flags: flags)
            return ["ok": true, "text": "ok"]
        case "scroll":
            if let reason = blockedFrontmostReason() {
                throw HelperError(code: "blocked_app", message: reason)
            }
            let dy = Int32(max(-20000.0, min(20000.0, number(req, "dy") ?? 0)))
            let dx = Int32(max(-20000.0, min(20000.0, number(req, "dx") ?? 0)))
            var point: CGPoint? = nil
            if number(req, "x") != nil && number(req, "y") != nil {
                point = try pointForLatestFrame(req)
            }
            scrollAt(point, dy: dy, dx: dx)
            return ["ok": true, "text": "ok"]
        case "shutdown":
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
