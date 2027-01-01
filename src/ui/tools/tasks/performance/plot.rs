//! A chart owns its sample positions. Pointer movement only redraws when
//! it crosses a sample, and never changes the polling rate or selection.
use super::*;

#[derive(Clone, Copy)]
pub(in crate::ui::tools) enum Metric {
    Percent,
    Cpu,
    Process,
    Bytes,
    Capacity(u64),
    Watts,
    Throughput,
    Pressure,
}

pub(in crate::ui::tools) type Sample = (Instant, (f32, f32));
const SECONDARY: u32 = 0xea7c79;
pub(super) fn power_color() -> u32 {
    if palette().light { 0xac600c } else { 0xffb454 }
}
fn peak_watts(values: &[Option<f32>]) -> f32 {
    let max = values.iter().flatten().copied().fold(1., f32::max);
    let step = if max >= 100. {
        50.
    } else if max >= 20. {
        10.
    } else {
        5.
    };
    (max * 1.08 / step).ceil() * step
}

impl Metric {
    fn scale(self, samples: &[Sample]) -> f32 {
        let minimum = match self {
            Self::Throughput | Self::Bytes => 1024.,
            Self::Capacity(total) => return total.max(1) as f32,
            Self::Watts => 1.,
            Self::Process => 100.,
            Self::Pressure => 1.,
            _ => return 100.,
        };
        let max = samples
            .iter()
            .map(|(_, (a, b))| a.max(*b))
            .fold(minimum, f32::max);
        if matches!(self, Self::Pressure) {
            (max * 1.1).min(100.)
        } else {
            max * 1.1
        }
    }
    fn label(self, (a, b): (f32, f32), compact: bool) -> String {
        match self {
            Self::Cpu if !compact => format!("{a:.1}%   Kernel {b:.1}%"),
            Self::Pressure if b > 0. && !compact => format!("{a:.2}%   Full {b:.2}%"),
            Self::Pressure => format!("{a:.2}%"),
            Self::Bytes | Self::Capacity(_) => bytes(a as u64),
            Self::Watts => format!("{a:.1} W"),
            Self::Throughput if compact => format!("{}/s", bytes((a + b) as u64)),
            Self::Throughput => format!("↓ {}/s  ↑ {}/s", bytes(a as u64), bytes(b as u64)),
            _ => format!("{a:.1}%"),
        }
    }
}

fn position(i: usize, n: usize) -> f32 {
    1. - (n - 1 - i) as f32 / (n.max(24) - 1) as f32
}

fn sample_at(x: f32, n: usize) -> Option<usize> {
    if n == 0 || !(0.0..=1.0).contains(&x) {
        return None;
    }
    let back = ((1. - x) * (n.max(24) - 1) as f32).round() as usize;
    n.checked_sub(back + 1)
}

fn probe(
    b: Bounds<Pixels>,
    hit: Hitbox,
    samples: &[Sample],
    metric: Metric,
    power: &[Option<f32>],
    power_peak: f32,
    peak: f32,
    color: u32,
    inset: bool,
    w: &mut Window,
    cx: &mut App,
) {
    let count = samples.len();
    if count == 0 || !b.intersects(&w.content_mask().bounds) {
        return;
    }
    let closest =
        move |x: Pixels| sample_at(f32::from(x - b.left()) / f32::from(b.size.width), count);
    let selected = if hit.is_hovered(w) {
        closest(w.mouse_position().x)
    } else {
        None
    };
    w.on_mouse_event(move |ev: &MouseMoveEvent, phase, w, _| {
        if phase == DispatchPhase::Bubble && (selected.is_some() || hit.is_hovered(w)) {
            let next = if hit.is_hovered(w) {
                closest(ev.position.x)
            } else {
                None
            };
            if selected != next {
                w.refresh()
            }
        }
    });
    let Some(i) = selected else { return };
    let (at, values) = samples[i];
    let elapsed = samples[count - 1]
        .0
        .saturating_duration_since(at)
        .as_secs_f32();
    let x = (b.left() + b.size.width * position(i, count))
        .round()
        .min(b.right() - px(1.));
    let p = palette();
    w.with_content_mask(Some(ContentMask { bounds: b }), |w| {
        w.paint_quad(fill(
            Bounds::new(point(x, b.top()), size(px(1.), b.size.height)),
            rgb(p.text).opacity(0.65),
        ));
        let watts = power.get(i).copied().flatten();
        for (value, ink) in [(values.0, color), (values.1, SECONDARY)]
            .into_iter()
            .chain(watts.map(|w| (w * peak / power_peak, power_color())))
        {
            if ink == SECONDARY && value <= 0. {
                continue;
            }
            let y = b.bottom() - px(1.) - (b.size.height - px(2.)) * (value / peak).clamp(0., 1.);
            let dot = Bounds::new(point(x - dp(2.5), y - dp(2.5)), size(dp(5.), dp(5.)));
            w.paint_quad(fill(dot, rgb(ink)).corner_radii(dp(2.5)));
        }
        let style = w.text_style();
        let label = |text: String, w: &mut Window| {
            let mut run = style.to_run(text.len());
            run.color = rgb(p.text).into();
            w.text_system()
                .shape_line(text.into(), text_dp(11.), &[run], None)
        };
        let offset = if i + 1 == count {
            "Latest".to_string()
        } else {
            format!("−{elapsed:.1} s")
        };
        let watt_label = watts.map_or_else(String::new, |v| format!("   {v:.1} W"));
        let mut line = label(
            format!("{offset}   {}{watt_label}", metric.label(values, false)),
            w,
        );
        if line.width() + dp(14.) > b.size.width {
            line = label(
                format!("{offset}   {}{watt_label}", metric.label(values, true)),
                w,
            );
        }
        if line.width() + dp(14.) > b.size.width {
            line = label(metric.label(values, true), w);
        }
        let extent = line.width() + dp(10.);
        let h = (text_dp(11.) + dp(7.)).min(b.size.height);
        let left = if x + dp(6.) + extent < b.right() {
            x + dp(6.)
        } else {
            (x - extent - dp(6.)).max(b.left() + dp(2.))
        };
        let origin = point(
            left,
            if inset {
                (b.bottom() - h - dp(2.)).max(b.top())
            } else {
                b.top() + dp(2.)
            },
        );
        w.paint_quad(
            fill(
                Bounds::new(origin, size(extent, h)),
                rgb(p.bg).opacity(0.94),
            )
            .corner_radii(dp(3.)),
        );
        let _ = line.paint(
            origin + point(dp(5.), px(0.)),
            h,
            TextAlign::Left,
            None,
            w,
            cx,
        );
    });
}

fn luminance(rgb: u32) -> f32 {
    // A single table for all chart captions. Most dark theme colors already
    // pass and only need the contrast check, including in large CPU grids.
    static LINEAR: std::sync::LazyLock<[f32; 256]> = std::sync::LazyLock::new(|| {
        std::array::from_fn(|i| {
            let v = i as f32 / 255.;
            if v <= 0.04045 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        })
    });
    let c = |n| LINEAR[((rgb >> n) & 255u32) as usize];
    0.2126 * c(16) + 0.7152 * c(8) + 0.0722 * c(0)
}

fn ink(color: u32, bg: u32) -> u32 {
    let l = luminance(bg);
    let to = if l > 0.179 { 0 } else { 255 };
    let mut result = color;
    for step in 1u32..=8 {
        let f = luminance(result);
        if (l.max(f) + 0.05) >= 5.5 * (l.min(f) + 0.05) {
            break;
        }
        let channel = |n: u32| -> u32 { (((color >> n) & 255u32) * (8 - step) + to * step) / 8u32 };
        result = channel(16) << 16 | channel(8) << 8 | channel(0);
    }
    result
}

pub(in crate::ui::tools) fn series(
    caption: String,
    detail: String,
    color: u32,
    height: f32,
    metric: Metric,
    points: Vec<Sample>,
) -> Div {
    series_power(caption, detail, color, height, metric, points, vec![])
}
pub(super) fn series_power(
    caption: String,
    detail: String,
    color: u32,
    height: f32,
    metric: Metric,
    points: Vec<Sample>,
    power: Vec<Option<f32>>,
) -> Div {
    debug_assert!(power.is_empty() || power.len() == points.len());
    let power_peak = peak_watts(&power);
    let latest = power.last().copied().flatten();
    let peak = metric.scale(&points);
    let p = palette();
    let guide = rgb(p.line).opacity(if p.bar == 0 { 0.76 } else { 0.55 });
    let bg = p.plot();
    // Give short plots the height of their caption too. Both arrangements
    // consume exactly the same outer space, including fractional UI scales.
    let inset = height < 144.;
    let plot = canvas(
        |b, w, _| w.insert_hitbox(b, HitboxBehavior::Normal),
        move |b, hit, w, cx| {
            let wpx = f32::from(b.size.width);
            let hpx = f32::from(b.size.height);
            if wpx < 2. || hpx < 2. || !b.intersects(&w.content_mask().bounds) {
                return;
            }
            let point_at = |x: f32, y: f32| b.origin + point(px(x * wpx), px(y * (hpx - 2.) + 1.));
            let mut lines = PathBuilder::stroke(px(1.));
            for i in 1..if hpx > 44. { 4 } else { 1 } {
                let y = i as f32 / 4.;
                lines.move_to(point_at(0., y));
                lines.line_to(point_at(1., y))
            }
            for i in 1..8 {
                let x = i as f32 / 8.;
                lines.move_to(point_at(x, 0.));
                lines.line_to(point_at(x, 1.))
            }
            if let Ok(path) = lines.build() {
                w.paint_path(path, guide)
            }
            for index in 0..2 {
                if index == 1 && !points.iter().any(|(_, (_, v))| *v > 0.) {
                    continue;
                }
                let mut curve = PathBuilder::stroke(px(if index == 0 { 1.65 } else { 1.1 }));
                let mut area = PathBuilder::fill();
                for (i, (_, (a, b))) in points.iter().enumerate() {
                    let val = if index == 0 { a } else { b };
                    let x = position(i, points.len());
                    let at = point_at(x, 1. - (val / peak).clamp(0., 1.));
                    if i == 0 {
                        curve.move_to(at);
                        area.move_to(point_at(x, 1.))
                    } else {
                        curve.line_to(at)
                    }
                    area.line_to(at)
                }
                if let [(_, (a, b))] = points.as_slice() {
                    let value = if index == 0 { a } else { b };
                    let at = point_at(1., 1. - (value / peak).clamp(0., 1.));
                    w.paint_quad(fill(
                        Bounds::new(at - point(dp(3.), dp(1.)), size(dp(3.), dp(2.))),
                        rgb(if index == 0 { color } else { SECONDARY }),
                    ));
                } else if points.len() > 1 {
                    area.line_to(point_at(1., 1.));
                    area.close();
                    if index == 0
                        && let Ok(path) = area.build()
                    {
                        w.paint_path(path, rgb(color).opacity(0.14))
                    }
                    if let Ok(path) = curve.build() {
                        w.paint_path(path, rgb(if index == 0 { color } else { SECONDARY }))
                    }
                }
            }
            if !power.is_empty() {
                let mut path = PathBuilder::stroke(px(1.55));
                let mut join = false;
                let mut visible = false;
                for (i, watts) in power.iter().enumerate() {
                    let Some(n) = watts else {
                        join = false;
                        continue;
                    };
                    let p = point_at(
                        position(i, power.len()),
                        1. - (n / power_peak).clamp(0., 1.),
                    );
                    if join {
                        path.line_to(p);
                        visible = true;
                    } else {
                        path.move_to(p);
                    }
                    join = true;
                }
                if visible && let Ok(shape) = path.build() {
                    w.paint_path(shape, rgb(power_color()))
                }
            }
            probe(
                b, hit, &points, metric, &power, power_peak, peak, color, inset, w, cx,
            );
        },
    )
    .w_full()
    .h(dp(if inset { height + 24. } else { height }))
    .bg(rgb(bg));
    // Mask only the glyph area. Grid lines, spikes and the hover probe stay
    // visible between the left title and the right-aligned values.
    let label = |text: String, color| {
        div()
            .min_w_0()
            .truncate()
            .text_size(text_dp(12.))
            .text_color(rgb(ink(color, bg)))
            .when(inset, |d| {
                d.px(dp(3.)).rounded(dp(2.)).bg(rgb(bg).opacity(0.89))
            })
            .child(text)
    };
    let header = row()
        .h(dp(24.))
        .gap(dp(if inset { 1. } else { 5. }))
        .when(inset, |d| d.absolute().left(dp(2.)).top_0().right(dp(2.)))
        .child(
            row()
                .flex_1()
                .overflow_hidden()
                .child(label(caption, p.text)),
        )
        .child(label(detail, color))
        .when_some(latest, |d, watts| {
            d.child(
                label(format!("{watts:.1} W"), power_color())
                    .flex_shrink_0()
                    .id(("plot-power", color as usize))
                    .tooltip(move |w, cx| {
                        gpui::component::tooltip::Tooltip::new(format!(
                            "Power scale 0–{power_peak:.0} W"
                        ))
                        .build(w, cx)
                    }),
            )
        });
    let tile = col().min_w_0().flex_1().relative();
    if inset {
        tile.child(plot).child(header)
    } else {
        tile.child(header).child(plot)
    }
}

#[::core::prelude::v1::test]
fn coordinates_match_only_actual_measurements() {
    assert_eq!(peak_watts(&[None, Some(15.), Some(44.)]), 50.);
    assert_eq!(peak_watts(&[None]), 5.);
    assert_eq!(sample_at(0.5, 0), None);
    assert_eq!(sample_at(0., 12), None);
    for n in [1, 2, 23, 24, 25, 90] {
        for i in 0..n {
            assert_eq!(sample_at(position(i, n), n), Some(i));
        }
        assert_eq!(sample_at(1., n), Some(n - 1));
    }
}

#[::core::prelude::v1::test]
fn captions_remain_readable_across_themes() {
    for bg in [
        0x111113, 0x222526, 0x000000, 0xffffff, 0xe4eaf0, 0x343642, 0x1d3440,
    ] {
        for fg in [
            CPU,
            MEM,
            IO,
            NET,
            dashboard::GPU,
            dashboard::VRAM,
            0xffb454,
            0xac600c,
            0x7f7f7f,
        ] {
            let (a, b) = (luminance(bg), luminance(ink(fg, bg)));
            assert!(
                (a.max(b) + 0.05) / (a.min(b) + 0.05) >= 5.49,
                "{fg:x} on {bg:x}"
            );
        }
    }
}
