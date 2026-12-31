// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

import AppKit

// Counts pixels in the blue of the Fotokiste icon at the bottom of a
// screenshot, where the Dock is.
let image = NSBitmapImageRep(data: try! Data(contentsOf: URL(fileURLWithPath: CommandLine.arguments[1])))!
let (w, h) = (image.pixelsWide, image.pixelsHigh)
var blue = 0
for y in (h * 9 / 10)..<h {
  for x in 0..<w {
    guard let c = image.colorAt(x: x, y: y)?.usingColorSpace(.sRGB) else { continue }
    let near = { (a: CGFloat, b: CGFloat) in abs(a * 255 - b) < 14 }
    if near(c.redComponent, 47), near(c.greenComponent, 125), near(c.blueComponent, 225) { blue += 1 }
  }
}
print("dock: \(blue) pixels in the icon's blue, screenshot \(w)x\(h)")
