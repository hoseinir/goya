// Renders Goya's icons, in the same visual family as Deep Work.
// Usage: icon <outdir>   → icon.png (1024), tray.png / tray-rec.png (menu bar templates, 44px)
import AppKit

let outDir = CommandLine.arguments[1]

func savePNG(_ img: NSImage, _ px: Int, _ name: String) {
    let rep = NSBitmapImageRep(bitmapDataPlanes: nil, pixelsWide: px, pixelsHigh: px, bitsPerSample: 8,
                               samplesPerPixel: 4, hasAlpha: true, isPlanar: false, colorSpaceName: .deviceRGB,
                               bytesPerRow: 0, bitsPerPixel: 0)!
    NSGraphicsContext.saveGraphicsState()
    NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep: rep)
    img.draw(in: CGRect(x: 0, y: 0, width: px, height: px))
    NSGraphicsContext.restoreGraphicsState()
    try! rep.representation(using: .png, properties: [:])!.write(to: URL(fileURLWithPath: "\(outDir)/\(name)"))
}

// Waveform bar heights (fractions), symmetric like a spoken word
let bars: [CGFloat] = [0.30, 0.62, 1.0, 0.74, 0.44]

// MARK: App icon
do {
    let S: CGFloat = 1024
    let img = NSImage(size: NSSize(width: S, height: S))
    img.lockFocus()
    let ctx = NSGraphicsContext.current!.cgContext
    let inset: CGFloat = 100
    let rect = CGRect(x: inset, y: inset, width: S - 2 * inset, height: S - 2 * inset)
    let shape = NSBezierPath(roundedRect: rect, xRadius: 185, yRadius: 185)

    ctx.saveGState()
    ctx.setShadow(offset: CGSize(width: 0, height: -14), blur: 36, color: NSColor.black.withAlphaComponent(0.30).cgColor)
    NSColor.black.setFill(); shape.fill()
    ctx.restoreGState()

    ctx.saveGState()
    shape.addClip()
    NSGradient(colors: [NSColor(red: 0.16, green: 0.78, blue: 0.92, alpha: 1),
                        NSColor(red: 0.24, green: 0.40, blue: 0.98, alpha: 1),
                        NSColor(red: 0.47, green: 0.24, blue: 0.88, alpha: 1)])!
        .draw(in: rect, angle: -60)
    func blob(_ c: CGPoint, _ r: CGFloat, _ color: NSColor) {
        let g = CGGradient(colorsSpace: CGColorSpaceCreateDeviceRGB(),
                           colors: [color.cgColor, color.withAlphaComponent(0).cgColor] as CFArray, locations: [0, 1])!
        ctx.drawRadialGradient(g, startCenter: c, startRadius: 0, endCenter: c, endRadius: r, options: [])
    }
    blob(CGPoint(x: 320, y: 770), 420, NSColor(red: 0.60, green: 0.95, blue: 1.0, alpha: 0.55))
    blob(CGPoint(x: 790, y: 250), 380, NSColor(red: 0.88, green: 0.48, blue: 1.0, alpha: 0.45))

    // Frosted glass disc
    let c = CGPoint(x: S / 2, y: S / 2)
    let discR: CGFloat = 275
    let disc = NSBezierPath(ovalIn: CGRect(x: c.x - discR, y: c.y - discR, width: 2 * discR, height: 2 * discR))
    ctx.saveGState()
    ctx.setShadow(offset: CGSize(width: 0, height: -10), blur: 40, color: NSColor.black.withAlphaComponent(0.25).cgColor)
    NSColor.white.withAlphaComponent(0.18).setFill(); disc.fill()
    ctx.restoreGState()
    ctx.saveGState()
    disc.addClip()
    NSGradient(colors: [NSColor(red: 0.40, green: 0.55, blue: 1.0, alpha: 0.50),
                        NSColor(red: 0.50, green: 0.35, blue: 0.95, alpha: 0.30)])!
        .draw(in: disc.bounds, angle: -90)
    ctx.restoreGState()
    NSColor.white.withAlphaComponent(0.55).setStroke(); disc.lineWidth = 4; disc.stroke()

    // White waveform bars
    let barW: CGFloat = 50, gap: CGFloat = 30, maxH: CGFloat = 300
    let total = CGFloat(bars.count) * barW + CGFloat(bars.count - 1) * gap
    NSColor.white.setFill()
    for (i, h) in bars.enumerated() {
        let bh = maxH * h
        let x = c.x - total / 2 + CGFloat(i) * (barW + gap)
        NSBezierPath(roundedRect: CGRect(x: x, y: c.y - bh / 2, width: barW, height: bh), xRadius: barW / 2, yRadius: barW / 2).fill()
    }

    let sheen = NSBezierPath(roundedRect: CGRect(x: rect.minX, y: rect.midY + 40, width: rect.width, height: rect.height / 2 - 40),
                             xRadius: 185, yRadius: 185)
    NSGradient(colors: [NSColor.white.withAlphaComponent(0.22), NSColor.white.withAlphaComponent(0)])!
        .draw(in: sheen, angle: -90)
    ctx.restoreGState()

    let edge = NSBezierPath(roundedRect: rect.insetBy(dx: 2, dy: 2), xRadius: 183, yRadius: 183)
    edge.lineWidth = 4
    NSColor.white.withAlphaComponent(0.35).setStroke(); edge.stroke()
    img.unlockFocus()
    savePNG(img, 1024, "icon.png")
}

// MARK: Menu bar templates (black on transparent; macOS tints them)
func tray(recording: Bool) -> NSImage {
    let S: CGFloat = 44
    let img = NSImage(size: NSSize(width: S, height: S))
    img.lockFocus()
    NSColor.black.setFill()
    let barW: CGFloat = 4.6, gap: CGFloat = 3.4, maxH: CGFloat = 26
    let total = CGFloat(bars.count) * barW + CGFloat(bars.count - 1) * gap
    let cx = recording ? S / 2 - 4 : S / 2
    for (i, h) in bars.enumerated() {
        let bh = max(barW, maxH * h)
        let x = cx - total / 2 + CGFloat(i) * (barW + gap)
        NSBezierPath(roundedRect: CGRect(x: x, y: S / 2 - bh / 2, width: barW, height: bh), xRadius: barW / 2, yRadius: barW / 2).fill()
    }
    if recording {
        NSBezierPath(ovalIn: CGRect(x: S - 13, y: S - 15, width: 10, height: 10)).fill()
    }
    img.unlockFocus()
    return img
}
savePNG(tray(recording: false), 44, "tray.png")
savePNG(tray(recording: true), 44, "tray-rec.png")
