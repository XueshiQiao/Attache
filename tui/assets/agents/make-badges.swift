import AppKit
// badge <out.png> <svg|png> <chip hex|none> <tint hex|none> <glyph fraction>
let a = CommandLine.arguments
func colour(_ hex: String) -> NSColor {
    var v: UInt64 = 0; Scanner(string: hex).scanHexInt64(&v)
    return NSColor(srgbRed: CGFloat((v >> 16) & 255) / 255, green: CGFloat((v >> 8) & 255) / 255, blue: CGFloat(v & 255) / 255, alpha: 1)
}
guard let src = NSImage(contentsOfFile: a[2]) else { print("cannot read \(a[2])"); exit(1) }
let size = 128
let rep = NSBitmapImageRep(bitmapDataPlanes: nil, pixelsWide: size, pixelsHigh: size, bitsPerSample: 8, samplesPerPixel: 4, hasAlpha: true, isPlanar: false, colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0)!
NSGraphicsContext.saveGraphicsState()
NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep: rep)
let full = NSRect(x: 0, y: 0, width: size, height: size)
if a[3] != "none" {
    colour(a[3]).setFill()
    let chip = NSBezierPath(roundedRect: full.insetBy(dx: 5, dy: 5), xRadius: 28, yRadius: 28)
    chip.fill()
    // A light chip gets a faint edge, so it keeps its shape on a light ground.
    if a[3].uppercased() == "FFFFFF" {
        NSColor(white: 0, alpha: 0.16).setStroke()
        chip.lineWidth = 4
        chip.stroke()
    }
}
let f = CGFloat(Double(a[5])!)
let g = CGFloat(size) * f
let glyphRect = NSRect(x: (CGFloat(size) - g) / 2, y: (CGFloat(size) - g) / 2, width: g, height: g)
if a[4] != "none" {
    // Tint: draw the glyph into its own image, then fill with the colour through it.
    let tinted = NSImage(size: glyphRect.size)
    tinted.lockFocus()
    src.draw(in: NSRect(origin: .zero, size: glyphRect.size))
    colour(a[4]).set()
    NSRect(origin: .zero, size: glyphRect.size).fill(using: .sourceAtop)
    tinted.unlockFocus()
    tinted.draw(in: glyphRect)
} else {
    src.draw(in: glyphRect)
}
NSGraphicsContext.restoreGraphicsState()
try! rep.representation(using: .png, properties: [:])!.write(to: URL(fileURLWithPath: a[1]))
