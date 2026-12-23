// Wakes a sleeping/locked display by posting a single space key tap through the
// HID event tap (same gesture that unlocked the display before the experiment).
// Compiled by measure_webview_native.py into a temporary work directory.
import CoreGraphics
import Foundation

let source = CGEventSource(stateID: .hidSystemState)
let down = CGEvent(keyboardEventSource: source, virtualKey: 49, keyDown: true)!
let up = CGEvent(keyboardEventSource: source, virtualKey: 49, keyDown: false)!
down.post(tap: .cghidEventTap)
usleep(80_000)
up.post(tap: .cghidEventTap)
