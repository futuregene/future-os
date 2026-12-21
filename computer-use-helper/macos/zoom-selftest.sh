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

    print("SELFTEST PASS: zoom base, consecutive zooms, click mapping, window-scoped zoom, response fields, multibyte JSON")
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
