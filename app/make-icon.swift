// Builds Bird's app icon from icon-art.png (a frosted-glass swift on a
// midnight-navy tile) and writes an .iconset folder (turn it into Bird.icns
// with `iconutil -c icns`). Run by build.sh:
//   swift app/make-icon.swift <icon-art.png> <out.iconset> [preview.png]
import AppKit

let srgb = CGColorSpace(name: CGColorSpace.sRGB)!

/// The icon on a 1024×1024 canvas (y up), following the macOS icon grid:
/// an 824×824 rounded square with a soft shadow and a subtle glass rim.
func drawIcon(in ctx: CGContext, art: CGImage) {
    let tile = CGRect(x: 100, y: 100, width: 824, height: 824)
    let tilePath = CGPath(roundedRect: tile, cornerWidth: 185, cornerHeight: 185, transform: nil)

    // Soft macOS icon drop shadow.
    ctx.saveGState()
    ctx.setShadow(offset: CGSize(width: 0, height: -10), blur: 28,
                  color: CGColor(gray: 0, alpha: 0.34))
    ctx.addPath(tilePath)
    ctx.setFillColor(CGColor(srgbRed: 0.05, green: 0.09, blue: 0.19, alpha: 1))
    ctx.fillPath()
    ctx.restoreGState()

    // Full-bleed midnight-navy artwork clipped to the squircle.
    ctx.saveGState()
    ctx.addPath(tilePath)
    ctx.clip()
    ctx.interpolationQuality = .high
    ctx.draw(art, in: tile)

    // Subtle top-lit inner glass rim so the tile stays crisp on dark and light backgrounds.
    let rimRect = tile.insetBy(dx: 3, dy: 3)
    let rimPath = CGPath(roundedRect: rimRect, cornerWidth: 182, cornerHeight: 182, transform: nil)
    ctx.saveGState()
    ctx.addPath(rimPath)
    ctx.setLineWidth(6)
    ctx.replacePathWithStrokedPath()
    ctx.clip()
    let rimGradient = CGGradient(
        colorsSpace: srgb,
        colors: [
            CGColor(srgbRed: 0.78, green: 0.88, blue: 1.0, alpha: 0.36),
            CGColor(srgbRed: 0.55, green: 0.72, blue: 0.96, alpha: 0.12),
            CGColor(srgbRed: 0.45, green: 0.62, blue: 0.88, alpha: 0.06),
        ] as CFArray,
        locations: [0, 0.45, 1])!
    ctx.drawLinearGradient(
        rimGradient,
        start: CGPoint(x: 512, y: tile.maxY),
        end: CGPoint(x: 512, y: tile.minY),
        options: [])
    ctx.restoreGState()

    // Crisp outer hairline inside the clip.
    ctx.addPath(tilePath)
    ctx.setLineWidth(2)
    ctx.setStrokeColor(CGColor(srgbRed: 0.03, green: 0.05, blue: 0.12, alpha: 0.45))
    ctx.strokePath()
    ctx.restoreGState()
}

func render(size: Int, art: CGImage) -> Data {
    let ctx = CGContext(data: nil, width: size, height: size, bitsPerComponent: 8,
                        bytesPerRow: 0, space: srgb,
                        bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)!
    ctx.scaleBy(x: CGFloat(size) / 1024, y: CGFloat(size) / 1024)
    drawIcon(in: ctx, art: art)
    let rep = NSBitmapImageRep(cgImage: ctx.makeImage()!)
    return rep.representation(using: .png, properties: [:])!
}

let args = CommandLine.arguments
guard args.count >= 3,
      let source = CGImageSourceCreateWithURL(URL(fileURLWithPath: args[1]) as CFURL, nil),
      let art = CGImageSourceCreateImageAtIndex(source, 0, nil)
else {
    FileHandle.standardError.write(
        "usage: make-icon.swift <icon-art.png> <out.iconset> [preview.png]\n".data(using: .utf8)!)
    exit(2)
}

let iconset = URL(fileURLWithPath: args[2])
try FileManager.default.createDirectory(at: iconset, withIntermediateDirectories: true)
for points in [16, 32, 128, 256, 512] {
    try render(size: points, art: art)
        .write(to: iconset.appendingPathComponent("icon_\(points)x\(points).png"))
    try render(size: points * 2, art: art)
        .write(to: iconset.appendingPathComponent("icon_\(points)x\(points)@2x.png"))
}
if args.count >= 4 {
    try render(size: 1024, art: art).write(to: URL(fileURLWithPath: args[3]))
}
