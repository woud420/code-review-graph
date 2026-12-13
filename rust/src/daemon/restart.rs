use crate::config::env_float;
use std::time::{Duration, Instant};

pub(super) struct Policy {
    base: f64,
    maximum: f64,
    healthy_after: f64,
}

impl Policy {
    pub(super) fn load() -> Self {
        Self {
            base: env_float("CRG_RESTART_BACKOFF", 30.0),
            maximum: env_float("CRG_RESTART_BACKOFF_MAX", 900.0),
            healthy_after: env_float("CRG_RESTART_HEALTHY_AFTER", 600.0),
        }
    }
}

#[derive(Default)]
pub(super) struct Backoff {
    last_attempt: Option<Instant>,
    attempts: u64,
    delay: f64,
}

impl Backoff {
    // The first restart is immediate. Each delay gates the *next* retry.
    pub(super) fn retry(
        &mut self,
        policy: &Policy,
        now: Instant,
        uptime: Option<Duration>,
    ) -> Option<(u64, f64)> {
        if uptime.is_some_and(|duration| duration.as_secs_f64() >= policy.healthy_after) {
            self.attempts = 0;
        }
        if self
            .last_attempt
            .is_some_and(|last| now.duration_since(last).as_secs_f64() < self.delay)
        {
            return None;
        }
        let delay = if self.attempts == 0 {
            policy.base
        } else {
            self.delay * 2.0
        };
        self.attempts += 1;
        self.delay = delay.min(policy.maximum);
        self.last_attempt = Some(now);
        Some((self.attempts, self.delay))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_another_crash_waits_and_a_healthy_run_resets_the_delay() {
        let policy = Policy {
            base: 1.5,
            maximum: 5.,
            healthy_after: 10.,
        };
        let now = Instant::now();
        let after = |seconds| now + Duration::from_secs_f64(seconds);
        let mut backoff = Backoff::default();
        assert_eq!(
            backoff.retry(&policy, now, Some(Duration::ZERO)),
            Some((1, 1.5))
        );
        assert_eq!(
            backoff.retry(&policy, after(1.), Some(Duration::from_secs(1))),
            None
        );
        assert_eq!(backoff.retry(&policy, after(1.5), None), Some((2, 3.)));
        assert_eq!(backoff.retry(&policy, after(4.), None), None);
        assert_eq!(backoff.retry(&policy, after(4.5), None), Some((3, 5.)));
        assert_eq!(backoff.retry(&policy, after(9.5), None), Some((4, 5.)));
        assert_eq!(
            backoff.retry(&policy, after(19.5), Some(Duration::from_secs(10))),
            Some((1, 1.5))
        );
    }
}
