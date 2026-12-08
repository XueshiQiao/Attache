import AppKit
// strip <out> <badge png> <hex>: a dark mark on a white chip, the chip taken away
let a = CommandLine.arguments
let b = NSBitmapImageRep(data: try! Data(contentsOf: URL(fileURLWithPath: a[2])))!
var v: UInt64 = 0; Scanner(string: a[3]).scanHexInt64(&v)
let n = b.pixelsWide
let out = NSBitmapImageRep(bitmapDataPlanes: nil, pixelsWide: n, pixelsHigh: n, bitsPerSample: 8, samplesPerPixel: 4, hasAlpha: true, isPlanar: false, colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0)!
for y in 0..<n { for x in 0..<n {
    var p = [Int](repeating: 0, count: 4); b.getPixel(&p, atX: x, y: y)
    let inside = x > 14 && y > 14 && x < n - 15 && y < n - 15
    let alpha = inside && p[3] > 200 ? max(0, min(255, (p[0] - 17) * 255 / 238)) : 0
    var q = [Int((v >> 16) & 255), Int((v >> 8) & 255), Int(v & 255), alpha]; out.setPixel(&q, atX: x, y: y)
}}
try! out.representation(using: .png, properties: [:])!.write(to: URL(fileURLWithPath: a[1]))
