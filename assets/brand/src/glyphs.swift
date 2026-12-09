// usage: swift glyphs.swift <font.ttf> <wght> <text>  -> JSON glyph outlines at size 100, y-up flipped to SVG y-down, baseline y=0
import Foundation
import CoreText
let a = CommandLine.arguments
let url = URL(fileURLWithPath: a[1]) as CFURL
let descs = CTFontManagerCreateFontDescriptorsFromURL(url) as! [CTFontDescriptor]
let tag = 0x77676874 // 'wght'
let vd = CTFontDescriptorCreateCopyWithAttributes(descs[0], [kCTFontVariationAttribute: [tag: Double(a[2])!]] as CFDictionary)
let font = CTFontCreateWithFontDescriptor(vd, 100, nil)
let s = NSAttributedString(string: a[3], attributes: [kCTFontAttributeName as NSAttributedString.Key: font])
let line = CTLineCreateWithAttributedString(s)
var out: [[String: Any]] = []
for run in CTLineGetGlyphRuns(line) as! [CTRun] {
  let n = CTRunGetGlyphCount(run)
  var gl = [CGGlyph](repeating: 0, count: n); var pos = [CGPoint](repeating: .zero, count: n); var adv = [CGSize](repeating: .zero, count: n)
  CTRunGetGlyphs(run, CFRange(location: 0, length: n), &gl)
  CTRunGetPositions(run, CFRange(location: 0, length: n), &pos)
  CTRunGetAdvances(run, CFRange(location: 0, length: n), &adv)
  for i in 0..<n {
    var d = ""
    if let p = CTFontCreatePathForGlyph(font, gl[i], nil) {
      p.applyWithBlock { e in
        let el = e.pointee; let pt = el.points
        func f(_ q: CGPoint) -> String { String(format: "%.2f %.2f", q.x, -q.y) }
        switch el.type {
        case .moveToPoint: d += "M" + f(pt[0])
        case .addLineToPoint: d += "L" + f(pt[0])
        case .addQuadCurveToPoint: d += "Q" + f(pt[0]) + " " + f(pt[1])
        case .addCurveToPoint: d += "C" + f(pt[0]) + " " + f(pt[1]) + " " + f(pt[2])
        case .closeSubpath: d += "Z"
        @unknown default: break
        }
      }
    }
    out.append(["x": pos[i].x, "adv": adv[i].width, "d": d])
  }
}
let meta: [String: Any] = ["capHeight": CTFontGetCapHeight(font), "name": CTFontCopyFullName(font) as String, "glyphs": out]
print(String(data: try! JSONSerialization.data(withJSONObject: meta), encoding: .utf8)!)
