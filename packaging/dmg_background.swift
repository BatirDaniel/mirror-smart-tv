// Draws the DMG window background (660×440 pt, @2x): soft gradient, arrow from the app to
// Applications, and a one-line hint. Usage: swift dmg_background.swift out.png
import AppKit

let W: CGFloat = 660, H: CGFloat = 440, S: CGFloat = 2
let out = CommandLine.arguments.count > 1 ? CommandLine.arguments[1] : "background.png"

let rep = NSBitmapImageRep(bitmapDataPlanes: nil, pixelsWide: Int(W * S), pixelsHigh: Int(H * S), bitsPerSample: 8,
                           samplesPerPixel: 4, hasAlpha: true, isPlanar: false, colorSpaceName: .deviceRGB,
                           bytesPerRow: 0, bitsPerPixel: 0)!
rep.size = NSSize(width: W, height: H)
NSGraphicsContext.saveGraphicsState()
NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep: rep)

// Background gradient (top light blue → bottom soft violet).
let g = NSGradient(colors: [NSColor(calibratedRed: 0.93, green: 0.95, blue: 1.0, alpha: 1),
                            NSColor(calibratedRed: 0.90, green: 0.88, blue: 0.99, alpha: 1)])!
g.draw(in: NSRect(x: 0, y: 0, width: W, height: H), angle: -90)

// Title (y is from the bottom in AppKit).
let title = "Drag TV Cast to Applications" as NSString
let para = NSMutableParagraphStyle(); para.alignment = .center
let titleAttrs: [NSAttributedString.Key: Any] = [
    .font: NSFont.systemFont(ofSize: 22, weight: .semibold),
    .foregroundColor: NSColor(calibratedRed: 0.16, green: 0.20, blue: 0.40, alpha: 1),
    .paragraphStyle: para,
]
title.draw(in: NSRect(x: 0, y: H - 78, width: W, height: 32), withAttributes: titleAttrs)

// Arrow between the icons (icons sit at x 165 and 495, y 200 from the top).
let y = H - 200
let arrow = NSBezierPath()
arrow.move(to: NSPoint(x: 250, y: y))
arrow.line(to: NSPoint(x: 392, y: y))
arrow.lineWidth = 6
arrow.lineCapStyle = .round
NSColor(calibratedRed: 0.30, green: 0.42, blue: 0.95, alpha: 1).setStroke()
arrow.stroke()
let head = NSBezierPath()
head.move(to: NSPoint(x: 412, y: y))
head.line(to: NSPoint(x: 388, y: y + 16))
head.line(to: NSPoint(x: 388, y: y - 16))
head.close()
NSColor(calibratedRed: 0.30, green: 0.42, blue: 0.95, alpha: 1).setFill()
head.fill()

NSGraphicsContext.restoreGraphicsState()
try! rep.representation(using: .png, properties: [:])!.write(to: URL(fileURLWithPath: out))
