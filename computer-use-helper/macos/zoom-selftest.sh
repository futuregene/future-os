#!/usr/bin/env bash
# Self-contained macOS helper checks. Compiles a copy of main.swift with
# -DCUA_SELF_TEST (which skips the socket server) and exercises the zoom base,
# coordinate mapping and response fields against synthetic images. Does not
# capture the real screen or touch accessibility/input.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
SRC="$ROOT/computer-use-helper/macos/main.swift"
D="$(mktemp -d "${TMPDIR:-/tmp}/cua-mac-selftest.XXXXXX")"
trap 'rm -rf "$D"' EXIT

{
  cat "$SRC"
  cat <<'SWIFT'

// ─── Self-test (compiled with -DCUA_SELF_TEST) ────────────────────────────
func cuaAssert(_ condition: Bool, _ message: String) {
    guard condition else {
        FileHandle.standardError.write(Data("SELFTEST FAIL: \(message)\n".utf8))
        exit(1)
    }
}

func patternImage(width: Int, height: Int, seed: Int = 0) -> CGImage {
    let ctx = CGContext(
        data: nil,
        width: width,
        height: height,
        bitsPerComponent: 8,
        bytesPerRow: 0,
        space: CGColorSpaceCreateDeviceRGB(),
        bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue
    )!
    ctx.setFillColor(red: 0.05, green: 0.07, blue: 0.11, alpha: 1)
    ctx.fill(CGRect(x: 0, y: 0, width: width, height: height))
    let tile = max(8, min(width, height) / 12)
    var y = 0
    while y < height {
        var x = 0
        while x < width {
            let r = CGFloat((x / tile * 37 + y / tile * 17 + seed * 13) % 251) / 250.0
            let g = CGFloat((x / tile * 11 + y / tile * 29 + seed * 7) % 253) / 252.0
            let b = CGFloat((x / tile * 5 + y / tile * 23 + seed * 3) % 241) / 240.0
            ctx.setFillColor(red: r, green: g, blue: b, alpha: 1)
            ctx.fill(CGRect(x: x + 1, y: y + 1, width: tile - 2, height: tile - 2))
            x += tile
        }
        y += tile
    }
    return ctx.makeImage()!
}

func zoomExpectedJPEG(base: CGImage, rect: CGRect, maxEdge: CGFloat) throws -> Data {
    let cropped = base.cropping(to: rect)!
    let zoomed = scaleImage(cropped, maxEdge: maxEdge, allowUpscale: true)!
    return try encodeJpeg(zoomed)
}

do {
    let base = ScreenFrame(imageWidth: 1280, imageHeight: 720, screenBounds: CGRect(x: 0, y: 0, width: 1280, height: 720))
    let baseImg = patternImage(width: 1280, height: 720, seed: 1)
    installScreenshotBase(image: baseImg, frame: base, app: nil, windowId: nil, windowTitle: nil)

    let first = try captureZoomJpeg(base: base, x: 100, y: 100, w: 320, h: 180, maxEdge: 1280)
    cuaAssert(first.1 == 1280 && first.2 == 720, "first zoom output size expected 1280x720, got \(first.1)x\(first.2)")
    cuaAssert(first.3.screenBounds == CGRect(x: 100, y: 100, width: 320, height: 180), "first zoom bounds \(first.3.screenBounds)")
    cuaAssert(baseFrame!.screenBounds == base.screenBounds, "baseFrame must stay un-zoomed after first zoom")
    cuaAssert(baseImage!.width == baseImg.width && baseImage!.height == baseImg.height, "baseImage must stay the 1280x720 screenshot")
    let firstPoint = try pointForLatestFrame(["x": 640, "y": 360])
    cuaAssert(abs(firstPoint.x - 260) < 0.001 && abs(firstPoint.y - 190) < 0.001, "first zoom click mapping got \(firstPoint)")

    let second = try captureZoomJpeg(base: base, x: 800, y: 100, w: 320, h: 180, maxEdge: 1280)
    cuaAssert(second.3.screenBounds == CGRect(x: 800, y: 100, width: 320, height: 180), "second zoom must map to base (800,100,320,180), got \(second.3.screenBounds)")
    cuaAssert(second.3.screenBounds != CGRect(x: 300, y: 125, width: 80, height: 45), "second zoom regressed to first-zoom base")
    let expected2 = try zoomExpectedJPEG(base: baseImg, rect: CGRect(x: 800, y: 100, width: 320, height: 180), maxEdge: 1280)
    let wrong2 = try zoomExpectedJPEG(base: baseImg, rect: CGRect(x: 300, y: 125, width: 80, height: 45), maxEdge: 1280)
    cuaAssert(expected2 != wrong2, "fixture regions must differ")
    cuaAssert(second.0 == expected2, "second zoom pixels must come from base region (800,100,320,180)")
    cuaAssert(second.0 != wrong2, "second zoom pixels must not come from the first zoomed view")
    let secondPoint = try pointForLatestFrame(["x": 640, "y": 360])
    cuaAssert(abs(secondPoint.x - 960) < 0.001 && abs(secondPoint.y - 190) < 0.001, "second zoom click mapping got \(secondPoint), expected (960,190)")
    let secondCorner = try pointForLatestFrame(["x": 0, "y": 0])
    cuaAssert(abs(secondCorner.x - 800) < 0.001 && abs(secondCorner.y - 100) < 0.001, "second zoom corner mapping got \(secondCorner)")

    // Zoom response carries shared dimension fields and multibyte text survives JSON.
    let zoomResponse = handleRequest(["command": "zoom", "x": 0, "y": 0, "w": 160, "h": 90, "maxWidth": 640])
    cuaAssert(zoomResponse["ok"] as? Bool == true, "handleRequest zoom failed: \(zoomResponse)")
    cuaAssert((zoomResponse["width"] as? Int) == 640 && (zoomResponse["height"] as? Int) == 360, "zoom width/height fields: \(zoomResponse)")
    cuaAssert((zoomResponse["imageWidth"] as? Int) == 640 && (zoomResponse["imageHeight"] as? Int) == 360, "zoom imageWidth/imageHeight fields")
    cuaAssert((zoomResponse["image"] as? String)?.isEmpty == false && (zoomResponse["text"] as? String)?.isEmpty == false, "zoom keeps image/text fields")
    let zoomClick = try pointForLatestFrame(["x": 320, "y": 180])
    cuaAssert(abs(zoomClick.x - 80) < 0.001 && abs(zoomClick.y - 45) < 0.001, "post-zoom click mapping got \(zoomClick)")

    // New screenshot resets base/active and window metadata.
    let next = ScreenFrame(imageWidth: 640, imageHeight: 360, screenBounds: CGRect(x: 0, y: 0, width: 640, height: 360))
    let nextImg = patternImage(width: 640, height: 360, seed: 2)
    installScreenshotBase(image: nextImg, frame: next, app: nil, windowId: nil, windowTitle: "中文窗口 🎯")
    cuaAssert(baseFrame!.imageWidth == 640 && baseImage!.width == 640, "new screenshot resets base")
    let afterReset = try captureZoomJpeg(base: next, x: 10, y: 10, w: 100, h: 50, maxEdge: 400)
    cuaAssert(afterReset.3.screenBounds == CGRect(x: 10, y: 10, width: 100, height: 50), "zoom after reset maps against new base: \(afterReset.3.screenBounds)")
    let expectedReset = try zoomExpectedJPEG(base: nextImg, rect: CGRect(x: 10, y: 10, width: 100, height: 50), maxEdge: 400)
    cuaAssert(afterReset.0 == expectedReset, "zoom after reset crops new base pixels")

    // Window-scoped base: 600x400 pt window at 2x pixels with origin (200,150).
    let winFrame = ScreenFrame(imageWidth: 1200, imageHeight: 800, screenBounds: CGRect(x: 200, y: 150, width: 600, height: 400))
    let winImg = patternImage(width: 1200, height: 800, seed: 3)
    installScreenshotBase(image: winImg, frame: winFrame, app: nil, windowId: "42", windowTitle: "文档 中文")
    let winZoom = try captureZoomJpeg(base: winFrame, x: 300, y: 200, w: 300, h: 200, maxEdge: 600)
    let expectedWinBounds = CGRect(x: 350, y: 250, width: 150, height: 100)
    cuaAssert(winZoom.3.screenBounds == expectedWinBounds, "window zoom screenBounds expected \(expectedWinBounds), got \(winZoom.3.screenBounds)")
    let winClick = try pointForLatestFrame(["x": 300, "y": 200])
    cuaAssert(abs(winClick.x - 425) < 0.001 && abs(winClick.y - 300) < 0.001, "window zoom click mapping got \(winClick)")
    let winExpected = try zoomExpectedJPEG(base: winImg, rect: CGRect(x: 300, y: 200, width: 300, height: 200), maxEdge: 600)
    cuaAssert(winZoom.0 == winExpected, "window zoom crops base pixels")
    let winResponse = handleRequest(["command": "zoom", "x": 0, "y": 0, "w": 100, "h": 100, "maxWidth": 400])
    cuaAssert(winResponse["ok"] as? Bool == true, "window zoom response \(winResponse)")
    cuaAssert(winResponse["windowId"] as? String == "42", "zoom preserves windowId: \(winResponse)")
    cuaAssert(winResponse["windowTitle"] as? String == "文档 中文", "zoom preserves multibyte windowTitle: \(winResponse)")
    // The response must survive the JSON-lines encoder byte-for-byte.
    let reply = jsonReply(winResponse)
    cuaAssert(reply.last == 0x0A, "jsonReply newline terminated")
    let decoded = try JSONSerialization.jsonObject(with: reply.dropLast()) as! [String: Any]
    cuaAssert(decoded["windowTitle"] as? String == "文档 中文", "multibyte JSON round trip failed")
    cuaAssert((decoded["text"] as? String)?.contains("un-zoomed") == true, "zoom text preserved multibyte/semantics")
    cuaAssert((decoded["width"] as? Int) == 400 && (decoded["height"] as? Int) == 400, "window zoom dimension fields")
    cuaAssert((decoded["imageWidth"] as? Int) == 400 && (decoded["imageHeight"] as? Int) == 400, "window zoom image dimensions")

    // Screenshot payload helper carries the shared dimension fields too.
    let shotPayload = screenshotPayload(image: Data([1, 2, 3]), width: 1280, height: 720, frame: base, zoom: false)
    cuaAssert((shotPayload["width"] as? Int) == 1280 && (shotPayload["height"] as? Int) == 720, "screenshot payload width/height")
    cuaAssert((shotPayload["imageWidth"] as? Int) == 1280 && (shotPayload["imageHeight"] as? Int) == 720, "screenshot payload imageWidth/imageHeight")
    cuaAssert(shotPayload["image"] as? String == "AQID", "screenshot payload keeps base64 image string")
    cuaAssert((shotPayload["text"] as? String)?.contains("1280x720") == true, "screenshot payload keeps text")

    // ── Short-burst SCStream latest-frame buffer & idle-stop policy ──
    let t0 = CMTime(seconds: 100.0, preferredTimescale: 1_000_000)
    let t1 = CMTime(seconds: 101.0, preferredTimescale: 1_000_000)
    let frameBuffer = LatestFrameBuffer()
    let streamImg1 = patternImage(width: 64, height: 48, seed: 5)
    let streamImg2 = patternImage(width: 64, height: 48, seed: 6)
    let streamImg3 = patternImage(width: 64, height: 48, seed: 7)
    let stored1 = frameBuffer.store(image: streamImg1, timestamp: t0, receivedUptime: 50.0)
    cuaAssert(stored1.sequence == 1, "first stored frame sequence 1, got \(stored1.sequence)")
    let barrierBeforeStream = FrameFreshnessBarrier(hostTime: CMTime(seconds: 99.0, preferredTimescale: 1_000_000), uptime: 49.0)
    let barrierAfterFirst = FrameFreshnessBarrier(hostTime: CMTime(seconds: 100.5, preferredTimescale: 1_000_000), uptime: 50.5)
    cuaAssert(frameBuffer.latest(freshSince: barrierBeforeStream)?.sequence == 1, "frame newer than barrier accepted")
    cuaAssert(frameBuffer.latest(freshSince: barrierAfterFirst) == nil, "frame older than request barrier rejected (stale)")
    let stored2 = frameBuffer.store(image: streamImg2, timestamp: t1, receivedUptime: 51.0)
    cuaAssert(stored2.sequence == 2 && frameBuffer.sequence == 2, "sequence increments per stored frame")
    cuaAssert(frameBuffer.storedCount == 2 && frameBuffer.droppedCount == 1, "only the latest frame is kept; older frames dropped")
    cuaAssert(frameBuffer.current()?.image === streamImg2, "latest-frame slot holds newest image")
    cuaAssert(frameBuffer.latest(freshSince: barrierAfterFirst)?.sequence == 2, "post-barrier frame accepted")
    let stored3 = frameBuffer.store(image: streamImg3, timestamp: CMTime(seconds: 102.0, preferredTimescale: 1_000_000), receivedUptime: 52.0)
    cuaAssert(stored3.sequence == 3 && frameBuffer.droppedCount == 2 && frameBuffer.current()?.image === streamImg3, "third frame replaces second without queueing")
    let exactBarrier = FrameFreshnessBarrier(hostTime: CMTime(seconds: 102.0, preferredTimescale: 1_000_000), uptime: 52.0)
    cuaAssert(frameBuffer.latest(freshSince: exactBarrier)?.sequence == 3, "frame at exact barrier timestamp accepted")
    frameBuffer.clear()
    cuaAssert(frameBuffer.current() == nil && frameBuffer.latest(freshSince: barrierBeforeStream) == nil && frameBuffer.clearCount == 1, "clear drops buffered frame")
    cuaAssert(frameBuffer.sequence == 3, "clear does not reset sequence")

    let invalidTsBuffer = LatestFrameBuffer()
    invalidTsBuffer.store(image: streamImg1, timestamp: .invalid, receivedUptime: 60.0)
    cuaAssert(invalidTsBuffer.latest(freshSince: FrameFreshnessBarrier(hostTime: .invalid, uptime: 59.0))?.sequence == 1, "invalid timestamp falls back to received uptime (fresh)")
    cuaAssert(invalidTsBuffer.latest(freshSince: FrameFreshnessBarrier(hostTime: .invalid, uptime: 61.0)) == nil, "invalid timestamp falls back to received uptime (stale)")

    let hostNow = CMTime(seconds: 500.0, preferredTimescale: 1_000_000)
    let hostLikePTS = CMTime(seconds: 499.85, preferredTimescale: 1_000_000)
    cuaAssert(CMTimeCompare(normalizedFrameTimestamp(presentation: hostLikePTS, hostNow: hostNow), hostLikePTS) == 0, "host-domain PTS preserved")
    let relativePTS = CMTime(value: 1, timescale: 15)
    cuaAssert(CMTimeCompare(normalizedFrameTimestamp(presentation: relativePTS, hostNow: hostNow), hostNow) == 0, "relative PTS replaced by host time")
    cuaAssert(CMTimeCompare(normalizedFrameTimestamp(presentation: .invalid, hostNow: hostNow), hostNow) == 0, "invalid PTS replaced by host time")
    let nowBarrier = FrameFreshnessBarrier.now()
    cuaAssert(nowBarrier.hostTime.isNumeric && nowBarrier.uptime > 0, "freshness barrier uses host time and uptime")

    var idleTracker = StreamIdleTracker(idleInterval: 1.5)
    cuaAssert(idleTracker.idleInterval == 1.5, "idle interval configured")
    let g1 = idleTracker.touch(now: 100.0)
    cuaAssert(g1 == 1, "first touch generation 1")
    cuaAssert(!idleTracker.shouldStop(generation: g1, now: 100.5, activeRequests: 0), "stream stays alive before idle interval")
    cuaAssert(!idleTracker.shouldStop(generation: g1, now: 103.0, activeRequests: 1), "in-flight request blocks idle stop")
    cuaAssert(idleTracker.shouldStop(generation: g1, now: 101.5, activeRequests: 0), "stream stops after idle interval")
    cuaAssert(!idleTracker.shouldStop(generation: g1 &+ 1, now: 102.0, activeRequests: 0), "stale timer generation ignored")
    let g2 = idleTracker.touch(now: 101.0)
    cuaAssert(g2 == 2, "touch bumps generation")
    cuaAssert(!idleTracker.shouldStop(generation: g1, now: 104.0, activeRequests: 0), "earlier timer cannot stop reused stream")
    cuaAssert(idleTracker.shouldStop(generation: g2, now: 102.5, activeRequests: 0), "new timer stops after interval")
    let g3 = idleTracker.invalidate()
    cuaAssert(g3 == 3 && !idleTracker.shouldStop(generation: g2, now: 105.0, activeRequests: 0), "invalidate cancels pending timer")
    let oldStream = NSObject()
    let currentStream = NSObject()
    cuaAssert(isCurrentStream(Optional(oldStream), stopped: oldStream), "matching stream stop is current")
    cuaAssert(!isCurrentStream(Optional(currentStream), stopped: oldStream), "late stop from an older stream is not current")
    cuaAssert(!isCurrentStream(nil, stopped: oldStream), "stop after the stream was already cleared is not current")
    if #available(macOS 14.0, *) {
        cuaAssert(FullScreenStreamCapture.defaultIdleInterval == 1.5 && FullScreenStreamCapture.defaultIdleInterval >= 1.0 && FullScreenStreamCapture.defaultIdleInterval <= 2.0, "idle stop bounded 1–2 s")
    }

    func testPixelBuffer(width: Int, height: Int, b: UInt8, g: UInt8, r: UInt8) -> CVPixelBuffer? {
        var pb: CVPixelBuffer?
        let attrs = [
            kCVPixelBufferCGImageCompatibilityKey as String: true,
            kCVPixelBufferCGBitmapContextCompatibilityKey as String: true,
        ] as CFDictionary
        guard CVPixelBufferCreate(kCFAllocatorDefault, width, height, kCVPixelFormatType_32BGRA, attrs, &pb) == kCVReturnSuccess,
              let buffer = pb else { return nil }
        CVPixelBufferLockBaseAddress(buffer, [])
        defer { CVPixelBufferUnlockBaseAddress(buffer, []) }
        guard let base = CVPixelBufferGetBaseAddress(buffer) else { return nil }
        let ptr = base.assumingMemoryBound(to: UInt8.self)
        let stride = CVPixelBufferGetBytesPerRow(buffer)
        for y in 0..<height {
            for x in 0..<width {
                let p = ptr + y * stride + x * 4
                p[0] = b
                p[1] = g
                p[2] = r
                p[3] = 255
            }
        }
        return buffer
    }
    func sampleRGB(_ image: CGImage, x: Int, y: Int) -> (Int, Int, Int)? {
        guard let crop = image.cropping(to: CGRect(x: x, y: y, width: 1, height: 1)) else { return nil }
        var data = [UInt8](repeating: 0, count: 4)
        let drawn = data.withUnsafeMutableBytes { raw -> Bool in
            guard let ctx = CGContext(
                data: raw.baseAddress,
                width: 1,
                height: 1,
                bitsPerComponent: 8,
                bytesPerRow: 4,
                space: CGColorSpaceCreateDeviceRGB(),
                bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue
            ) else { return false }
            ctx.draw(crop, in: CGRect(x: 0, y: 0, width: 1, height: 1))
            return true
        }
        guard drawn else { return nil }
        return (Int(data[0]), Int(data[1]), Int(data[2]))
    }
    if let pb = testPixelBuffer(width: 32, height: 24, b: 0x20, g: 0x40, r: 0x60),
       let converted = cgImageFromPixelBuffer(pb) {
        cuaAssert(converted.width == 32 && converted.height == 24, "pixel buffer conversion dimensions got \(converted.width)x\(converted.height)")
        if let rgb = sampleRGB(converted, x: 5, y: 5) {
            cuaAssert(abs(rgb.0 - 0x60) <= 2 && abs(rgb.1 - 0x40) <= 2 && abs(rgb.2 - 0x20) <= 2, "BGRA pixel buffer converted to RGB, got \(rgb)")
        } else {
            cuaAssert(false, "could not sample converted pixel buffer image")
        }
    } else {
        cuaAssert(false, "could not create/convert test CVPixelBuffer")
    }

    let streamReply = screenshotPayload(
        image: Data([9, 8, 7]),
        width: 64,
        height: 48,
        frame: base,
        zoom: false,
        captureMode: "stream",
        streamInfo: [
            "streamSequence": 7,
            "streamFrameAgeMs": 12,
            "streamIdleStopMs": 1500,
        ]
    )
    cuaAssert(streamReply["captureMode"] as? String == "stream", "screenshot payload reports captureMode stream")
    cuaAssert(streamReply["streamSequence"] as? Int == 7 && streamReply["streamFrameAgeMs"] as? Int == 12 && streamReply["streamIdleStopMs"] as? Int == 1500, "screenshot payload keeps stream metadata fields")
    cuaAssert(shotPayload["captureMode"] == nil, "default screenshot payload omits captureMode")
    let fallbackReply = screenshotPayload(image: Data([1]), width: 64, height: 48, frame: base, zoom: false, captureMode: "screenshot_manager", streamInfo: ["streamFallback": true])
    cuaAssert(fallbackReply["captureMode"] as? String == "screenshot_manager" && fallbackReply["streamFallback"] as? Bool == true, "fallback payload reports captureMode and streamFallback")

    // P2 protocol: frameId/treeRevision guards, receipts without replay, persist/path.
    installScreenshotBase(image: baseImg, frame: base, app: nil, windowId: nil, windowTitle: nil)
    let baseFrameId = protocolBaseFrameId!
    let zoomWithGuard = handleRequest(["command": "zoom", "x": 0, "y": 0, "w": 160, "h": 90, "maxWidth": 640, "persist": false, "expectedFrameId": Int(baseFrameId)])
    cuaAssert(zoomWithGuard["ok"] as? Bool == true, "guarded zoom on base frame failed: \(zoomWithGuard)")
    cuaAssert(zoomWithGuard["path"] == nil, "persist:false must not write a screenshot path")
    let zoomedFrameId = protocolCurrentFrameId!
    cuaAssert(zoomedFrameId > baseFrameId, "zoom assigns a new current frameId")
    cuaAssert((zoomWithGuard["frameId"] as? Int) == Int(zoomedFrameId), "zoom payload carries frameId")
    let staleZoom = handleRequest(["command": "zoom", "x": 0, "y": 0, "w": 160, "h": 90, "maxWidth": 640, "persist": false, "expectedFrameId": Int(zoomedFrameId)])
    cuaAssert(staleZoom["ok"] as? Bool == false && staleZoom["code"] as? String == "stale_target", "zoom guard must compare against the un-zoomed base frame: \(staleZoom)")
    let guardedWait = handleRequest(["command": "wait", "ms": 1, "expectedFrameId": Int(zoomedFrameId)])
    cuaAssert(guardedWait["ok"] as? Bool == true, "matching expectedFrameId accepted: \(guardedWait)")
    let staleWait = handleRequest(["command": "wait", "ms": 1, "expectedFrameId": Int(zoomedFrameId + 1)])
    cuaAssert(staleWait["ok"] as? Bool == false && staleWait["code"] as? String == "stale_target", "stale expectedFrameId rejected: \(staleWait)")
    protocolTreeRevisions["default"] = 420
    let guardedTreeWait = handleRequest(["command": "wait", "ms": 1, "expectedTreeRevision": 420])
    cuaAssert(guardedTreeWait["ok"] as? Bool == true, "matching expectedTreeRevision accepted: \(guardedTreeWait)")
    let staleTreeWait = handleRequest(["command": "wait", "ms": 1, "expectedTreeRevision": 419])
    cuaAssert(staleTreeWait["ok"] as? Bool == false && staleTreeWait["code"] as? String == "stale_target", "stale expectedTreeRevision rejected: \(staleTreeWait)")
    let scopedTreeWait = handleRequest(["command": "wait", "ms": 1, "app": "Demo", "expectedTreeRevision": 420])
    cuaAssert(scopedTreeWait["ok"] as? Bool == false && scopedTreeWait["code"] as? String == "stale_target", "tree guards are per target: \(scopedTreeWait)")
    protocolTreeRevisions["a:Demo"] = 777
    let batchTreeWait = handleRequest(["command": "batch", "actions": [["command": "wait", "ms": 1, "app": "Demo"]], "expectedTreeRevision": 777])
    cuaAssert(batchTreeWait["ok"] as? Bool == true, "batch guard resolves a shared explicit item target: \(batchTreeWait)")

    // Screenshot edge contract matches the Agent schema and native helper.
    cuaAssert(screenshotMaxEdge([:]) == 2048, "default screenshot edge must be 2048")
    cuaAssert(screenshotMaxEdge(["maxWidth": 1600]) == 1600, "explicit maxWidth respected")
    cuaAssert(screenshotMaxEdge(["maxWidth": 5000]) == 3840, "maxWidth capped at 3840")
    cuaAssert(screenshotMaxEdge(["maxWidth": 100]) == 320, "maxWidth floored at 320")
    cuaAssert(screenshotMaxEdge(["maxWidth": "1200"]) == 1200, "numeric string maxWidth accepted")

    // A tree observed on an explicit window keeps post-action refreshes on
    // that window; explicit app/default actions do not inherit the pin.
    axTargetWindowId = 123; axTargetWindowExplicit = true
    cuaAssert(axRefreshWindowID(for: [:]) == 123 && axRefreshTargetKey(for: [:]) == "w:123", "pinned window refresh")
    cuaAssert(axRefreshWindowID(for: ["windowId": "456", "app": "Other"]) == 456, "explicit window request wins")
    cuaAssert(axRefreshWindowID(for: ["app": "Other"]) == nil && axRefreshTargetKey(for: ["app": "Other"]) == "a:Other", "explicit app does not inherit window pin")
    axTargetWindowExplicit = false
    cuaAssert(axRefreshWindowID(for: [:]) == nil, "focused-window observation does not pin")
    axTargetWindowId = nil

    let firstReceipt = handleRequest(["command": "wait", "ms": 25, "requestId": "req-swift-1"])
    cuaAssert(firstReceipt["ok"] as? Bool == true && firstReceipt["requestId"] as? String == "req-swift-1", "requestId echoed: \(firstReceipt)")
    let replayReceipt = handleRequest(["command": "wait", "ms": 500, "requestId": "req-swift-1"])
    cuaAssert((replayReceipt["waitedMs"] as? Int) == 25, "duplicate requestId returns cached receipt without replay: \(replayReceipt)")
    let lookedUpReceipt = handleRequest(["command": "receipt", "requestId": "req-swift-1"])
    cuaAssert((lookedUpReceipt["waitedMs"] as? Int) == 25 && lookedUpReceipt["requestId"] as? String == "req-swift-1", "receipt lookup returns cached outcome: \(lookedUpReceipt)")
    let missingReceipt = handleRequest(["command": "receipt", "requestId": "req-swift-missing"])
    cuaAssert(missingReceipt["ok"] as? Bool == false && missingReceipt["code"] as? String == "not_found" && missingReceipt["requestId"] as? String == "req-swift-missing", "missing receipt reports not_found with id: \(missingReceipt)")
    let erroredReceipt = handleRequest(["command": "wait", "ms": 1, "expectedFrameId": 999_999, "requestId": "req-swift-error"])
    cuaAssert(erroredReceipt["ok"] as? Bool == false && erroredReceipt["code"] as? String == "stale_target" && erroredReceipt["requestId"] as? String == "req-swift-error", "error receipt cached under requestId: \(erroredReceipt)")
    let erroredLookup = handleRequest(["command": "receipt", "requestId": "req-swift-error"])
    cuaAssert(erroredLookup["code"] as? String == "stale_target" && erroredLookup["requestId"] as? String == "req-swift-error", "error receipt lookup returns cached error: \(erroredLookup)")

    let persistDir = (NSTemporaryDirectory() as NSString).appendingPathComponent("cua-selftest-home-\(UUID().uuidString)")
    setenv("FUTURE_HOME", persistDir, 1)
    let defaultPersist = handleRequest(["command": "zoom", "x": 0, "y": 0, "w": 40, "h": 30, "maxWidth": 320])
    cuaAssert(defaultPersist["ok"] as? Bool == true, "default-persist zoom failed: \(defaultPersist)")
    if let path = defaultPersist["path"] as? String {
        cuaAssert(path.hasPrefix(persistDir + "/cua-screenshots/") && FileManager.default.fileExists(atPath: path), "saved screenshot path under FUTURE_HOME: \(path)")
        cuaAssert((defaultPersist["text"] as? String ?? "").contains("Saved image: \(path)"), "screenshot text mentions saved path")
    } else {
        cuaAssert(false, "default screenshot should persist and return path: \(defaultPersist)")
    }
    let optedOut = handleRequest(["command": "zoom", "x": 0, "y": 0, "w": 40, "h": 30, "maxWidth": 320, "persist": false])
    cuaAssert(optedOut["ok"] as? Bool == true && optedOut["path"] == nil, "persist:false omits path: \(optedOut)")
    try? FileManager.default.removeItem(atPath: persistDir)

    // ── P2/P3 protocol: session isolation, deadline, image handles, metadata ──
    let statusResp = handleRequest(["command": "status"])
    cuaAssert(statusResp["ok"] as? Bool == true, "status ok: \(statusResp)")
    let epoch = statusResp["helperEpoch"] as? String ?? ""
    cuaAssert(!epoch.isEmpty, "status returns helperEpoch")
    cuaAssert((statusResp["features"] as? [String])?.contains("session-isolation") == true, "status returns features list: \(statusResp["features"] ?? "nil")")
    cuaAssert((statusResp["features"] as? [String])?.contains("image-handle") == true, "features lists image handles")
    cuaAssert((statusResp["backend"] as? String)?.isEmpty == false, "status returns backend")
    cuaAssert(statusResp["degradation"] is [String], "status returns degradation reasons array")
    cuaAssert((statusResp["lastRequestMs"] as? NSNumber) != nil, "status returns numeric lastRequestMs")
    cuaAssert((statusResp["backendDetails"] as? [String: Any])?["imageScale"] as? String == lastImageScaleBackend, "status backendDetails reflects image backend")
    let capsResp = handleRequest(["command": "capabilities"])
    cuaAssert(capsResp["ok"] as? Bool == true && capsResp["helperEpoch"] as? String == epoch, "capabilities shares helperEpoch")
    cuaAssert((capsResp["features"] as? [String])?.contains("deadline") == true && capsResp["backend"] as? String != nil && capsResp["degradation"] is [String] && (capsResp["lastRequestMs"] as? NSNumber) != nil, "capabilities returns enumeration metadata")
    _ = handleRequest(["command": "wait", "ms": 20])
    let statusAfterWait = handleRequest(["command": "status"])
    cuaAssert((statusAfterWait["lastRequestMs"] as? NSNumber)?.doubleValue ?? 0 >= 10, "lastRequestMs records the previous request duration: \(statusAfterWait["lastRequestMs"] ?? "nil")")
    cuaAssert(Set(axObserverNotificationNames).count == axObserverNotificationNames.count, "AX notification list deduplicated")
    cuaAssert(axObserverNotificationNames.contains(where: { $0.contains("Window") }), "AX notifications cover window changes")
    cuaAssert(axObserverNotificationNames.contains(where: { $0.contains("Focused") }), "AX notifications cover focus changes")
    cuaAssert(axObserverNotificationNames.contains("AXValueChanged"), "AX notifications cover value changes")
    cuaAssert(axObserverNotificationNames.contains("AXLayoutChanged"), "AX notifications cover layout changes")
    cuaAssert(axNotificationIndicatesFocusLoss("AXApplicationDeactivated") && axNotificationIndicatesFocusLoss("AXMainWindowChanged") && !axNotificationIndicatesFocusLoss("AXValueChanged"), "focus-loss classification")

    // Echo fields, epoch guard and target/deadline echo.
    let echoTarget: [String: Any] = ["pid": 1234, "windowId": "w9", "displayId": 1]
    let echoResp = handleRequest(["command": "wait", "ms": 1, "sessionId": "echo-selftest", "helperEpoch": epoch, "target": echoTarget, "deadlineMs": 5000])
    cuaAssert(echoResp["ok"] as? Bool == true && echoResp["sessionId"] as? String == "echo-selftest", "sessionId echoed: \(echoResp)")
    cuaAssert(echoResp["helperEpoch"] as? String == epoch, "helperEpoch echoed")
    cuaAssert((echoResp["target"] as? [String: Any])?["windowId"] as? String == "w9", "target echoed")
    cuaAssert(number(echoResp, "deadlineMs") == 5000 && (echoResp["waitedMs"] as? Int) == 1, "deadlineMs echoed and wait ran")
    let staleEpochResp = handleRequest(["command": "wait", "ms": 1, "helperEpoch": "bogus-epoch"])
    cuaAssert(staleEpochResp["ok"] as? Bool == false && staleEpochResp["code"] as? String == "stale_epoch" && staleEpochResp["helperEpoch"] as? String == epoch, "mismatched helperEpoch rejects with stale_epoch and reports current epoch: \(staleEpochResp)")
    let statusStaleEpoch = handleRequest(["command": "status", "helperEpoch": "bogus-epoch"])
    cuaAssert(statusStaleEpoch["ok"] as? Bool == true && statusStaleEpoch["helperEpoch"] as? String == epoch, "status still reports current epoch to a stale client")

    // Deadline covers waits and rejects actions after timeout.
    let futureWait = handleRequest(["command": "wait", "ms": 5, "deadlineMs": 500])
    cuaAssert(futureWait["ok"] as? Bool == true && (futureWait["waitedMs"] as? Int) == 5, "wait within relative deadline succeeds")
    let shortDeadlineStart = ProcessInfo.processInfo.systemUptime
    let overDeadlineWait = handleRequest(["command": "wait", "ms": 200, "deadlineMs": 25])
    let shortDeadlineElapsedMs = (ProcessInfo.processInfo.systemUptime - shortDeadlineStart) * 1000.0
    cuaAssert(overDeadlineWait["ok"] as? Bool == false && overDeadlineWait["code"] as? String == "deadline_exceeded", "wait past deadline fails: \(overDeadlineWait)")
    cuaAssert(shortDeadlineElapsedMs >= 15 && shortDeadlineElapsedMs < 180, "deadline caps wait duration, got \(shortDeadlineElapsedMs) ms")
    let expiredWait = handleRequest(["command": "wait", "ms": 1, "deadlineMs": 0])
    cuaAssert(expiredWait["ok"] as? Bool == false && expiredWait["code"] as? String == "deadline_exceeded", "zero relative deadline expired")
    let baseBeforeExpiredZoom = protocolCurrentFrameId
    let expiredZoom = handleRequest(["command": "zoom", "x": 0, "y": 0, "w": 100, "h": 50, "maxWidth": 320, "persist": false, "deadlineMs": 0])
    cuaAssert(expiredZoom["ok"] as? Bool == false && expiredZoom["code"] as? String == "deadline_exceeded", "expired request rejects zoom action: \(expiredZoom)")
    cuaAssert(protocolCurrentFrameId == baseBeforeExpiredZoom, "rejected zoom did not mutate frame state")
    let absoluteFuture = Int64((Date().timeIntervalSince1970 + 0.5) * 1000.0)
    let absoluteWait = handleRequest(["command": "wait", "ms": 1, "deadlineMs": absoluteFuture])
    cuaAssert(absoluteWait["ok"] as? Bool == true, "absolute epoch deadline accepted: \(absoluteWait)")
    let absolutePast = Int64((Date().timeIntervalSince1970 - 1.0) * 1000.0)
    let absoluteExpired = handleRequest(["command": "wait", "ms": 1, "deadlineMs": absolutePast])
    cuaAssert(absoluteExpired["ok"] as? Bool == false && absoluteExpired["code"] as? String == "deadline_exceeded", "absolute expired deadline rejects")
    let batchDeadlineStart = ProcessInfo.processInfo.systemUptime
    let batchDeadline = handleRequest(["command": "batch", "deadlineMs": 80, "actions": [["command": "wait", "ms": 20], ["command": "wait", "ms": 200]]])
    let batchDeadlineElapsedMs = (ProcessInfo.processInfo.systemUptime - batchDeadlineStart) * 1000.0
    cuaAssert(batchDeadline["ok"] as? Bool == false && batchDeadline["code"] as? String == "deadline_exceeded" && (batchDeadline["error"] as? String ?? "").contains("item 2"), "batch stops before action after deadline: \(batchDeadline)")
    cuaAssert(batchDeadlineElapsedMs >= 60 && batchDeadlineElapsedMs < 220, "batch deadline bounds total wait, got \(batchDeadlineElapsedMs) ms")

    // Session isolation: frames/base frames, receipts, tree revisions.
    let sessBaseImg = patternImage(width: 1280, height: 720, seed: 11)
    let sessBaseFrame = ScreenFrame(imageWidth: 1280, imageHeight: 720, screenBounds: CGRect(x: 0, y: 0, width: 1280, height: 720))
    installScreenshotBase(image: sessBaseImg, frame: sessBaseFrame, app: nil, windowId: nil, windowTitle: nil)
    let sessANoBase = handleRequest(["command": "zoom", "x": 0, "y": 0, "w": 100, "h": 50, "maxWidth": 320, "persist": false, "sessionId": "sess-a"])
    cuaAssert(sessANoBase["ok"] as? Bool == false && sessANoBase["code"] as? String == "no_screenshot", "new session has no inherited frame base: \(sessANoBase)")
    withProtocolSessionState("s:sess-a") {
        let aImg = patternImage(width: 800, height: 400, seed: 12)
        let aFrame = ScreenFrame(imageWidth: 800, imageHeight: 400, screenBounds: CGRect(x: 0, y: 0, width: 400, height: 200))
        installScreenshotBase(image: aImg, frame: aFrame, app: nil, windowId: "wA", windowTitle: "Session A")
        protocolTreeRevisions["default"] = 111
    }
    let sessAZoom = handleRequest(["command": "zoom", "x": 0, "y": 0, "w": 200, "h": 100, "maxWidth": 400, "persist": false, "sessionId": "sess-a"])
    cuaAssert(sessAZoom["ok"] as? Bool == true && sessAZoom["windowId"] as? String == "wA", "session A zoom uses its own base: \(sessAZoom)")
    cuaAssert((sessAZoom["screenPoints"] as? [String: Any])?["width"] as? Int == 100 && (sessAZoom["screenPoints"] as? [String: Any])?["height"] as? Int == 50, "session A Retina base mapping got \(sessAZoom["screenPoints"] ?? "nil")")
    let sessDefaultZoom = handleRequest(["command": "zoom", "x": 0, "y": 0, "w": 200, "h": 100, "maxWidth": 400, "persist": false])
    cuaAssert(sessDefaultZoom["ok"] as? Bool == true, "default zoom after session A: \(sessDefaultZoom)")
    cuaAssert((sessDefaultZoom["screenPoints"] as? [String: Any])?["width"] as? Int == 200 && (sessDefaultZoom["screenPoints"] as? [String: Any])?["height"] as? Int == 100, "default frame unaffected by session A: \(sessDefaultZoom["screenPoints"] ?? "nil")")
    cuaAssert(baseFrame?.imageWidth == 1280 && baseImage?.width == 1280, "default globals restored after session request")
    let aReceipt = handleRequest(["command": "wait", "ms": 5, "requestId": "sess-receipt", "sessionId": "sess-a"])
    cuaAssert(aReceipt["sessionId"] as? String == "sess-a" && (aReceipt["waitedMs"] as? Int) == 5, "session A receipt recorded: \(aReceipt)")
    let defaultSameReceiptId = handleRequest(["command": "wait", "ms": 40, "requestId": "sess-receipt"])
    cuaAssert((defaultSameReceiptId["waitedMs"] as? Int) == 40 && defaultSameReceiptId["sessionId"] == nil, "default session does not reuse session A receipt: \(defaultSameReceiptId)")
    let aReceiptLookup = handleRequest(["command": "receipt", "requestId": "sess-receipt", "sessionId": "sess-a"])
    cuaAssert((aReceiptLookup["waitedMs"] as? Int) == 5 && aReceiptLookup["sessionId"] as? String == "sess-a", "session A receipt lookup: \(aReceiptLookup)")
    let bReceiptLookup = handleRequest(["command": "receipt", "requestId": "sess-receipt", "sessionId": "sess-b"])
    cuaAssert(bReceiptLookup["ok"] as? Bool == false && bReceiptLookup["code"] as? String == "not_found", "session B cannot see session A receipt: \(bReceiptLookup)")
    protocolTreeRevisions["default"] = 900
    let aTreeGuard = handleRequest(["command": "wait", "ms": 1, "expectedTreeRevision": 111, "sessionId": "sess-a"])
    cuaAssert(aTreeGuard["ok"] as? Bool == true, "session A tree revision isolated: \(aTreeGuard)")
    let defaultTreeGuard = handleRequest(["command": "wait", "ms": 1, "expectedTreeRevision": 900])
    cuaAssert(defaultTreeGuard["ok"] as? Bool == true, "default tree revision isolated: \(defaultTreeGuard)")
    let bTreeGuard = handleRequest(["command": "wait", "ms": 1, "expectedTreeRevision": 111, "sessionId": "sess-b"])
    cuaAssert(bTreeGuard["ok"] as? Bool == false && bTreeGuard["code"] as? String == "stale_target", "session B has its own tree revisions: \(bTreeGuard)")
    let aWrongTreeGuard = handleRequest(["command": "wait", "ms": 1, "expectedTreeRevision": 900, "sessionId": "sess-a"])
    cuaAssert(aWrongTreeGuard["ok"] as? Bool == false && aWrongTreeGuard["code"] as? String == "stale_target", "session A rejects default revision: \(aWrongTreeGuard)")

    // Short-lived image handles: retrieval, includeImage, expiration, caps.
    protocolImages = []
    installScreenshotBase(image: sessBaseImg, frame: sessBaseFrame, app: nil, windowId: nil, windowTitle: nil)
    let imageZoom = handleRequest(["command": "zoom", "x": 0, "y": 0, "w": 160, "h": 90, "maxWidth": 640, "persist": false])
    cuaAssert(imageZoom["ok"] as? Bool == true, "zoom for image handle: \(imageZoom)")
    let zoomImageId = imageZoom["imageId"] as? String ?? ""
    let zoomImageB64 = imageZoom["image"] as? String ?? ""
    cuaAssert(!zoomImageId.isEmpty && !zoomImageB64.isEmpty, "zoom response carries imageId and image")
    let fetchedImage = handleRequest(["command": "image", "imageId": zoomImageId])
    cuaAssert(fetchedImage["ok"] as? Bool == true && fetchedImage["image"] as? String == zoomImageB64, "command image returns the cached image byte-for-byte")
    cuaAssert((fetchedImage["width"] as? Int) == 640 && (fetchedImage["height"] as? Int) == 360 && (fetchedImage["bytes"] as? Int) == Data(base64Encoded: zoomImageB64)?.count, "image command metadata matches")
    let noImageZoom = handleRequest(["command": "zoom", "x": 0, "y": 0, "w": 80, "h": 45, "maxWidth": 320, "persist": false, "includeImage": false])
    cuaAssert(noImageZoom["ok"] as? Bool == true && noImageZoom["image"] == nil && (noImageZoom["imageId"] as? String)?.isEmpty == false, "includeImage:false omits base64 but keeps imageId: \(noImageZoom)")
    let noImageId = noImageZoom["imageId"] as? String ?? ""
    let fetchedNoImage = handleRequest(["command": "image", "imageId": noImageId, "includeImage": false])
    cuaAssert(fetchedNoImage["ok"] as? Bool == true && fetchedNoImage["image"] == nil && (fetchedNoImage["width"] as? Int) == 320, "image command honors includeImage:false")
    let fetchedFromOtherSession = handleRequest(["command": "image", "imageId": zoomImageId, "sessionId": "sess-b"])
    cuaAssert(fetchedFromOtherSession["ok"] as? Bool == false && fetchedFromOtherSession["code"] as? String == "image_not_found", "image handles are session-scoped: \(fetchedFromOtherSession)")
    if let idx = protocolImages.firstIndex(where: { $0.id == zoomImageId }) {
        let old = protocolImages[idx]
        protocolImages[idx] = ProtocolImage(id: old.id, data: old.data, width: old.width, height: old.height, frameId: old.frameId, createdAt: old.createdAt, expiresAt: Date().timeIntervalSince1970 - 1)
    } else {
        cuaAssert(false, "stored image handle missing from session cache")
    }
    let expiredImage = handleRequest(["command": "image", "imageId": zoomImageId])
    cuaAssert(expiredImage["ok"] as? Bool == false && expiredImage["code"] as? String == "image_not_found", "expired image handle reports image_not_found: \(expiredImage)")
    let missingImage = handleRequest(["command": "image", "imageId": "img-missing"])
    cuaAssert(missingImage["code"] as? String == "image_not_found", "unknown image handle reports image_not_found")
    protocolImages = []
    let imageNow = 1000.0
    var imageIds: [String] = []
    for index in 0..<15 {
        let stored = storeProtocolImage(Data([UInt8(index)]), width: 1, height: 1, frameId: nil, now: imageNow)
        imageIds.append(stored.id)
    }
    cuaAssert(protocolImages.count == protocolMaxImages, "image cache bounded by count: \(protocolImages.count)")
    cuaAssert(lookupProtocolImage(imageIds[0], now: imageNow) == nil && lookupProtocolImage(imageIds[14], now: imageNow) != nil, "image cache evicts oldest first")
    protocolImages = []
    let fourMB = Data(count: 4 * 1024 * 1024)
    var byteIds: [String] = []
    for _ in 0..<5 {
        byteIds.append(storeProtocolImage(fourMB, width: 10, height: 10, frameId: nil, now: imageNow).id)
    }
    cuaAssert(protocolImages.count == 4 && protocolImageTotalBytes() <= protocolMaxImageTotalBytes, "image cache bounded by total bytes: count=\(protocolImages.count) bytes=\(protocolImageTotalBytes())")
    cuaAssert(lookupProtocolImage(byteIds[0], now: imageNow) == nil, "byte-bound eviction removes oldest")
    let newestByteImage = byteIds[4]
    cuaAssert(lookupProtocolImage(newestByteImage, now: imageNow + protocolImageTtl - 0.1) != nil, "image valid before TTL")
    cuaAssert(lookupProtocolImage(newestByteImage, now: imageNow + protocolImageTtl) == nil, "image expires at TTL")
    protocolImages = []

    // Screenshot directory pruning: count + total byte caps, keeps newest/keepPath.
    let pruneDir = (NSTemporaryDirectory() as NSString).appendingPathComponent("cua-prune-test-\(UUID().uuidString)")
    try FileManager.default.createDirectory(atPath: pruneDir, withIntermediateDirectories: true)
    var prunePaths: [String] = []
    for index in 0..<8 {
        let path = (pruneDir as NSString).appendingPathComponent("shot-\(index).jpg")
        try Data(count: 1000).write(to: URL(fileURLWithPath: path))
        try FileManager.default.setAttributes([.modificationDate: Date(timeIntervalSince1970: 1000 + Double(index))], ofItemAtPath: path)
        prunePaths.append(path)
    }
    pruneScreenshotDirectory(pruneDir, maxCount: 3, maxBytes: 2000, keepPath: prunePaths[7])
    let remainingAfterCount = try FileManager.default.contentsOfDirectory(atPath: pruneDir).filter { $0.hasSuffix(".jpg") }
    cuaAssert(remainingAfterCount.count <= 3, "prune respects count cap: \(remainingAfterCount)")
    let remainingBytes = remainingAfterCount.reduce(Int64(0)) { sum, name in
        sum + Int64(((try? FileManager.default.attributesOfItem(atPath: (pruneDir as NSString).appendingPathComponent(name))[.size] as? NSNumber)?.int64Value) ?? 0)
    }
    cuaAssert(remainingBytes <= 2000, "prune respects total byte cap: \(remainingBytes)")
    cuaAssert(FileManager.default.fileExists(atPath: prunePaths[7]) && FileManager.default.fileExists(atPath: prunePaths[6]) && !FileManager.default.fileExists(atPath: prunePaths[0]), "prune keeps newest files and removes oldest")
    let pruneDir2 = (NSTemporaryDirectory() as NSString).appendingPathComponent("cua-prune-test2-\(UUID().uuidString)")
    try FileManager.default.createDirectory(atPath: pruneDir2, withIntermediateDirectories: true)
    var prunePaths2: [String] = []
    for index in 0..<4 {
        let path = (pruneDir2 as NSString).appendingPathComponent("shot2-\(index).jpg")
        try Data(count: 1000).write(to: URL(fileURLWithPath: path))
        try FileManager.default.setAttributes([.modificationDate: Date(timeIntervalSince1970: 2000 + Double(index))], ofItemAtPath: path)
        prunePaths2.append(path)
    }
    pruneScreenshotDirectory(pruneDir2, maxCount: 10, maxBytes: 100, keepPath: prunePaths2[3])
    let remaining2 = try FileManager.default.contentsOfDirectory(atPath: pruneDir2).filter { $0.hasSuffix(".jpg") }
    cuaAssert(remaining2.count == 1 && FileManager.default.fileExists(atPath: prunePaths2[3]), "prune keeps the newest/keepPath even if it exceeds byte cap: \(remaining2)")
    try? FileManager.default.removeItem(atPath: pruneDir)
    try? FileManager.default.removeItem(atPath: pruneDir2)

    // ── AXObserver event-driven tree cache/subscription policy ──
    let testObserverBox = AXObserverBox(sessionKey: "selftest-ax", pid: 4242)
    registerAXObserverBox(testObserverBox)
    func makeAXObservation(pid: pid_t, requestKey: String, generation: UInt64, createdAt: TimeInterval, truncated: Bool = false) -> AXTreeObservation {
        AXTreeObservation(
            pid: pid, requestKey: requestKey, diffKey: "diff", header: "Accessibility tree:", fullText: "button", lines: ["button"],
            windowTitle: "", windowId: nil, elementCount: 1, actionableCount: 0, truncated: truncated, elements: [:], appInfo: [:],
            revision: 1, observerGeneration: generation, createdAt: createdAt
        )
    }
    func axDecision(_ snap: AXTreeObservation?, _ box: AXObserverBox, _ requestKey: String, targetAlive: Bool = true, forced: Bool = false, now: TimeInterval = 1002, available: Bool = true) -> String? {
        let ev = box.eventSnapshot()
        if let snap {
            return axTreeCacheRebuildReason(AXTreeCacheEvaluation(
                hasSnapshot: true, requestKeyMatches: snap.requestKey == requestKey && snap.pid == box.pid,
                targetAlive: targetAlive, forced: forced, observerAvailable: available, observerHealthy: ev.healthy,
                observerDirty: ev.dirty, observerFocusLost: ev.focusLost, observerEventLost: ev.eventLost,
                observerGeneration: ev.generation, snapshotGeneration: snap.observerGeneration,
                snapshotTruncated: snap.truncated, snapshotAge: max(0, now - snap.createdAt), maxCacheAge: axTreeCacheMaxAge
            ))
        }
        return axTreeCacheRebuildReason(AXTreeCacheEvaluation(
            hasSnapshot: false, requestKeyMatches: true, targetAlive: targetAlive, forced: forced,
            observerAvailable: available, observerHealthy: ev.healthy, observerDirty: ev.dirty,
            observerFocusLost: ev.focusLost, observerEventLost: ev.eventLost, observerGeneration: ev.generation,
            snapshotGeneration: 0, snapshotTruncated: false, snapshotAge: 0, maxCacheAge: axTreeCacheMaxAge
        ))
    }
    let axReqKey = "w:42|4242|com.test|Test|300|12"
    let axCleanGen = testObserverBox.beginRead()
    let axObservation = makeAXObservation(pid: 4242, requestKey: axReqKey, generation: axCleanGen, createdAt: 1000)
    cuaAssert(axDecision(axObservation, testObserverBox, axReqKey) == nil, "clean observer cache hit")
    cuaAssert(axDecision(axObservation, testObserverBox, axReqKey, forced: true) == "forced", "explicit force rebuilds even when cache is clean")
    cuaAssert(axDecision(axObservation, testObserverBox, "other-key") == "target_or_params_changed", "target/params change rebuilds")
    cuaAssert(axDecision(axObservation, testObserverBox, axReqKey, targetAlive: false) == "target_gone", "dead target rebuilds")
    cuaAssert(axDecision(axObservation, testObserverBox, axReqKey, available: false) == "observer_unavailable", "missing observer rebuilds")
    cuaAssert(axDecision(axObservation, testObserverBox, axReqKey, now: 1000 + axTreeCacheMaxAge) == nil, "cache valid at exact max age")
    cuaAssert(axDecision(axObservation, testObserverBox, axReqKey, now: 1000 + axTreeCacheMaxAge + 0.1) == "periodic_check", "periodic age check rebuilds")
    cuaAssert(axDecision(makeAXObservation(pid: 4242, requestKey: axReqKey, generation: axCleanGen, createdAt: 1000, truncated: true), testObserverBox, axReqKey) == "truncated", "truncated tree is not cached")
    cuaAssert(deliverAXObserverNotification(sessionKey: "selftest-ax", pid: 4242, notification: "AXValueChanged"), "notification reaches registered observer box")
    cuaAssert(testObserverBox.isDirty && axDecision(axObservation, testObserverBox, axReqKey) == "observer_dirty", "notification marks dirty and forces rebuild")
    let genAfterNotification = testObserverBox.beginRead()
    cuaAssert(!testObserverBox.isDirty && genAfterNotification == axCleanGen + 1, "beginRead clears dirty and advances generation")
    let axObservation2 = makeAXObservation(pid: 4242, requestKey: axReqKey, generation: genAfterNotification, createdAt: 1003)
    cuaAssert(axDecision(axObservation2, testObserverBox, axReqKey, now: 1004) == nil, "cache hit after reread")
    let staleGenerationObservation = makeAXObservation(pid: 4242, requestKey: axReqKey, generation: genAfterNotification - 1, createdAt: 1003)
    cuaAssert(axDecision(staleGenerationObservation, testObserverBox, axReqKey, now: 1004) == "event_generation_changed", "generation mismatch rebuilds")
    let readGeneration = testObserverBox.beginRead()
    cuaAssert(deliverAXObserverNotification(sessionKey: "selftest-ax", pid: 4242, notification: "AXTitleChanged"), "simulated notification during read")
    let duringReadObservation = makeAXObservation(pid: 4242, requestKey: axReqKey, generation: readGeneration, createdAt: 1005)
    cuaAssert(testObserverBox.isDirty && testObserverBox.generationValue != readGeneration, "event during read leaves box dirty")
    cuaAssert(axDecision(duringReadObservation, testObserverBox, axReqKey, now: 1006) == "observer_dirty", "read whose event arrived during build is not reused")
    _ = testObserverBox.beginRead()
    cuaAssert(deliverAXObserverNotification(sessionKey: "selftest-ax", pid: 4242, notification: "AXApplicationDeactivated"), "focus-loss notification delivered")
    cuaAssert(testObserverBox.eventSnapshot().focusLost && axDecision(axObservation2, testObserverBox, axReqKey, now: 2000) == "focus_lost", "focus loss forces rebuild")
    _ = testObserverBox.beginRead()
    testObserverBox.noteEventLost()
    cuaAssert(testObserverBox.eventSnapshot().eventLost && axDecision(axObservation2, testObserverBox, axReqKey, now: 2000) == "event_lost", "event loss forces rebuild")
    let unhealthyBox = AXObserverBox(sessionKey: "selftest-unhealthy", pid: 4242)
    unhealthyBox.markUnhealthy()
    cuaAssert(axDecision(makeAXObservation(pid: 4242, requestKey: axReqKey, generation: 0, createdAt: 1000), unhealthyBox, axReqKey) == "observer_unhealthy", "unhealthy observer forces rebuild")
    cuaAssert(axDecision(nil, testObserverBox, axReqKey) == "no_snapshot", "no snapshot forces rebuild")
    let liveObserver = ensureAXObserver(sessionKey: "selftest-live", pid: getpid())
    cuaAssert(liveObserver.pid == getpid() && liveObserver.eventSnapshot().attemptedNotifications >= 0, "ensureAXObserver returns a box without requiring desktop permission")

    // ── Adaptive directed-click tail wait ──
    let clickTiming = DirectedClickTiming.standard
    cuaAssert(clickTiming.moveDelayMs == 15 && clickTiming.downDelayMs == 20 && clickTiming.betweenClicksMs == 70, "gesture spacing constants retained")
    cuaAssert(clickTiming.tailCapMs == 70 && clickTiming.tailPollMs > 0 && clickTiming.tailPollMs <= 10, "adaptive tail cap/poll bounded")
    func fakeTail(_ behavior: @escaping (Double) -> (Bool, Bool), maxWaitMs: Double? = nil) -> (waitedMs: Double, reason: String, probes: Int) {
        var clock = 0.0
        var probes = 0
        let result = adaptiveTailWait(capMs: 70, pollMs: 5, maxWaitMs: maxWaitMs, now: { clock }, sleep: { clock += $0 }, probe: { probes += 1; return behavior(clock) })
        return (result.waitedMs, result.reason, probes)
    }
    let immediateNotification = fakeTail({ _ in (true, false) })
    cuaAssert(immediateNotification.waitedMs == 0 && immediateNotification.reason == "ax_notification", "AX notification ends tail immediately: \(immediateNotification)")
    let delayedChange = fakeTail({ clock in (false, clock >= 10) })
    cuaAssert(delayedChange.reason == "ax_change" && delayedChange.waitedMs >= 10 && delayedChange.waitedMs < 70, "verifiable AX change ends tail early: \(delayedChange)")
    let noSignal = fakeTail({ _ in (false, false) })
    cuaAssert(noSignal.reason == "cap" && noSignal.waitedMs >= 70 && noSignal.waitedMs <= 75, "no signal waits full cap: \(noSignal)")
    let lateNotification = fakeTail({ clock in (clock >= 25, false) })
    cuaAssert(lateNotification.reason == "ax_notification" && lateNotification.waitedMs >= 25 && lateNotification.waitedMs < 40, "late notification ends tail early: \(lateNotification)")
    let deadlineLimitedTail = fakeTail({ _ in (false, false) }, maxWaitMs: 25)
    cuaAssert(deadlineLimitedTail.reason == "deadline" && deadlineLimitedTail.waitedMs >= 25 && deadlineLimitedTail.waitedMs <= 30, "tail respects request deadline: \(deadlineLimitedTail)")
    let zeroTail = fakeTail({ _ in (false, false) }, maxWaitMs: 0)
    cuaAssert(zeroTail.waitedMs == 0 && zeroTail.reason == "deadline", "expired deadline skips tail: \(zeroTail)")
    let currentApp = NSRunningApplication.current
    let wrapperTail = waitDirectedClickTail(app: currentApp, observerBox: nil, baselineGeneration: 0, baselineFingerprint: nil)
    cuaAssert(wrapperTail.reason == "cap" && wrapperTail.waitedMs >= 65 && wrapperTail.waitedMs <= 120, "tail wrapper waits capped when no verifiable signal: \(wrapperTail)")

    // ── Accelerate/vImage scaling: both paths, dimensions, JPEG compatibility ──
    let vImageSource = patternImage(width: 1920, height: 1080, seed: 21)
    guard let vImageScaled = scaleImageVImage(vImageSource, maxEdge: 640, allowUpscale: false) else {
        cuaAssert(false, "scaleImageVImage returned nil on macOS")
        exit(1)
    }
    guard let coreGraphicsScaled = scaleImageCoreGraphics(vImageSource, maxEdge: 640, allowUpscale: false) else {
        cuaAssert(false, "scaleImageCoreGraphics returned nil")
        exit(1)
    }
    cuaAssert(vImageScaled.width == 640 && vImageScaled.height == 360, "vImage scale dimensions got \(vImageScaled.width)x\(vImageScaled.height)")
    cuaAssert(coreGraphicsScaled.width == 640 && coreGraphicsScaled.height == 360, "CoreGraphics scale dimensions got \(coreGraphicsScaled.width)x\(coreGraphicsScaled.height)")
    let vImageJpeg = try encodeJpeg(vImageScaled)
    let coreGraphicsJpeg = try encodeJpeg(coreGraphicsScaled)
    cuaAssert(vImageJpeg.count > 1000 && coreGraphicsJpeg.count > 1000, "both scaling paths encode JPEG")
    cuaAssert(vImageJpeg.prefix(2) == Data([0xFF, 0xD8]) && coreGraphicsJpeg.prefix(2) == Data([0xFF, 0xD8]), "both JPEGs carry SOI marker")
    if let decodedV = NSBitmapImageRep(data: vImageJpeg)?.cgImage, let decodedCG = NSBitmapImageRep(data: coreGraphicsJpeg)?.cgImage {
        cuaAssert(decodedV.width == 640 && decodedV.height == 360, "vImage JPEG decodes to same dimensions")
        cuaAssert(decodedCG.width == 640 && decodedCG.height == 360, "CoreGraphics JPEG decodes to same dimensions")
        func averageRGB(_ image: CGImage) -> (Double, Double, Double)? {
            var bytes = [UInt8](repeating: 0, count: 16 * 16 * 4)
            let drawn = bytes.withUnsafeMutableBytes { raw -> Bool in
                guard let ctx = CGContext(data: raw.baseAddress, width: 16, height: 16, bitsPerComponent: 8, bytesPerRow: 16 * 4, space: CGColorSpaceCreateDeviceRGB(), bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue) else { return false }
                ctx.draw(image, in: CGRect(x: 0, y: 0, width: 16, height: 16))
                return true
            }
            guard drawn else { return nil }
            var r = 0.0, g = 0.0, b = 0.0
            for i in stride(from: 0, to: bytes.count, by: 4) { r += Double(bytes[i]); g += Double(bytes[i + 1]); b += Double(bytes[i + 2]) }
            let count = Double(bytes.count / 4)
            return (r / count, g / count, b / count)
        }
        if let avgV = averageRGB(decodedV), let avgCG = averageRGB(decodedCG) {
            cuaAssert(abs(avgV.0 - avgCG.0) < 20 && abs(avgV.1 - avgCG.1) < 20 && abs(avgV.2 - avgCG.2) < 20, "vImage and CoreGraphics outputs are visually compatible: \(avgV) vs \(avgCG)")
        } else {
            cuaAssert(false, "could not average scaled images")
        }
        if let sampleV = sampleRGB(decodedV, x: 320, y: 180), let sampleCG = sampleRGB(decodedCG, x: 320, y: 180) {
            cuaAssert(abs(sampleV.0 - sampleCG.0) <= 40 && abs(sampleV.1 - sampleCG.1) <= 40 && abs(sampleV.2 - sampleCG.2) <= 40, "vImage and CoreGraphics pixel sample compatible: \(sampleV) vs \(sampleCG)")
        }
    } else {
        cuaAssert(false, "could not decode JPEG output from scaling paths")
    }
    let vImageCountBefore = vImageScaleCount
    let cgCountBefore = coreGraphicsScaleCount
    useVImageImageScale = true
    forceCoreGraphicsImageScale = false
    let wrapperVImage = scaleImage(vImageSource, maxEdge: 320, allowUpscale: false)
    cuaAssert(wrapperVImage?.width == 320 && wrapperVImage?.height == 180 && vImageScaleCount == vImageCountBefore + 1 && lastImageScaleBackend == "vimage", "opt-in FUTURE_CUA_IMAGE_SCALE=vimage path uses vImage")
    forceCoreGraphicsImageScale = true
    let wrapperCG = scaleImage(vImageSource, maxEdge: 320, allowUpscale: false)
    cuaAssert(wrapperCG?.width == 320 && wrapperCG?.height == 180 && coreGraphicsScaleCount == cgCountBefore + 1 && lastImageScaleBackend == "coregraphics", "force fallback uses CoreGraphics path")
    if let wrapperCG {
        let fallbackJpeg = try encodeJpeg(wrapperCG)
        cuaAssert(NSBitmapImageRep(data: fallbackJpeg)?.cgImage?.width == 320, "fallback JPEG decodable")
    }
    forceCoreGraphicsImageScale = false
    useVImageImageScale = false
    let wrapperDefault = scaleImage(vImageSource, maxEdge: 320, allowUpscale: false)
    cuaAssert(wrapperDefault?.width == 320 && wrapperDefault?.height == 180 && lastImageScaleBackend == "coregraphics", "default scaling uses the measured-faster CoreGraphics path")
    guard let oddDims = scaledImageDimensions(width: 101, height: 51, maxEdge: 100, allowUpscale: false) else {
        cuaAssert(false, "scaledImageDimensions returned nil")
        exit(1)
    }
    cuaAssert(oddDims.width == 100 && oddDims.height == 50, "scaled dimensions round like the old path: \(oddDims)")
    cuaAssert(scaledImageDimensions(width: 0, height: 10, maxEdge: 100, allowUpscale: false) == nil, "zero dimension returns nil")
    // Optional timing evidence: same source, scale only, not a claim about end-to-end speed.
    let benchSource = patternImage(width: 1920, height: 1080, seed: 22)
    for _ in 0..<2 { _ = scaleImageVImage(benchSource, maxEdge: 1280, allowUpscale: false); _ = scaleImageCoreGraphics(benchSource, maxEdge: 1280, allowUpscale: false) }
    var vTimes: [Double] = []
    var cgTimes: [Double] = []
    for _ in 0..<5 {
        let t0 = ProcessInfo.processInfo.systemUptime
        _ = scaleImageVImage(benchSource, maxEdge: 1280, allowUpscale: false)
        vTimes.append((ProcessInfo.processInfo.systemUptime - t0) * 1000.0)
        let t1 = ProcessInfo.processInfo.systemUptime
        _ = scaleImageCoreGraphics(benchSource, maxEdge: 1280, allowUpscale: false)
        cgTimes.append((ProcessInfo.processInfo.systemUptime - t1) * 1000.0)
    }
    let vMedian = vTimes.sorted()[vTimes.count / 2]
    let cgMedian = cgTimes.sorted()[cgTimes.count / 2]
    print(String(format: "SELFTEST TIMING: scale_vimage_median_ms=%.2f scale_coregraphics_median_ms=%.2f", vMedian, cgMedian))

    // ── Retina / multi-screen / occlusion and stream boundary checks ──
    let multiImg = patternImage(width: 1920, height: 1080, seed: 31)
    let multiFrame = ScreenFrame(imageWidth: 1920, imageHeight: 1080, screenBounds: CGRect(x: -960, y: 0, width: 960, height: 540))
    installScreenshotBase(image: multiImg, frame: multiFrame, app: nil, windowId: nil, windowTitle: "External 2x")
    let multiPoint = try pointForLatestFrame(["x": 100, "y": 50])
    cuaAssert(abs(multiPoint.x - (-910)) < 0.001 && abs(multiPoint.y - 25) < 0.001, "negative-origin Retina point mapping got \(multiPoint), expected (-910,25)")
    let multiZoom = try captureZoomJpeg(base: multiFrame, x: 200, y: 100, w: 400, h: 200, maxEdge: 800)
    let expectedMultiBounds = CGRect(x: -860, y: 50, width: 200, height: 100)
    cuaAssert(multiZoom.3.screenBounds == expectedMultiBounds, "negative-origin Retina zoom bounds got \(multiZoom.3.screenBounds), expected \(expectedMultiBounds)")
    cuaAssert(multiZoom.0 == (try zoomExpectedJPEG(base: multiImg, rect: CGRect(x: 200, y: 100, width: 400, height: 200), maxEdge: 800)), "negative-origin Retina zoom crops base pixels")
    // Occluded window: two consecutive zooms both address the stored window base.
    installScreenshotBase(image: winImg, frame: winFrame, app: nil, windowId: "42", windowTitle: "文档 中文")
    let occludedZoom1 = try captureZoomJpeg(base: winFrame, x: 0, y: 0, w: 300, h: 200, maxEdge: 600)
    let occludedZoom2 = try captureZoomJpeg(base: winFrame, x: 600, y: 400, w: 300, h: 200, maxEdge: 600)
    cuaAssert(occludedZoom1.3.screenBounds == CGRect(x: 200, y: 150, width: 150, height: 100), "occluded window zoom 1 bounds got \(occludedZoom1.3.screenBounds)")
    cuaAssert(occludedZoom2.3.screenBounds == CGRect(x: 500, y: 350, width: 150, height: 100), "occluded window zoom 2 bounds got \(occludedZoom2.3.screenBounds)")
    cuaAssert(occludedZoom2.0 == (try zoomExpectedJPEG(base: winImg, rect: CGRect(x: 600, y: 400, width: 300, height: 200), maxEdge: 600)), "occluded window second zoom still crops window base")
    let hostExact = CMTime(seconds: 500.0, preferredTimescale: 1_000_000)
    let boundaryPts = CMTime(seconds: 495.0, preferredTimescale: 1_000_000)
    let beyondPts = CMTime(seconds: 494.9, preferredTimescale: 1_000_000)
    cuaAssert(CMTimeCompare(normalizedFrameTimestamp(presentation: boundaryPts, hostNow: hostExact), boundaryPts) == 0, "PTS at 5s delta boundary preserved")
    cuaAssert(CMTimeCompare(normalizedFrameTimestamp(presentation: beyondPts, hostNow: hostExact), hostExact) == 0, "PTS beyond 5s delta replaced by host time")
    var boundaryTracker = StreamIdleTracker(idleInterval: 1.5)
    let boundaryGen = boundaryTracker.touch(now: 100.0)
    cuaAssert(!boundaryTracker.shouldStop(generation: boundaryGen, now: 101.499, activeRequests: 0), "idle stop not before boundary")
    cuaAssert(boundaryTracker.shouldStop(generation: boundaryGen, now: 101.5, activeRequests: 0), "idle stop at exact boundary")
    cuaAssert(!boundaryTracker.shouldStop(generation: boundaryGen, now: 102.0, activeRequests: 1), "active request blocks idle stop even after boundary")
    cuaAssert(abs(boundedTimeout(1.5, deadlineEpoch: 100.4, now: 100.0) - 0.4) < 0.0001, "deadline bounds wait timeout")
    cuaAssert(boundedTimeout(1.5, deadlineEpoch: 99.0, now: 100.0) == 0, "expired deadline yields zero wait budget")
    cuaAssert(boundedTimeout(1.5, deadlineEpoch: nil, now: 100.0) == 1.5, "default timeout unchanged without deadline")
    if #available(macOS 14.0, *) {
        cuaAssert(FullScreenStreamCapture.startTimeout == 1.5 && FullScreenStreamCapture.freshFrameTimeout == 0.45, "stream start/fresh bounds retained")
    }

    // ── Permission drag panel: placement, copy, feature advertisement ──
    let visible = CGRect(x: 0, y: 90, width: 1920, height: 930)
    let panelFrame = permissionDragPanelFrame(visibleFrame: visible, size: permissionDragPanelSize)
    cuaAssert(panelFrame.width == permissionDragPanelSize.width && panelFrame.height == permissionDragPanelSize.height, "drag panel keeps its preferred size on a large screen: \(panelFrame)")
    cuaAssert(panelFrame.maxX == visible.maxX - permissionDragPanelMargin && panelFrame.maxY == visible.maxY - permissionDragPanelMargin, "drag panel hugs the top-right corner so it never covers the permission list: \(panelFrame)")
    let tinyFrame = permissionDragPanelFrame(visibleFrame: CGRect(x: 0, y: 0, width: 300, height: 200), size: permissionDragPanelSize)
    cuaAssert(tinyFrame.width <= 300 - permissionDragPanelMargin * 2 && tinyFrame.minX >= permissionDragPanelMargin && tinyFrame.minY >= permissionDragPanelMargin, "drag panel stays inside a tiny screen: \(tinyFrame)")
    let zhStrings = permissionDragStrings(language: "zh-Hans-CN")
    let enStrings = permissionDragStrings(language: "en-US")
    cuaAssert(zhStrings.title.contains("拖") && zhStrings.hint.contains("FutureOS Computer Use"), "Chinese drag copy names the action and the app: \(zhStrings)")
    cuaAssert(enStrings.title.contains("Drag") && enStrings.hint.contains("FutureOS Computer Use"), "English drag copy names the action and the app: \(enStrings)")
    let statusFeature = statusPayload()
    cuaAssert((statusFeature["features"] as? [String])?.contains("permission-drag") == true, "status advertises permission-drag so clients show the hint only against a helper that floats the panel: \(String(describing: statusFeature["features"]))")

    print("SELFTEST PASS: zoom base, consecutive zooms, click mapping, window-scoped zoom, response fields, multibyte JSON, stream latest-frame buffer, freshness barrier, idle stop, pixel-buffer conversion, P2 frame/tree guards, receipts, persist/path, protocol metadata/echo, session isolation, deadline, image handles, screenshot byte pruning, AXObserver cache/invalidation, adaptive click tail, vImage/CoreGraphics scaling, Retina/multi-screen/occlusion, stream boundaries, permission drag panel")
} catch {
    FileHandle.standardError.write(Data("SELFTEST ERROR: \(error)\n".utf8))
    exit(1)
}
SWIFT
} > "$D/main.swift"

xcrun swiftc -O -swift-version 5 -D CUA_SELF_TEST "$D/main.swift" \
  -framework Foundation -framework AppKit -framework ApplicationServices \
  -framework CoreGraphics -framework Carbon -framework ScreenCaptureKit \
  -framework Accelerate \
  -o "$D/selftest"
"$D/selftest"
