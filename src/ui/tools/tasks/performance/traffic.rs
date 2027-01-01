//! A small history of active socket owners only. Data is keyed by start
//! time as well as PID. Interface totals remain available without SOCK_DIAG.
use super::*;
const RX: u32 = 0x50bf9b;
const TX: u32 = 0x62abee;

impl History {
    pub(in crate::ui::tools::tasks) fn network_graphs(
        &self,
        width: f32,
        height: f32,
        owner: Option<Identity>,
    ) -> Div {
        let mut top = row().gap_1().flex_shrink_0().px_1().py_1();
        let height = (height * 0.19 - 24.).clamp(40., 145.);
        let prefix = if owner.is_some() {
            "TCP "
        } else if width > 526. {
            "All interfaces   "
        } else {
            ""
        };
        let rates = |tick: &Tick| -> Option<[u64; 2]> {
            if let Some(id) = owner {
                return tick.owners.get(&id).copied();
            }
            Some(tick.net_total)
        };
        let now = self.0.back().and_then(rates);
        if owner.is_some() && now.is_none() {
            return top.child(small("Waiting for TCP counters"));
        }
        if width < 384. {
            let [a, b] = now.unwrap_or_default();
            return top.child(self.chart(
                format!("{prefix}Traffic"),
                format!("↓ {}/s  ↑ {}/s", bytes(a), bytes(b)),
                RX,
                height,
                Metric::Throughput,
                |t| rates(t).map(|[a, b]| (a as f32, b as f32)),
            ));
        }
        for (i, title, color) in [(0, "Download", RX), (1, "Upload", TX)] {
            let label = now.map_or_else(|| "—".into(), |v| format!("{}/s", bytes(v[i])));
            top = top.child(self.chart(
                format!("{prefix}{title}"),
                label,
                color,
                height,
                Metric::Throughput,
                |t| rates(t).map(|v| (v[i] as f32, 0.)),
            ));
        }
        top
    }
    pub(in crate::ui::tools::tasks) fn spark(&self, id: Option<Identity>) -> Div {
        let mut samples = Vec::with_capacity(self.0.len().min(44));
        let mut peak = 1024.;
        for tick in self.0.iter().rev().take(44) {
            let Some(pair) = id.and_then(|id| tick.owners.get(&id)) else {
                break;
            };
            peak = f32::max(peak, pair[0].max(pair[1]) as f32);
            samples.push(*pair);
        }
        let chart = canvas(
            |_, _, _| (),
            move |b, _, w, _| {
                if samples.is_empty() {
                    return;
                }
                let dx = f32::from(b.size.width) / 44.;
                let h = f32::from(b.size.height) * 0.46;
                for (i, color, sign) in [(0, RX, -1.), (1, TX, 1.)] {
                    let mut line = PathBuilder::stroke(px(1.35));
                    for (j, pair) in samples.iter().enumerate() {
                        let p = b.origin
                            + point(
                                px((43 - j) as f32 * dx),
                                px(h + 1. + sign * (pair[i] as f32 / peak) * h),
                            );
                        if j == 0 {
                            line.move_to(p);
                        } else {
                            line.line_to(p);
                        }
                    }
                    if let Ok(path) = line.build() {
                        w.paint_path(path, rgb(color));
                    }
                }
            },
        )
        .size_full();
        div()
            .w(dp(100.))
            .h(dp(24.))
            .bg(rgb(palette().plot()))
            .rounded_sm()
            .child(chart)
    }
}
