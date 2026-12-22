import AppKit

// Draw a folded wing above a descending sequence of telemetry marks.
let folder = URL(fileURLWithPath: CommandLine.arguments[1])
for size in [16, 32, 128, 256, 512] {
    for scale in [1, 2] {
        let pixels = size * scale
        let image = NSBitmapImageRep(bitmapDataPlanes: nil, pixelsWide: pixels, pixelsHigh: pixels,
            bitsPerSample: 8, samplesPerPixel: 4, hasAlpha: true, isPlanar: false,
            colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0)!
        NSGraphicsContext.saveGraphicsState()
        NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep: image)!
        let factor = CGFloat(pixels) / 100
        NSGraphicsContext.current!.cgContext.scaleBy(x: factor, y: factor)
        let base = NSBezierPath(roundedRect: NSRect(x: 7, y: 7, width: 86, height: 86), xRadius: 19, yRadius: 19)
        NSGradient(starting: NSColor(srgbRed: 0.06, green: 0.12, blue: 0.16, alpha: 1),
                   ending: NSColor(srgbRed: 0.15, green: 0.30, blue: 0.33, alpha: 1))!.draw(in: base, angle: 90)
        func polygon(_ points: [(Int,Int)], _ alpha: CGFloat) {
            let path = NSBezierPath()
            for (i, p) in points.enumerated() {
                let point = NSPoint(x: p.0, y: p.1)
                if i == 0 { path.move(to: point) } else { path.line(to: point) }
            }
            path.close()
            NSColor(srgbRed: 0.52, green: 1, blue: 0.83, alpha: alpha).setFill()
            path.fill()
        }
        polygon([(18,74),(53,61),(65,66),(74,64),(84,55),(69,56),(58,39),(33,22),(46,46)], 1)
        polygon([(21,59),(41,45),(35,40)], 0.68)
        polygon([(23,46),(33,38),(29,34)], 0.42)
        NSColor.black.setFill()
        NSBezierPath(ovalIn: NSRect(x: 66, y: 59, width: 3, height: 3)).fill()
        NSGraphicsContext.restoreGraphicsState()
        let suffix = scale == 2 ? "@2x" : ""
        let file = folder.appendingPathComponent("icon_\(size)x\(size)\(suffix).png")
        try image.representation(using: .png, properties: [:])!.write(to: file)
    }
}
