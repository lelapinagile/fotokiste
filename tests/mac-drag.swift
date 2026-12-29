// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

import AppKit

// A window that accepts files, and a robot mouse that drags a photo into it.
class Target: NSView {
  override func draggingEntered(_ s: NSDraggingInfo) -> NSDragOperation { print("entered"); return .copy }
  override func performDragOperation(_ s: NSDraggingInfo) -> Bool {
    let urls = s.draggingPasteboard.readObjects(forClasses: [NSURL.self]) as? [URL] ?? []
    print("dropped:", urls.map(\.path))
    exit(urls.first?.path.contains("tests/photos/IMG_") == true ? 0 : 2)
  }
}
let pid = Int32(CommandLine.arguments[1])!
let app = NSApplication.shared
app.setActivationPolicy(.accessory)
let list = CGWindowListCopyWindowInfo([.optionOnScreenOnly], kCGNullWindowID) as! [[String: Any]]
guard let w = list.first(where: { ($0["kCGWindowOwnerPID"] as? Int32) == pid && ($0["kCGWindowLayer"] as? Int) == 0 }),
  let r = CGRect(dictionaryRepresentation: w["kCGWindowBounds"] as! CFDictionary)
else { print("no window"); exit(3) }
print("window", r, "mouse allowed:", CGPreflightPostEventAccess())
let screen = NSScreen.main!.frame
let target = NSWindow(contentRect: NSRect(x: r.midX + 60, y: screen.height - r.midY - 100, width: 260, height: 200),
  styleMask: [.titled], backing: .buffered, defer: false)
target.level = .floating
let v = Target(frame: .zero)
v.registerForDraggedTypes([.fileURL])
target.contentView = v
target.orderFrontRegardless()
let from = CGPoint(x: r.minX + 330, y: r.minY + 190)
let to = CGPoint(x: r.midX + 180, y: r.midY + 10)
func post(_ t: CGEventType, _ p: CGPoint) {
  CGEvent(mouseEventSource: nil, mouseType: t, mouseCursorPosition: p, mouseButton: .left)!.post(tap: .cghidEventTap)
}
Thread.detachNewThread {
  NSRunningApplication(processIdentifier: pid)?.activate()
  sleep(1)
  post(.mouseMoved, from); usleep(400_000)
  post(.leftMouseDown, from); usleep(200_000)
  for i in 1...50 {
    let f = Double(i) / 50
    post(.leftMouseDragged, CGPoint(x: from.x + (to.x - from.x) * f, y: from.y + (to.y - from.y) * f))
    usleep(30_000)
  }
  usleep(500_000)
  let t = Process(); t.executableURL = URL(fileURLWithPath: "/usr/sbin/screencapture")
  t.arguments = ["-x", "shots/dragging.png"]; try? t.run(); t.waitUntilExit()
  post(.leftMouseUp, to)
  sleep(4)
  print("nothing received"); exit(1)
}
app.run()
