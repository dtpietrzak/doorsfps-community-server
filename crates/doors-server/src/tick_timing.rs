//! Tick-duration histogram for the room loop: fixed 50 µs buckets up to
//! 50 ms (one overflow bucket past that), so recording is one increment and
//! a percentile is one scan of 1 001 counters at the 2 Hz status update.

use serde::Serialize;
use std::time::Duration;

const BUCKET_US: u64 = 50;
const BUCKETS: usize = 1_001;

#[derive(Clone)]
pub struct TickHistogram {
    counts: Box<[u32; BUCKETS]>,
    total: u64,
}

impl Default for TickHistogram {
    fn default() -> Self {
        Self { counts: Box::new([0; BUCKETS]), total: 0 }
    }
}

impl TickHistogram {
    pub fn record(&mut self, elapsed_us: u64) {
        let i = ((elapsed_us / BUCKET_US) as usize).min(BUCKETS - 1);
        self.counts[i] = self.counts[i].saturating_add(1);
        self.total += 1;
    }

    pub fn count(&self) -> u64 {
        self.total
    }

    /// Upper edge (µs) of the bucket holding quantile `q` (0..=1); 0 when
    /// empty. The overflow bucket reports its lower edge (50 ms).
    pub fn quantile_us(&self, q: f64) -> u64 {
        if self.total == 0 {
            return 0;
        }
        let rank = ((q.clamp(0.0, 1.0) * self.total as f64).ceil() as u64).max(1);
        let mut seen = 0u64;
        for (i, c) in self.counts.iter().enumerate() {
            seen += u64::from(*c);
            if seen >= rank {
                return if i == BUCKETS - 1 { i as u64 * BUCKET_US } else { (i as u64 + 1) * BUCKET_US };
            }
        }
        (BUCKETS as u64 - 1) * BUCKET_US
    }
}

/// Ring of recent per-tick durations: RMS over ~1 s, peak over ~30 s.
struct Window {
    ms: Vec<f64>,
    write: usize,
    last: f64,
}

impl Window {
    fn new(len: usize) -> Self {
        Self { ms: Vec::with_capacity(len), write: 0, last: 0.0 }
    }

    fn record(&mut self, ms: f64) {
        self.last = ms;
        if self.ms.len() < self.ms.capacity() {
            self.ms.push(ms);
        } else {
            self.ms[self.write] = ms;
        }
        self.write = (self.write + 1) % self.ms.capacity();
    }

    /// `(rms of the newest `recent` samples, peak of the whole ring)`.
    fn rms_and_peak(&self, recent: usize) -> (f64, f64) {
        let take = recent.min(self.ms.len());
        if take == 0 {
            return (0.0, 0.0);
        }
        let cap = self.ms.capacity();
        let sum_sq: f64 = (1..=take)
            .map(|back| self.ms[(self.write + cap - back) % cap].powi(2))
            .sum();
        let peak = self.ms.iter().copied().fold(0.0, f64::max);
        ((sum_sq / take as f64).sqrt(), peak)
    }
}

/// Time one tick spent in each named phase. `sim` is whatever is left.
#[derive(Debug, Clone, Copy, Default)]
pub struct TickPhaseTimes {
    pub bots: Duration,
    pub heatmap: Duration,
    pub scores: Duration,
    pub emit: Duration,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PhaseBucketStatus {
    pub last_ms: f64,
    pub avg_ms: f64,
    pub peak_ms: f64,
    pub avg_load: f64,
    pub peak_load: f64,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct TickPhasesStatus {
    pub bots: PhaseBucketStatus,
    pub sim: PhaseBucketStatus,
    pub heatmap: PhaseBucketStatus,
    pub scores: PhaseBucketStatus,
    pub emit: PhaseBucketStatus,
}

/// `/api/status` `tickTiming`. Loads are time over the full tick budget.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TickTimingStatus {
    pub tick_hz: u32,
    pub budget_ms: f64,
    pub avg_ms: f64,
    pub peak_ms: f64,
    pub avg_load: f64,
    pub peak_load: f64,
    pub samples1s: usize,
    pub samples30s: usize,
    pub phases: TickPhasesStatus,
}

pub struct TickTiming {
    tick_hz: u32,
    total: Window,
    /// bots, sim, heatmap, scores, emit.
    phases: [Window; 5],
}

impl TickTiming {
    pub fn new(tick_hz: u32) -> Self {
        let len = tick_hz.max(1) as usize * 30;
        Self {
            tick_hz: tick_hz.max(1),
            total: Window::new(len),
            phases: std::array::from_fn(|_| Window::new(len)),
        }
    }

    pub fn record(&mut self, total: Duration, spent: TickPhaseTimes) {
        let sim = total.saturating_sub(spent.bots + spent.heatmap + spent.scores + spent.emit);
        self.total.record(total.as_secs_f64() * 1000.0);
        let samples = [spent.bots, sim, spent.heatmap, spent.scores, spent.emit];
        for (window, d) in self.phases.iter_mut().zip(samples) {
            window.record(d.as_secs_f64() * 1000.0);
        }
    }

    pub fn snapshot(&self) -> TickTimingStatus {
        let hz = self.tick_hz as usize;
        let budget_ms = 1000.0 / f64::from(self.tick_hz);
        let bucket = |w: &Window| {
            let (avg_ms, peak_ms) = w.rms_and_peak(hz);
            PhaseBucketStatus {
                last_ms: w.last,
                avg_ms,
                peak_ms,
                avg_load: avg_ms / budget_ms,
                peak_load: peak_ms / budget_ms,
            }
        };
        let total = bucket(&self.total);
        let [bots, sim, heatmap, scores, emit] = std::array::from_fn(|i| bucket(&self.phases[i]));
        TickTimingStatus {
            tick_hz: self.tick_hz,
            budget_ms,
            avg_ms: total.avg_ms,
            peak_ms: total.peak_ms,
            avg_load: total.avg_load,
            peak_load: total.peak_load,
            samples1s: self.total.ms.len().min(hz),
            samples30s: self.total.ms.len(),
            phases: TickPhasesStatus { bots, sim, heatmap, scores, emit },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rolling_stats_cover_one_second_and_thirty() {
        let ms = Duration::from_millis;
        let mut t = TickTiming::new(10);
        // One slow tick, then enough fast ones to push it out of the 1 s RMS.
        t.record(ms(40), TickPhaseTimes::default());
        for _ in 0..10 {
            t.record(ms(5), TickPhaseTimes { bots: ms(2), emit: ms(1), ..Default::default() });
        }
        let s = t.snapshot();
        assert!((s.avg_ms - 5.0).abs() < 1e-9);
        assert!((s.peak_ms - 40.0).abs() < 1e-9);
        assert!((s.avg_load - 0.05).abs() < 1e-9);
        assert!((s.phases.sim.last_ms - 2.0).abs() < 1e-9);
        assert_eq!((s.samples1s, s.samples30s), (10, 11));
        // 300 samples later the slow tick has left the 30 s peak too.
        for _ in 0..300 {
            t.record(ms(5), TickPhaseTimes::default());
        }
        assert!((t.snapshot().peak_ms - 5.0).abs() < 1e-9);
    }

    #[test]
    fn quantiles_land_on_bucket_upper_edges() {
        let mut h = TickHistogram::default();
        assert_eq!(h.quantile_us(0.99), 0);
        for _ in 0..990 {
            h.record(120);
        }
        for _ in 0..10 {
            h.record(9_000);
        }
        assert_eq!(h.count(), 1_000);
        assert_eq!(h.quantile_us(0.5), 150);
        assert_eq!(h.quantile_us(0.99), 150);
        assert_eq!(h.quantile_us(0.995), 9_050);
        h.record(10_000_000);
        assert_eq!(h.quantile_us(1.0), 50_000);
    }
}
