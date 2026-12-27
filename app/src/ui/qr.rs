//! A QR code, drawn for a phone's camera to read.

use gpui::{fill, point, size, Bounds};
use gpui_kit::{canvas, px, IntoElement, Styled};
use qrcodegen::QrCode;

/// The code `side` points wide, dark modules on whatever white it sits on.
pub fn qr_picture(code: &QrCode, side: f32) -> impl IntoElement {
    let modules = code.size();
    let dark: Vec<(i32, i32)> = (0..modules)
        .flat_map(|y| (0..modules).map(move |x| (x, y)))
        .filter(|&(x, y)| code.get_module(x, y))
        .collect();
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let module = f32::from(bounds.size.width) / modules as f32;
            for &(x, y) in &dark {
                window.paint_quad(fill(
                    Bounds::new(
                        point(
                            bounds.origin.x + px(x as f32 * module),
                            bounds.origin.y + px(y as f32 * module),
                        ),
                        size(px(module.ceil()), px(module.ceil())),
                    ),
                    gpui_kit::black(),
                ));
            }
        },
    )
    .size(px(side))
}
