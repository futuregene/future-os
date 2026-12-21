// Reports macOS display/lock/frontmost state for the native-wheel experiment.
// Compiled by measure_webview_native.py into a temporary work directory.
import CoreGraphics
import Foundation
import AppKit

let display = CGMainDisplayID()
var sessionLocked: Any = NSNull()
var onConsole: Any = NSNull()
if let session = CGSessionCopyCurrentDictionary() as? [String: Any] {
  if let locked = session["CGSSessionScreenIsLocked"] { sessionLocked = locked }
  if let console = session["kCGSSessionOnConsoleKey"] { onConsole = console }
}
let front = NSWorkspace.shared.frontmostApplication
let list = CGWindowListCopyWindowInfo([.optionOnScreenOnly, .excludeDesktopElements], kCGNullWindowID) as? [[String: Any]] ?? []
var windows: [[String: Any]] = []
for entry in list.prefix(12) {
  let owner = entry[kCGWindowOwnerName as String] as? String ?? ""
  let pid = entry[kCGWindowOwnerPID as String] as? Int ?? 0
  let layer = entry[kCGWindowLayer as String] as? Int ?? 0
  let bounds = entry[kCGWindowBounds as String] as? [String: Any] ?? [:]
  windows.append([
    "owner": owner,
    "pid": pid,
    "layer": layer,
    "width": bounds["Width"] ?? 0,
    "height": bounds["Height"] ?? 0,
  ])
}
let out: [String: Any] = [
  "epoch": Date().timeIntervalSince1970,
  "displayAsleep": CGDisplayIsAsleep(display),
  "displayActive": CGDisplayIsActive(display),
  "displayOnline": CGDisplayIsOnline(display),
  "sessionLocked": sessionLocked,
  "onConsole": onConsole,
  "frontmostName": front?.localizedName ?? "",
  "frontmostPid": front?.processIdentifier ?? 0,
  "onscreenWindowCount": list.count,
  "windows": windows,
]
let data = try! JSONSerialization.data(withJSONObject: out, options: [.sortedKeys])
print(String(data: data, encoding: .utf8)!)
