import AppKit

// Generate the three sizes families from one set of paths, without a running GUI.
let directory = URL(fileURLWithPath: CommandLine.arguments[1], isDirectory: true)
let palettes = ["panel": (0x4C77FA, 0x182663), "projects": (0x1DB49F, 0x075055),
                "fleet": (0xFB8F52, 0x912940)]
func color(_ n: Int) -> NSColor {
    NSColor(srgbRed: CGFloat(n >> 16) / 255, green: CGFloat((n >> 8) & 255) / 255,
            blue: CGFloat(n & 255) / 255, alpha: 1)
}
func draw(_ name: String, _ size: Int) -> Data {
    let bitmap = NSBitmapImageRep(bitmapDataPlanes: nil, pixelsWide: size, pixelsHigh: size,
        bitsPerSample: 8, samplesPerPixel: 4, hasAlpha: true, isPlanar: false,
        colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0)!
    let context = NSGraphicsContext(bitmapImageRep: bitmap)!
    NSGraphicsContext.saveGraphicsState()
    NSGraphicsContext.current = context
    defer { NSGraphicsContext.restoreGraphicsState() }
    let scale = CGFloat(size)/100
    context.cgContext.scaleBy(x: scale, y: scale)
    let bg = NSBezierPath(roundedRect: NSRect(x: 9, y: 9, width: 82, height: 82), xRadius: 19, yRadius: 19)
    let pair = palettes[name]!
    NSGradient(starting: color(pair.1), ending: color(pair.0))!.draw(in: bg, angle: 78)
    NSColor.white.withAlphaComponent(0.26).setStroke()
    bg.lineWidth = 0.9
    bg.stroke()
    func path(_ points: [(CGFloat,CGFloat)], width: CGFloat = 0, opacity: CGFloat = 1) {
        let p = NSBezierPath()
        for (i,v) in points.enumerated() {
            let pt = NSPoint(x:v.0, y:v.1)
            if i == 0 { p.move(to:pt) } else { p.line(to:pt) }
        }
        NSColor.white.withAlphaComponent(opacity).set()
        if width == 0 { p.close(); p.fill() }
        else { p.lineWidth = width; p.lineCapStyle = .round; p.lineJoinStyle = .round; p.stroke() }
    }
    switch name {
    case "panel":
        path([(30,66),(46,50),(30,34)],width:7)
        path([(53,34),(71,34)],width:7,opacity:0.84)
    case "projects":
        path([(24,34),(24,68),(43,68),(49,62),(74,62),(74,34)],opacity:0.55)
        path([(24,31),(30,56),(79,56),(73,31)])
    default:
        path([(50,77),(65,42),(50,49),(35,42)])
        path([(28,49),(39,25),(28,30),(17,25)],opacity:0.74)
        path([(72,49),(83,25),(72,30),(61,25)],opacity:0.74)
    }
    return bitmap.representation(using: .png, properties: [:])!
}
for name in palettes.keys {
    let dest = directory.appendingPathComponent(name + ".iconset")
    try FileManager.default.createDirectory(at: dest, withIntermediateDirectories: true)
    for size in [16,32,128,256,512] {
        for multiplier in [1,2] {
            let suffix = multiplier == 1 ? "" : "@2x"
            try draw(name, size * multiplier).write(to: dest.appendingPathComponent("icon_\(size)x\(size)\(suffix).png"))
        }
    }
}
