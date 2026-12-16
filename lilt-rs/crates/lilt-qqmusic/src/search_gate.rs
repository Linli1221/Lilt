use std::time::{Duration, Instant};

use parking_lot::Mutex;

use crate::error::SearchCooldownError;

/// Paces one endpoint and account. Failures open a short circuit; another endpoint
/// remains available and a later request can try again.
#[derive(Debug)]
pub struct SearchGate {
    inner: Mutex<GateInner>,
}

#[derive(Debug)]
struct GateInner {
    interval: Duration,
    last: Option<Instant>,
    tokens: f64,
    until: Option<Instant>,
    strikes: u32,
    cause: String,
}

impl SearchGate {
    pub fn new(interval: Duration) -> Self {
        Self {
            inner: Mutex::new(GateInner {
                interval,
                last: None,
                tokens: 0.0,
                until: None,
                strikes: 0,
                cause: String::new(),
            }),
        }
    }

    pub fn reserve(&self, now: Instant) -> Result<Duration, SearchCooldownError> {
        let mut g = self.inner.lock();
        if let Some(until) = g.until {
            if now < until {
                return Err(SearchCooldownError {
                    retry_after: until - now,
                    cause: g.cause.clone(),
                });
            }
        }
        if g.interval.is_zero() {
            return Ok(Duration::ZERO);
        }
        if g.last.is_none() {
            g.tokens = 3.0;
            g.last = Some(now);
        }
        if let Some(last) = g.last {
            if now > last {
                let elapsed = (now - last).as_secs_f64();
                g.tokens = (g.tokens + elapsed / g.interval.as_secs_f64()).min(3.0);
                g.last = Some(now);
            }
        }
        if g.tokens >= 1.0 {
            g.tokens -= 1.0;
            return Ok(Duration::ZERO);
        }
        let wait_secs = (1.0 - g.tokens) * g.interval.as_secs_f64();
        Ok(Duration::from_secs_f64(wait_secs.max(0.0)))
    }

    pub fn failed(&self, now: Instant, cause: &str) {
        let mut g = self.inner.lock();
        g.strikes = (g.strikes + 1).min(3);
        let cooldown = Duration::from_secs(6u64 << (g.strikes - 1));
        g.until = Some(now + cooldown);
        g.tokens = 0.0;
        g.last = Some(now);
        g.cause = cause.to_string();
    }

    pub fn succeeded(&self, now: Instant) {
        let mut g = self.inner.lock();
        // A request already in flight when another failed cannot end its active cooldown.
        if let Some(until) = g.until {
            if now < until {
                return;
            }
        }
        g.strikes = 0;
        g.until = None;
        g.cause.clear();
    }
}
