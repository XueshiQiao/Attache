import AppKit
// make-marks <out.png> <svg> <colour source png|#hex> <glyph fraction in source>
// Draws a one-colour SVG mark with no chip behind it. The colour is either a
// hex or taken from a badge PNG (the chip's own drawing of the mark), each
// pixel of the mark coloured from the nearest pixel of the badge's mark.
let a = CommandLine.arguments
let size = 256
guard let svg = NSImage(contentsOfFile: a[2]) else { print("cannot read \(a[2])"); exit(1) }
func rep() -> NSBitmapImageRep {
    NSBitmapImageRep(bitmapDataPlanes: nil, pixelsWide: size, pixelsHigh: size, bitsPerSample: 8, samplesPerPixel: 4, hasAlpha: true, isPlanar: false, colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0)!
}
let mask = rep()
NSGraphicsContext.saveGraphicsState()
NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep: mask)
svg.draw(in: NSRect(x: 0, y: 0, width: size, height: size))
NSGraphicsContext.restoreGraphicsState()
let out = rep()
if a[3].hasPrefix("#") {
    var v: UInt64 = 0; Scanner(string: String(a[3].dropFirst())).scanHexInt64(&v)
    let (r, g, b) = (Int((v >> 16) & 255), Int((v >> 8) & 255), Int(v & 255))
    for y in 0..<size { for x in 0..<size {
        var p = [Int](repeating: 0, count: 4); mask.getPixel(&p, atX: x, y: y)
        var q = [r, g, b, p[3]]; out.setPixel(&q, atX: x, y: y)
    }}
} else {
    // The badge: 128 px, the mark in the middle `fraction` of it.
    let badge = NSBitmapImageRep(data: try! Data(contentsOf: URL(fileURLWithPath: a[3])))!
    let f = Double(a[4])!
    let bw = Double(badge.pixelsWide)
    let off = bw * (1 - f) / 2
    func badgePixel(_ x: Int, _ y: Int) -> [Int] {
        var p = [Int](repeating: 0, count: 4)
        badge.getPixel(&p, atX: max(0, min(badge.pixelsWide - 1, x)), y: max(0, min(badge.pixelsHigh - 1, y)))
        return p
    }
    // Is a badge pixel part of the mark (not the white chip)?
    func isMark(_ p: [Int]) -> Bool { max(p[0], p[1], p[2]) - min(p[0], p[1], p[2]) > 110 }
    for y in 0..<size { for x in 0..<size {
        var m = [Int](repeating: 0, count: 4); mask.getPixel(&m, atX: x, y: y)
        if m[3] == 0 { var z = [0, 0, 0, 0]; out.setPixel(&z, atX: x, y: y); continue }
        let bx = Int(off + Double(x) / Double(size) * bw * f)
        let by = Int(off + Double(y) / Double(size) * bw * f)
        // The mean of the solid mark pixels near this one: a smooth field
        // of the badge's colours that reaches past its pale edge.
        var best = [0, 0, 0, 0]
        for r in [4, 8, 14, 24] {
            var sum = [0, 0, 0]; var n = 0
            for dy in -r...r { for dx in -r...r where dx * dx + dy * dy <= r * r {
                let p = badgePixel(bx + dx, by + dy)
                if isMark(p) { sum[0] += p[0]; sum[1] += p[1]; sum[2] += p[2]; n += 1 }
            }}
            if n > 0 { best = [sum[0] / n, sum[1] / n, sum[2] / n, 255]; break }
        }
        var q = [best[0], best[1], best[2], m[3]]; out.setPixel(&q, atX: x, y: y)
    }}
}
try! out.representation(using: .png, properties: [:])!.write(to: URL(fileURLWithPath: a[1]))
