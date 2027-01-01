//! One metadata request at a time. Meter elapsed service time, including
//! readdir stalls, rather than assuming a fixed link speed. Never issue a
//! probe or transfer file payloads to measure throughput.
use super::*;

pub(super) struct Pace {
    network: bool,
    latency: f64,
    baseline: f64,
    debt: Duration,
}
impl Pace {
    pub fn new(network: bool) -> Self {
        Self {
            network,
            latency: 0.,
            baseline: 0.,
            debt: Duration::ZERO,
        }
    }
    fn charge(&mut self, cost: Duration) -> Duration {
        let us = cost.as_secs_f64() * 1e6;
        if self.baseline == 0. {
            self.baseline = us.max(1.);
            self.latency = self.baseline;
        }
        // Track the usual round trip, back off quickly on queueing and
        // recover gradually. The floor limits bursts on a warm server cache.
        self.latency += (us - self.latency) * if us > self.latency { 0.25 } else { 0.06 };
        self.baseline = (self.baseline * 1.001).min(self.latency).max(1.);
        let pressure = (self.latency / self.baseline - 1.).clamp(0., 3.) / 3.;
        let (floor, fraction) = if self.network {
            (400., 0.45 + pressure * 1.1)
        } else {
            (125., 0.20 + pressure * 0.55)
        };
        let idle = (floor - us).max(us * fraction).clamp(0., 500_000.);
        Duration::from_micros(idle as u64)
    }
    pub fn account(&mut self, cost: Duration) {
        let charge = self.charge(cost);
        self.debt += charge;
        // Amortise scheduler overhead but never build a long request burst.
        if self.debt >= Duration::from_millis(6) {
            std::thread::sleep(self.debt);
            self.debt = Duration::ZERO;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn responds_to_congestion_and_recovers_without_a_bandwidth_probe() {
        let mut link = Pace::new(true);
        let fast = Duration::from_micros(100);
        let normal = link.charge(fast);
        assert!(normal > Pace::new(false).charge(fast));
        let slow = Duration::from_millis(25);
        assert!(link.charge(slow) > slow);
        assert!(link.charge(Duration::from_secs(30)) <= Duration::from_millis(500));
        for _ in 0..300 {
            link.charge(fast);
        }
        assert_eq!(link.charge(fast), normal);
    }
}
