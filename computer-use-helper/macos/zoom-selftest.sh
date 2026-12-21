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

    print("SELFTEST PASS: zoom base, consecutive zooms, click mapping, window-scoped zoom, response fields, multibyte JSON, stream latest-frame buffer, freshness barrier, idle stop, pixel-buffer conversion, P2 frame/tree guards, receipts, persist/path")
} catch {
    FileHandle.standardError.write(Data("SELFTEST ERROR: \(error)\n".utf8))
    exit(1)
}
SWIFT
} > "$D/main.swift"

xcrun swiftc -O -swift-version 5 -D CUA_SELF_TEST "$D/main.swift" \
  -framework Foundation -framework AppKit -framework ApplicationServices \
  -framework CoreGraphics -framework Carbon -framework ScreenCaptureKit \
  -o "$D/selftest"
"$D/selftest"
