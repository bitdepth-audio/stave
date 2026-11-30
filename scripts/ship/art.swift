// Bitdepth's release art, drawn in code (CoreGraphics + AppKit text):
//
//   art icon <out.png> <pixels>                     the app icon at one size
//   art background <out.png> <width> <height> <scale>   the DMG window's background
//
// The look is the studio's: a blue-black ground, flat, a hairline edge,
// and one neon mark: a sine wave quantised to twelve steps (bit depth),
// in glowing teal.
// build-release.sh and dmg.sh compile it with swiftc and run it.

import AppKit

func rgb(_ r: CGFloat, _ g: CGFloat, _ b: CGFloat, _ a: CGFloat = 1) -> CGColor {
    CGColor(srgbRed: r / 255, green: g / 255, blue: b / 255, alpha: a)
}

// The studio palette (tools/bitdepth-daw/src/theme.rs).
let ground = rgb(7, 9, 15)
let panel = rgb(14, 19, 29)
let line = rgb(35, 44, 62)
let fg = rgb(223, 229, 240)
let dim = rgb(122, 132, 160)
let teal = rgb(55, 227, 207)

func canvas(_ w: Int, _ h: Int) -> CGContext {
    let space = CGColorSpace(name: CGColorSpace.sRGB)!
    let ctx = CGContext(data: nil, width: w, height: h, bitsPerComponent: 8, bytesPerRow: 0, space: space, bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)!
    ctx.setShouldAntialias(true)
    ctx.interpolationQuality = .high
    return ctx
}

func save(_ ctx: CGContext, _ path: String) {
    let rep = NSBitmapImageRep(cgImage: ctx.makeImage()!)
    guard let png = rep.representation(using: .png, properties: [:]) else { fatalError("could not encode \(path)") }
    do { try png.write(to: URL(fileURLWithPath: path)) } catch { fatalError("could not write \(path): \(error)") }
}

/// The mark inside `r`: a twelve-step quantised sine, bold and glowing.
func mark(_ ctx: CGContext, in r: CGRect, weight: CGFloat) {
    let steps = 12
    let level = { (t: CGFloat) -> CGFloat in sin(t * 2 * .pi) }
    let y = { (v: CGFloat) -> CGFloat in r.midY + v * r.height / 2 }
    // Sample at each step's centre, held flat across the step, snapped
    // to nine levels so the steps read as quantised.
    let stairs = CGMutablePath()
    let w = r.width / CGFloat(steps)
    for i in 0..<steps {
        let v = (level((CGFloat(i) + 0.5) / CGFloat(steps)) * 4).rounded() / 4
        let a = CGPoint(x: r.minX + CGFloat(i) * w, y: y(v))
        if i == 0 { stairs.move(to: a) } else { stairs.addLine(to: a) }
        stairs.addLine(to: CGPoint(x: a.x + w, y: a.y))
    }
    ctx.setLineCap(.square)
    ctx.setLineJoin(.miter)
    ctx.saveGState()
    ctx.setShadow(offset: .zero, blur: weight * 1.6, color: teal.copy(alpha: 0.85)!)
    ctx.setStrokeColor(teal)
    ctx.setLineWidth(weight)
    ctx.addPath(stairs)
    ctx.strokePath()
    ctx.restoreGState()
}

/// The app icon: macOS's icon grid (a rounded square inset ~10%), a
/// blue-black gradient ground, a hairline edge and the mark.
func icon(_ px: Int, _ path: String) {
    let s = CGFloat(px)
    let ctx = canvas(px, px)
    let body = CGRect(x: s * 0.1, y: s * 0.1, width: s * 0.8, height: s * 0.8)
    let shape = CGPath(roundedRect: body, cornerWidth: body.width * 0.225, cornerHeight: body.width * 0.225, transform: nil)

    // A soft drop shadow, as macOS icons carry (skipped at tiny sizes).
    if px >= 64 {
        ctx.saveGState()
        ctx.setShadow(offset: CGSize(width: 0, height: -s * 0.01), blur: s * 0.025, color: rgb(0, 0, 0, 0.5))
        ctx.addPath(shape)
        ctx.setFillColor(ground)
        ctx.fillPath()
        ctx.restoreGState()
    }
    ctx.saveGState()
    ctx.addPath(shape)
    ctx.clip()
    let gradient = CGGradient(colorsSpace: CGColorSpace(name: CGColorSpace.sRGB), colors: [panel, ground] as CFArray, locations: [0, 1])!
    ctx.drawLinearGradient(gradient, start: CGPoint(x: 0, y: body.maxY), end: CGPoint(x: 0, y: body.minY), options: [])
    ctx.restoreGState()
    ctx.addPath(shape)
    ctx.setStrokeColor(line)
    ctx.setLineWidth(max(1, s / 256))
    ctx.strokePath()

    let inner = body.insetBy(dx: body.width * 0.17, dy: body.height * 0.27)
    mark(ctx, in: inner, weight: max(1.5, s * 0.042))
    save(ctx, path)
}

func text(_ ctx: CGContext, _ string: String, size: CGFloat, color: CGColor, centre: CGPoint, weight: NSFont.Weight) {
    let attrs: [NSAttributedString.Key: Any] = [.font: NSFont.monospacedSystemFont(ofSize: size, weight: weight), .foregroundColor: NSColor(cgColor: color)!]
    let str = NSAttributedString(string: string, attributes: attrs)
    let size = str.size()
    NSGraphicsContext.saveGraphicsState()
    NSGraphicsContext.current = NSGraphicsContext(cgContext: ctx, flipped: false)
    str.draw(at: CGPoint(x: centre.x - size.width / 2, y: centre.y - size.height / 2))
    NSGraphicsContext.restoreGraphicsState()
}

/// The DMG window's background (points `w`×`h`, drawn at `scale`): the
/// ground, a hairline grid, an arrow from the app's place to
/// Applications', and one line of instruction. dmg.sh puts the icons at
/// (w/4, h/2) and (3w/4, h/2), measured from the top.
func background(_ w: Int, _ h: Int, _ scale: Int, _ path: String) {
    let ctx = canvas(w * scale, h * scale)
    ctx.scaleBy(x: CGFloat(scale), y: CGFloat(scale))
    let (W, H) = (CGFloat(w), CGFloat(h))
    ctx.setFillColor(ground)
    ctx.fill(CGRect(x: 0, y: 0, width: W, height: H))
    ctx.setStrokeColor(line.copy(alpha: 0.35)!)
    ctx.setLineWidth(1 / CGFloat(scale))
    var x: CGFloat = 20
    while x < W { ctx.move(to: CGPoint(x: x, y: 0)); ctx.addLine(to: CGPoint(x: x, y: H)); x += 20 }
    var y: CGFloat = 20
    while y < H { ctx.move(to: CGPoint(x: 0, y: y)); ctx.addLine(to: CGPoint(x: W, y: y)); y += 20 }
    ctx.strokePath()

    // The arrow, between the two icons (icons are 128 pt wide).
    let mid = H / 2
    let (from, to) = (W / 4 + 84, W * 3 / 4 - 84)
    ctx.saveGState()
    ctx.setShadow(offset: .zero, blur: 8, color: teal.copy(alpha: 0.7)!)
    ctx.setStrokeColor(teal)
    ctx.setLineWidth(3)
    ctx.setLineCap(.round)
    ctx.setLineJoin(.round)
    ctx.move(to: CGPoint(x: from, y: mid))
    ctx.addLine(to: CGPoint(x: to, y: mid))
    ctx.move(to: CGPoint(x: to - 12, y: mid + 10))
    ctx.addLine(to: CGPoint(x: to, y: mid))
    ctx.addLine(to: CGPoint(x: to - 12, y: mid - 10))
    ctx.strokePath()
    ctx.restoreGState()

    text(ctx, "BITDEPTH", size: 15, color: fg, centre: CGPoint(x: W / 2, y: H - 46), weight: .semibold)
    text(ctx, "Drag Bitdepth into Applications", size: 12, color: dim, centre: CGPoint(x: W / 2, y: 54), weight: .regular)
    save(ctx, path)
}

let args = CommandLine.arguments
switch (args.count > 1 ? args[1] : "", args.count) {
case ("icon", 4):
    guard let px = Int(args[3]), px > 0 else { fatalError("icon: pixels must be a positive number") }
    icon(px, args[2])
case ("background", 6):
    guard let w = Int(args[3]), let h = Int(args[4]), let s = Int(args[5]) else { fatalError("background: width, height and scale are numbers") }
    background(w, h, s, args[2])
default:
    FileHandle.standardError.write("usage: art icon <out.png> <pixels> | art background <out.png> <width> <height> <scale>\n".data(using: .utf8)!)
    exit(2)
}
