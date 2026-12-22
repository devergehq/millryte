//! A millstone, drawn as in the `Icon` frame of millryte.pen, from the same numbers.

use objc2::rc::Retained;
use objc2::runtime::Bool;
use objc2::AllocAnyThread;
use objc2_app_kit::{
    NSBezierPath, NSBitmapImageFileType, NSBitmapImageRep, NSColor, NSGraphicsContext, NSImage,
    NSWindingRule,
};
use objc2_foundation::{NSDictionary, NSPoint, NSRect, NSSize, NSString};

/// The size of the picture. The dot goes beside it.
const SIZE: f64 = 18.0;
const DOT: f64 = 5.0;

/// Everything about the picture is in this function: another icon needs another `stone`, and nothing else.
///
/// The square hole and every second groove lie on whole points, so that they are sharp on any screen. The rim
/// is whole, or it would look like a camera's shutter.
fn stone() -> Retained<NSBezierPath> {
    let (middle, half_hole) = (SIZE / 2.0, 2.0);
    let all = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(SIZE, SIZE));
    let p = NSBezierPath::bezierPathWithOvalInRect(all);
    p.appendBezierPathWithRect(NSRect::new(
        NSPoint::new(middle - half_hole, middle - half_hole),
        NSSize::new(2.0 * half_hole, 2.0 * half_hole),
    ));
    for k in 0..8 {
        // A slanted one looks thinner, so it is a little wider.
        let wide = if k % 2 == 0 { 1.0 } else { 1.2 };
        let (s, c) = (f64::from(k) * std::f64::consts::FRAC_PI_4).sin_cos();
        let (left, right) = (-2.5 - wide / 2.0, -2.5 + wide / 2.0);
        for (n, (x, y)) in [(left, -3.0), (left, -7.0), (right, -7.0), (right, -3.0)]
            .iter()
            .enumerate()
        {
            let at = NSPoint::new(middle + x * c - y * s, middle + x * s + y * c);
            if n == 0 {
                p.moveToPoint(at);
            } else {
                p.lineToPoint(at);
            }
        }
        p.closePath();
    }
    p.setWindingRule(NSWindingRule::EvenOdd);
    p
}

fn draw(alert: bool) {
    NSColor::blackColor().set();
    stone().fill();
    if alert {
        let dot = NSRect::new(NSPoint::new(SIZE, 0.0), NSSize::new(DOT, DOT));
        NSBezierPath::bezierPathWithOvalInRect(dot).fill();
    }
}

/// The picture does not spell the name, so this is shown when the pointer rests on it, and read out.
pub fn says(alert: bool) -> &'static str {
    if alert {
        "Millryte: a tool needs attention"
    } else {
        "Millryte"
    }
}

/// A template image: macOS gives it the menu bar's own colour, light or dark. `alert` adds the dot.
pub fn image(alert: bool) -> Retained<NSImage> {
    let size = NSSize::new(if alert { SIZE + DOT } else { SIZE }, SIZE);
    let block = block2::RcBlock::new(move |_: NSRect| {
        draw(alert);
        Bool::YES
    });
    let i = NSImage::imageWithSize_flipped_drawingHandler(size, true, &block);
    i.setTemplate(true);
    let says = if alert {
        "Millryte, a tool needs attention"
    } else {
        "Millryte"
    };
    i.setAccessibilityDescription(Some(&NSString::from_str(says)));
    i
}

/// Both icons at the size of a 1x and a 2x screen, and sixteen times as large.
pub fn write_png(folder: Option<String>) {
    let folder = folder.unwrap_or_else(|| ".".into());
    for (name, alert) in [("icon", false), ("icon-dot", true)] {
        for scale in [1, 2, 16] {
            let file = format!("{folder}/{name}-{scale}x.png");
            let done = png(alert, scale).is_some_and(|b| std::fs::write(&file, b).is_ok());
            println!("{file}: {}", if done { "written" } else { "failed" });
        }
    }
}

fn png(alert: bool, scale: isize) -> Option<Vec<u8>> {
    let i = image(alert);
    let size = i.size();
    let (w, h) = (size.width as isize * scale, size.height as isize * scale);
    unsafe {
        let b = NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel(
            NSBitmapImageRep::alloc(), std::ptr::null_mut(), w, h, 8, 4, true, false,
            objc2_app_kit::NSDeviceRGBColorSpace, 0, 0,
        )?;
        let to = NSGraphicsContext::graphicsContextWithBitmapImageRep(&b)?;
        NSGraphicsContext::saveGraphicsState_class();
        NSGraphicsContext::setCurrentContext(Some(&to));
        i.drawInRect(NSRect::new(
            NSPoint::new(0.0, 0.0),
            NSSize::new(w as f64, h as f64),
        ));
        NSGraphicsContext::restoreGraphicsState_class();
        let none = NSDictionary::new();
        Some(
            b.representationUsingType_properties(NSBitmapImageFileType::PNG, &none)?
                .to_vec(),
        )
    }
}
