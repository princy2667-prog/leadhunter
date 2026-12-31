//! Crawl politeness, ported from Scrapy's ideas (BSD-3-Clause):
//! AutoThrottle (delay follows server latency, with jitter) and retries with backoff.

use std::future::Future;
use std::sync::Mutex;
use std::time::Duration;

use anyhow::Result;
use rand::Rng;
use tokio::time::Instant;

use super::ports::Blocked;

/// Spaces requests to one site. All workers share it, so the gap holds across parallel pages.
pub struct Throttle {
    state: Mutex<State>,
    min: f64,
    max: f64,
    target_concurrency: f64,
    jitter: f64,
}

struct State {
    delay: f64,
    next_at: Instant,
}

impl Throttle {
    /// `start`, `min`, `max` in seconds; `target_concurrency` = requests the site should handle at once.
    pub fn new(start: f64, min: f64, max: f64, target_concurrency: f64) -> Self {
        Self {
            state: Mutex::new(State { delay: start.clamp(min, max), next_at: Instant::now() }),
            min,
            max,
            target_concurrency: target_concurrency.max(1.0),
            jitter: 0.5,
        }
    }

    pub fn delay(&self) -> Duration {
        Duration::from_secs_f64(self.state.lock().unwrap().delay)
    }

    /// Waits for this request's turn: the previous slot plus the current delay, ±50% jitter.
    pub async fn wait(&self) {
        let start = {
            let mut s = self.state.lock().unwrap();
            let start = s.next_at.max(Instant::now());
            let factor = rand::thread_rng().gen_range((1.0 - self.jitter)..=(1.0 + self.jitter));
            s.next_at = start + Duration::from_secs_f64(s.delay * factor);
            start
        };
        tokio::time::sleep_until(start).await;
    }

    /// Feeds back how long a request took and whether it worked.
    pub fn record(&self, latency: Duration, ok: bool) {
        let mut s = self.state.lock().unwrap();
        s.delay = adjust_delay(s.delay, latency.as_secs_f64(), ok, self.min, self.max, self.target_concurrency);
    }
}

/// Scrapy's AutoThrottle rule: aim for `latency / target_concurrency`, move halfway there,
/// never below the target, kept within [min, max]; a failure may raise the delay but never lower it.
pub fn adjust_delay(old: f64, latency: f64, ok: bool, min: f64, max: f64, target_concurrency: f64) -> f64 {
    let target = latency / target_concurrency;
    let new = ((old + target) / 2.0).max(target).clamp(min, max);
    if !ok && new <= old {
        old
    } else {
        new
    }
}

/// True for errors that are worth a retry: anything but a slow-server timeout
/// (it would just time out again) or a [`Blocked`] page.
pub fn is_transient(e: &anyhow::Error) -> bool {
    e.downcast_ref::<Blocked>().is_none() && !format!("{e:#}").contains("timed out")
}

/// Runs `op`, retrying up to `retries` more times with doubling pauses from `backoff`,
/// as long as `retry_if` accepts the error. A [`Blocked`] error is never retried:
/// retrying a CAPTCHA only makes it worse. Returns the result and how many retries were used.
pub async fn with_retries<T, F, Fut>(
    retries: u32,
    backoff: Duration,
    retry_if: fn(&anyhow::Error) -> bool,
    mut op: F,
) -> (Result<T>, u32)
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<T>>,
{
    let mut used = 0;
    loop {
        match op().await {
            Ok(v) => return (Ok(v), used),
            Err(e) if used >= retries || e.downcast_ref::<Blocked>().is_some() || !retry_if(&e) => return (Err(e), used),
            Err(e) => {
                tracing::info!(attempt = used + 1, "retrying after error: {e:#}");
                tokio::time::sleep(backoff * 2u32.pow(used)).await;
                used += 1;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU32, Ordering};

    use anyhow::{anyhow, bail};

    use super::*;

    #[test]
    fn delay_moves_halfway_towards_latency_per_slot() {
        // 6s latency, 3 parallel pages: target 2s; from 1s → max(2, 1.5) = 2s.
        assert_eq!(adjust_delay(1.0, 6.0, true, 0.5, 20.0, 3.0), 2.0);
        // Fast responses lower the delay gradually: (4 + 1) / 2 = 2.5s.
        assert_eq!(adjust_delay(4.0, 3.0, true, 0.5, 20.0, 3.0), 2.5);
    }

    #[test]
    fn delay_stays_within_bounds() {
        assert_eq!(adjust_delay(1.0, 300.0, true, 0.5, 20.0, 1.0), 20.0);
        assert_eq!(adjust_delay(1.0, 0.0, true, 0.8, 20.0, 1.0), 0.8);
    }

    #[test]
    fn failures_never_lower_the_delay() {
        assert_eq!(adjust_delay(4.0, 1.0, false, 0.5, 20.0, 1.0), 4.0);
        assert_eq!(adjust_delay(1.0, 9.0, false, 0.5, 20.0, 1.0), 9.0);
    }

    #[tokio::test(start_paused = true)]
    async fn throttle_spaces_parallel_requests() {
        let t = Throttle::new(2.0, 1.0, 10.0, 1.0);
        let began = Instant::now();
        t.wait().await;
        t.wait().await;
        t.wait().await;
        // Two gaps of 2s ± 50% each.
        let waited = began.elapsed().as_secs_f64();
        assert!((2.0..=6.0).contains(&waited), "waited {waited}");
    }

    #[tokio::test(start_paused = true)]
    async fn retries_until_success() {
        let calls = AtomicU32::new(0);
        let (result, used) = with_retries(2, Duration::from_secs(1), |_| true, || async {
            if calls.fetch_add(1, Ordering::SeqCst) < 2 {
                bail!("flaky")
            }
            Ok(7)
        })
        .await;
        assert_eq!((result.unwrap(), used), (7, 2));
    }

    #[tokio::test(start_paused = true)]
    async fn gives_up_after_retries_and_never_retries_blocked() {
        let calls = AtomicU32::new(0);
        let (result, used) = with_retries(2, Duration::from_secs(1), |_| true, || async {
            calls.fetch_add(1, Ordering::SeqCst);
            Err::<(), _>(anyhow!("down"))
        })
        .await;
        assert!(result.is_err());
        assert_eq!((used, calls.load(Ordering::SeqCst)), (2, 3));

        calls.store(0, Ordering::SeqCst);
        let (result, used) = with_retries(2, Duration::from_secs(1), |_| true, || async {
            calls.fetch_add(1, Ordering::SeqCst);
            Err::<(), _>(Blocked("captcha".into()).into())
        })
        .await;
        assert!(result.unwrap_err().downcast_ref::<Blocked>().is_some());
        assert_eq!((used, calls.load(Ordering::SeqCst)), (0, 1));
    }

    #[tokio::test(start_paused = true)]
    async fn timeouts_are_not_transient() {
        assert!(is_transient(&anyhow!("connection reset")));
        assert!(!is_transient(&anyhow!("timed out after 25s loading x")));
        assert!(!is_transient(&Blocked("captcha".into()).into()));
        let calls = AtomicU32::new(0);
        let (_, used) = with_retries(2, Duration::from_secs(1), is_transient, || async {
            calls.fetch_add(1, Ordering::SeqCst);
            Err::<(), _>(anyhow!("timed out after 25s"))
        })
        .await;
        assert_eq!((used, calls.load(Ordering::SeqCst)), (0, 1));
    }
}
