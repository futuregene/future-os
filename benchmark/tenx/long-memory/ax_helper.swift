// Small macOS accessibility/WindowServer helper for the long-session memory measurement.
// Compiled by measure_long_memory.py into a temporary directory and deleted with it.
import AppKit
import ApplicationServices
import CoreGraphics
import Foundation

func attribute(_ element: AXUIElement, _ name: String) -> AnyObject? {
  var value: AnyObject?
  return AXUIElementCopyAttributeValue(element, name as CFString, &value) == .success ? value : nil
}

func text(_ element: AXUIElement) -> String {
  let title = attribute(element, kAXTitleAttribute) as? String ?? ""
  let desc = attribute(element, kAXDescriptionAttribute) as? String ?? ""
  let value = attribute(element, kAXValueAttribute) as? String ?? ""
  return [title, desc, value].filter { !$0.isEmpty }.joined(separator: " ")
}

func walk(_ element: AXUIElement, _ depth: Int, _ limit: Int, _ visit: (AXUIElement, String) -> Bool) -> Bool {
  let role = attribute(element, kAXRoleAttribute) as? String ?? ""
  if visit(element, role) { return true }
  if depth >= limit { return false }
  guard let children = attribute(element, kAXChildrenAttribute) as? [AXUIElement] else { return false }
  for child in children {
    if walk(child, depth + 1, limit, visit) { return true }
  }
  return false
}

func application(_ pid: pid_t) -> AXUIElement {
  let app = AXUIElementCreateApplication(pid)
  // WebKit only exposes its accessibility tree when the enhanced interface is
  // requested (the return value is -25208 when it is already enabled).
  _ = AXUIElementSetAttributeValue(app, "AXEnhancedUserInterface" as CFString, kCFBooleanTrue)
  return app
}

func findButton(_ pid: pid_t, _ needle: String) -> AXUIElement? {
  var found: AXUIElement?
  _ = walk(application(pid), 0, 14) { element, role in
    guard role == "AXButton" else { return false }
    let label = text(element)
    if label == needle || label.contains(needle) {
      found = element
      return true
    }
    return false
  }
  return found
}

func hasText(_ pid: pid_t, _ needle: String) -> Bool {
  return walk(application(pid), 0, 14) { element, _ in
    return text(element).contains(needle)
  }
}

func windowBounds(_ pid: pid_t) -> CGRect? {
  let options: CGWindowListOption = [.optionOnScreenOnly, .excludeDesktopElements]
  guard let list = CGWindowListCopyWindowInfo(options, kCGNullWindowID) as? [[String: Any]] else { return nil }
  var best: CGRect?
  for entry in list {
    guard let owner = entry[kCGWindowOwnerPID as String] as? Int, owner == Int(pid) else { continue }
    guard let bounds = entry[kCGWindowBounds as String] as? [String: Any] else { continue }
    let rect = CGRect(
      x: (bounds["X"] as? Double) ?? 0,
      y: (bounds["Y"] as? Double) ?? 0,
      width: (bounds["Width"] as? Double) ?? 0,
      height: (bounds["Height"] as? Double) ?? 0
    )
    if rect.width < 100 || rect.height < 100 { continue }
    if best == nil || rect.width * rect.height > best!.width * best!.height { best = rect }
  }
  return best
}

func activate(_ pid: pid_t) -> (Bool, Int32) {
  let app = application(pid)
  // AXFrontmost also works while the session is parked/display is asleep, where
  // NSRunningApplication.activate alone leaves another process frontmost.
  _ = AXUIElementSetAttributeValue(app, kAXFrontmostAttribute as CFString, kCFBooleanTrue)
  if let windows = attribute(app, kAXWindowsAttribute as String) as? [AXUIElement], let window = windows.first {
    _ = AXUIElementSetAttributeValue(window, kAXMainAttribute as CFString, kCFBooleanTrue)
    _ = AXUIElementSetAttributeValue(window, kAXFocusedAttribute as CFString, kCFBooleanTrue)
    _ = AXUIElementPerformAction(window, kAXRaiseAction as CFString)
  }
  if let running = NSRunningApplication(processIdentifier: pid) {
    _ = running.activate(options: [.activateAllWindows, .activateIgnoringOtherApps])
  }
  usleep(350_000)
  let front = NSWorkspace.shared.frontmostApplication?.processIdentifier ?? 0
  let active = NSRunningApplication(processIdentifier: pid)?.isActive ?? false
  return (active, front)
}

let args = CommandLine.arguments
guard args.count >= 3, let pid = pid_t(args[2]) else {
  FileHandle.standardError.write(Data("usage: ax_helper <press|has-text|activate|window|wheel|dump> <pid> ...\n".utf8))
  exit(64)
}
let command = args[1]

switch command {
case "press":
  guard args.count >= 4 else { exit(64) }
  guard let button = findButton(pid, args[3]) else {
    fputs("not found: \(args[3])\n", stderr)
    exit(2)
  }
  let error = AXUIElementPerformAction(button, kAXPressAction as CFString)
  print("pressed: \(args[3]) error=\(error.rawValue)")
  exit(error == .success ? 0 : 3)
case "has-text":
  guard args.count >= 4 else { exit(64) }
  let found = hasText(pid, args[3])
  print(found ? "yes" : "no")
  exit(found ? 0 : 1)
case "activate":
  let (active, front) = activate(pid)
  print("{\"active\":\(active),\"frontmost\":\(front)}")
  exit(0)
case "window":
  guard let bounds = windowBounds(pid) else {
    fputs("no onscreen window\n", stderr)
    exit(2)
  }
  print("{\"x\":\(bounds.origin.x),\"y\":\(bounds.origin.y),\"w\":\(bounds.width),\"h\":\(bounds.height)}")
  exit(0)
case "wheel":
  guard args.count >= 5, let count = Int(args[3]), let delta = Int32(args[4]) else { exit(64) }
  var (active, front) = activate(pid)
  if front != pid {
    (active, front) = activate(pid)
  }
  guard front == pid, let bounds = windowBounds(pid) else {
    print("{\"active\":\(active),\"frontmost\":\(front)}")
    exit(3)
  }
  let point = CGPoint(x: bounds.origin.x + bounds.width * 0.62, y: bounds.origin.y + bounds.height * 0.5)
  let move = CGEvent(mouseEventSource: nil, mouseType: .mouseMoved, mouseCursorPosition: point, mouseButton: .left)!
  move.post(tap: .cghidEventTap)
  usleep(120_000)
  for _ in 0..<count {
    let event = CGEvent(scrollWheelEvent2Source: nil, units: .pixel, wheelCount: 1, wheel1: delta, wheel2: 0, wheel3: 0)!
    event.location = point
    event.post(tap: .cghidEventTap)
    usleep(30_000)
  }
  let after = NSWorkspace.shared.frontmostApplication?.processIdentifier ?? 0
  print("{\"active\":\(active),\"frontmost\":\(after),\"x\":\(point.x),\"y\":\(point.y),\"count\":\(count),\"delta\":\(delta)}")
  exit(after == pid ? 0 : 3)
case "dump":
  _ = walk(application(pid), 0, 12) { element, role in
    let boundsTitle = text(element)
    let focused = attribute(element, kAXFocusedAttribute) as? Bool ?? false
    if ["AXButton", "AXStaticText", "AXHeading", "AXTextArea", "AXScrollArea", "AXWebArea"].contains(role) {
      print("\(role) focused=\(focused) \(boundsTitle.prefix(120))")
    }
    return false
  }
default:
  exit(64)
}
