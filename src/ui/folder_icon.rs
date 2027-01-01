//! Paint the layers in a single canvas. The optional symbol still uses the
//! normal SVG element for pixel alignment under fractional scaling.
use super::*;

pub(super) fn folder(n: f32) -> impl IntoElement {
    let n = units(n);
    canvas(
        |_, _, _| (),
        move |b, _, w, _| {
            let part = |x: f32, y: f32, width: f32, height: f32| {
                Bounds::new(
                    b.origin + point(px(x * n), px(y * n)),
                    size(px(width * n), px(height * n)),
                )
            };
            w.paint_quad(fill(part(0., 0., 0.45, 0.32), rgb(0xd2963a)).corner_radii(px(n * 0.09)));
            w.paint_quad(fill(part(0., 0.13, 1., 0.65), rgb(0xe3a849)).corner_radii(px(n * 0.09)));
            w.paint_quad(
                fill(part(0.055, 0.2, 0.89, 0.22), rgb(0xffedc4)).corner_radii(px(n * 0.045)),
            );
            w.paint_quad(fill(part(0., 0.26, 1., 0.52), rgb(0xffda80)).corner_radii(px(n * 0.075)));
        },
    )
    .w(px(n))
    .h(px(n * 0.78))
    .flex_shrink_0()
}

pub(super) fn place_icon(glyph: &'static str, n: f32) -> AnyElement {
    let px = move |v: f32| gpui::px(units(v * n / 19.).max(1.));
    let (back, front, ink) = match glyph {
        "trash-2" => return icon("trash-2", n, 0x95aabe).into_any_element(),
        "house" => (0x15977d, 0x60e1ba, 0x06463d),
        "account-group" => (0x418aca, 0x78c5ff, 0x133f71),
        "rocket-launch" => (0xcd6b42, 0xff9e70, 0x712a11),
        "harddisk-plus" | "usb-flash-drive" => (0x239888, 0x53d5c4, 0x064e48),
        "application" | "layers" => (0x8260cb, 0xbba1fa, 0x42257d),
        "settings" | "tools" => (0xb68a37, 0xf5c86e, 0x60420b),
        "database" | "server" => (0x3586a4, 0x6ccce8, 0x10465c),
        "package-variant-closed" | "archive" => (0xbb669c, 0xeaa0cc, 0x62254a),
        "shield-account" | "shield-lock" | "lifebuoy" => (0xbd515d, 0xfa8792, 0x691626),
        "terminal" | "pulse" => (0x56934c, 0x9edc8c, 0x234f21),
        "hard-drive" | "timer-sand" | "chip" => (0x6f849e, 0xa9bcd2, 0x293d56),
        "flash" | "disc" => (0x6378d1, 0x98aaff, 0x273a83),
        "download" => (0x279782, 0x54d7b5, 0x064b44),
        "files" => (0x5989c9, 0x90bef4, 0x183f73),
        "image" => (0x268ec9, 0x5dc7fa, 0x084877),
        "music" => (0xc8586a, 0xff909d, 0x721c39),
        "film" => (0x865ac9, 0xbe9afa, 0x442080),
        "monitor" => (0x527ac7, 0x86a9ff, 0x143477),
        "folder-code" => (0xbb793d, 0xf4a864, 0x602f0c),
        "bookmark" => (0xc59241, 0xf7d380, 0x70511a),
        _ => return icon(glyph, 18., 0xacb9bf).into_any_element(),
    };
    let glyph = if glyph == "files" { "file-text" } else { glyph };
    let layers = canvas(
        |_, _, _| (),
        move |b, _, w, _| {
            let tab = Bounds::new(b.origin, size(px(9.), px(6.)));
            let back_face = Bounds::new(
                point(b.left(), b.top() + px(2.)),
                size(b.size.width, px(12.)),
            );
            let paper = Bounds::new(b.origin + point(px(1.), px(3.)), size(px(17.), px(5.)));
            let face = Bounds::new(
                point(b.left(), b.bottom() - px(13.)),
                size(b.size.width, px(13.)),
            );
            w.paint_quad(fill(tab, rgb(back)).corner_radii(Corners {
                top_left: px(2.),
                top_right: px(2.),
                ..Default::default()
            }));
            w.paint_quad(fill(back_face, rgb(back)).corner_radii(px(2.)));
            w.paint_quad(fill(paper, rgba(0xffffff92)).corner_radii(px(1.)));
            w.paint_quad(fill(face, rgb(front)).corner_radii(px(2.)));
        },
    )
    .absolute()
    .inset_0();
    row()
        .relative()
        .w(px(19.))
        .h(px(17.))
        .pt(px(4.))
        .justify_center()
        .flex_shrink_0()
        .child(layers)
        .child(icon(glyph, (n * 0.63).round(), ink))
        .into_any_element()
}
