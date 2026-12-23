// Clicks the app's own "Restart Webview" menu item (macOS) on a specific PID.
// Used by the webview-reset experiment to invoke the real Tauri native
// `window.reload()` after replacing the WebContent process, without touching
// any other running FutureOS instance.
import AppKit
import ApplicationServices
import Foundation

func attribute(_ element: AXUIElement, _ name: String) -> AnyObject? {
  var value: AnyObject?
  return AXUIElementCopyAttributeValue(element, name as CFString, &value) == .success ? value : nil
}

func title(_ element: AXUIElement) -> String {
  let t = attribute(element, kAXTitleAttribute) as? String ?? ""
  let d = attribute(element, kAXDescriptionAttribute) as? String ?? ""
  return t.isEmpty ? d : t
}

func find(_ element: AXUIElement, _ depth: Int, _ limit: Int, _ target: String) -> AXUIElement? {
  let role = attribute(element, kAXRoleAttribute) as? String ?? ""
  if role == "AXMenuItem", title(element) == target { return element }
  if depth >= limit { return nil }
  guard let children = attribute(element, kAXChildrenAttribute) as? [AXUIElement] else { return nil }
  for child in children {
    if let found = find(child, depth + 1, limit, target) { return found }
  }
  return nil
}

let args = CommandLine.arguments
guard args.count >= 3, let pid = pid_t(args[2]) else {
  fputs("usage: restart_webview <pid> [menu-title]\n", stderr)
  exit(64)
}
let target = args.count >= 4 ? args[3] : "Restart Webview"
let app = AXUIElementCreateApplication(pid)
_ = AXUIElementSetAttributeValue(app, "AXEnhancedUserInterface" as CFString, kCFBooleanTrue)
if let running = NSRunningApplication(processIdentifier: pid) {
  _ = running.activate(options: [.activateAllWindows, .activateIgnoringOtherApps])
}
usleep(250_000)
guard let item = find(app, 0, 10, target) else {
  let out: [String: Any] = ["ok": false, "error": "menu item not found", "title": target, "pid": Int(pid)]
  print(String(data: try! JSONSerialization.data(withJSONObject: out), encoding: .utf8)!)
  exit(2)
}
let error = AXUIElementPerformAction(item, kAXPressAction as CFString)
let out: [String: Any] = ["ok": error == .success, "error": error.rawValue, "title": target, "pid": Int(pid)]
print(String(data: try! JSONSerialization.data(withJSONObject: out), encoding: .utf8)!)
exit(error == .success ? 0 : 3)
