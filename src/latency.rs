/// Fixed-capacity ring buffer for tracking RTT latency percentiles (p50, p95, p99)
/// without unbounded memory growth.
pub struct LatencyTracker {
    samples_us: Vec<u64>,
    capacity: usize,
    cursor: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LatencyStats {
    pub count: usize,
    pub min_us: u64,
    pub p50_us: u64,
    pub p95_us: u64,
    pub p99_us: u64,
    pub max_us: u64,
}

impl LatencyStats {
    pub fn p50_ms(self) -> f64 {
        self.p50_us as f64 / 1000.0
    }

    pub fn p95_ms(self) -> f64 {
        self.p95_us as f64 / 1000.0
    }

    pub fn p99_ms(self) -> f64 {
        self.p99_us as f64 / 1000.0
    }
}

impl LatencyTracker {
    pub fn new(capacity: usize) -> Self {
        let cap = capacity.max(1);
        Self {
            samples_us: Vec::with_capacity(cap),
            capacity: cap,
            cursor: 0,
        }
    }

    pub fn record_us(&mut self, rtt_us: u64) {
        if self.samples_us.len() < self.capacity {
            self.samples_us.push(rtt_us);
        } else {
            self.samples_us[self.cursor] = rtt_us;
            self.cursor = (self.cursor + 1) % self.capacity;
        }
    }

    pub fn stats(&self) -> Option<LatencyStats> {
        if self.samples_us.is_empty() {
            return None;
        }
        let mut sorted = self.samples_us.clone();
        sorted.sort_unstable();
        let len = sorted.len();

        let percentile = |p: usize| -> u64 {
            let idx = (len.saturating_sub(1) * p) / 100;
            sorted[idx]
        };

        Some(LatencyStats {
            count: len,
            min_us: sorted[0],
            p50_us: percentile(50),
            p95_us: percentile(95),
            p99_us: percentile(99),
            max_us: sorted[len - 1],
        })
    }
}

impl std::fmt::Display for LatencyStats {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "RTT (n={}): p50={:.2}ms | p95={:.2}ms | p99={:.2}ms | min={:.2}ms | max={:.2}ms (1-way ~{:.2}ms)",
            self.count,
            self.p50_us as f64 / 1000.0,
            self.p95_us as f64 / 1000.0,
            self.p99_us as f64 / 1000.0,
            self.min_us as f64 / 1000.0,
            self.max_us as f64 / 1000.0,
            (self.p50_us as f64 / 2000.0),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_tracker_returns_none() {
        let tracker = LatencyTracker::new(64);
        assert!(tracker.stats().is_none());
    }

    #[test]
    fn computes_percentiles_and_overwrites_ring_buffer() {
        let mut tracker = LatencyTracker::new(5);
        for v in [1000, 2000, 3000, 4000, 5000] {
            tracker.record_us(v);
        }
        let stats = tracker.stats().expect("has samples");
        assert_eq!(stats.count, 5);
        assert_eq!(stats.min_us, 1000);
        assert_eq!(stats.p50_us, 3000);
        assert_eq!(stats.max_us, 5000);

        // Overwrite oldest (1000) with 6000
        tracker.record_us(6000);
        let stats2 = tracker.stats().expect("has samples");
        assert_eq!(stats2.count, 5);
        assert_eq!(stats2.min_us, 2000);
        assert_eq!(stats2.max_us, 6000);
    }
}
