//! Fair admission is per server and model. A team owns a permit for exactly
//! one participant call. It never holds one over a tool, approval, or peer.
use super::*;
use hephaestus_protocol::{TeamLimits, TeamLink, TeamStats};
use std::{
    collections::VecDeque,
    sync::{Condvar, Mutex},
    time::Duration,
};

pub(crate) fn valid(limits: TeamLimits) -> bool {
    (4..=48).contains(&limits.max_calls)
        && (1..=4).contains(&limits.slots)
        && limits.max_tokens != Some(0)
        && limits
            .max_seconds
            .is_none_or(|s| s > 0 && s.checked_mul(1000).is_some())
}

#[derive(Default)]
struct Queue {
    active: u32,
    pending: VecDeque<u64>,
}

#[derive(Default)]
struct State {
    slots: u32,
    ticket: u64,
    queues: BTreeMap<String, Queue>,
}

#[derive(Default)]
pub(crate) struct ModelSlots {
    state: Mutex<State>,
    changed: Condvar,
}

pub(super) struct Permit<'a> {
    pool: &'a ModelSlots,
    model: &'a str,
}

impl ModelSlots {
    pub(crate) fn set_limit(&self, slots: u32) {
        self.state.lock().unwrap().slots = slots;
        self.changed.notify_all();
    }

    pub(super) fn acquire<'a>(
        &'a self,
        model: &'a str,
        stop: &TurnInterrupt,
        waiting: impl FnOnce(),
    ) -> Result<Permit<'a>, String> {
        let mut state = self.state.lock().unwrap();
        let ticket = state.ticket;
        state.ticket += 1;
        state
            .queues
            .entry(model.into())
            .or_default()
            .pending
            .push_back(ticket);
        let mut publish = Some(waiting);
        loop {
            let slots = state.slots.max(1);
            let queue = state.queues.get_mut(model).expect("pending model");
            if stop.requested() {
                queue.pending.retain(|t| *t != ticket);
                if queue.active == 0 && queue.pending.is_empty() {
                    state.queues.remove(model);
                }
                self.changed.notify_all();
                return Err("Team stopped.".into());
            }
            if queue.active < slots && queue.pending.front() == Some(&ticket) {
                queue.pending.pop_front();
                queue.active += 1;
                self.changed.notify_all();
                return Ok(Permit { pool: self, model });
            }
            if let Some(notify) = publish.take() {
                // Never call the server's progress writer under the admission lock.
                drop(state);
                notify();
                state = self.state.lock().unwrap();
            } else {
                // A queued Stop otherwise waits for an unrelated, potentially very
                // slow Ollama call to return. Only cancellation needs polling.
                state = self
                    .changed
                    .wait_timeout(state, Duration::from_millis(50))
                    .unwrap()
                    .0;
            }
        }
    }
}

impl Drop for Permit<'_> {
    fn drop(&mut self) {
        let mut state = self.pool.state.lock().unwrap();
        let queue = state.queues.get_mut(self.model).expect("admitted model");
        queue.active -= 1;
        if queue.active == 0 && queue.pending.is_empty() {
            state.queues.remove(self.model);
        }
        self.pool.changed.notify_all();
    }
}

pub(super) fn start(limits: TeamLimits, continuation: Option<TeamLink>) -> TeamStats {
    TeamStats {
        limits,
        continuation,
        calls: 0,
        tools: 0,
        tokens: Some(0),
        active_ms: 0,
        waiting: false,
        blocked: None,
    }
}

pub(super) fn record(stats: &mut TeamStats, elapsed: Duration, usage: Option<Usage>) {
    stats.active_ms = stats
        .active_ms
        .saturating_add(elapsed.as_millis().try_into().unwrap_or(u32::MAX));
    stats.tokens = stats.tokens.zip(usage).map(|(total, u)| {
        total.saturating_add(
            u.input
                .saturating_add(u.output)
                .try_into()
                .unwrap_or(u32::MAX),
        )
    });
}

// A provider reports tokens only after responding. An admitted request can
// cross a threshold. Never dispatch a further operation on that response.
pub(super) fn check(stats: &mut TeamStats, model_call: bool) -> Result<(), String> {
    let limits = stats.limits;
    let reason = if model_call && stats.calls >= limits.max_calls {
        "Team model call limit reached."
    } else if limits.max_tokens.is_some() && stats.tokens.is_none() {
        "The model did not report token usage. The team stopped at the configured token guard."
    } else if limits
        .max_tokens
        .zip(stats.tokens)
        .is_some_and(|(limit, n)| n >= limit)
    {
        "Team token limit reached."
    } else if limits
        .max_seconds
        .is_some_and(|s| stats.active_ms >= s.saturating_mul(1000))
    {
        "Team model time limit reached."
    } else {
        return Ok(());
    };
    stats.blocked = Some(reason.into());
    Err(reason.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limits_apply_between_requests_and_missing_usage_is_not_free() {
        let mut stats = start(
            TeamLimits {
                max_calls: 4,
                max_tokens: Some(20),
                max_seconds: Some(5),
                slots: 1,
            },
            None,
        );
        stats.calls = 4;
        assert!(check(&mut stats, true).is_err());
        stats.calls = 1;
        record(
            &mut stats,
            Duration::from_millis(7),
            Some(Usage {
                input: 12,
                output: 8,
                cache_read: 0,
                cache_write: 0,
            }),
        );
        assert_eq!(stats.tokens, Some(20));
        assert!(check(&mut stats, false).is_err());
        record(&mut stats, Duration::ZERO, None);
        assert!(
            check(&mut stats, true)
                .unwrap_err()
                .contains("did not report")
        );
        stats.limits.max_tokens = None;
        assert!(check(&mut stats, true).is_ok());
        record(&mut stats, Duration::from_secs(5), None);
        assert!(check(&mut stats, true).unwrap_err().contains("time"));
    }

    #[test]
    fn queued_calls_are_admitted_in_order_and_the_limit_can_change_live() {
        let pool = ModelSlots::default();
        pool.set_limit(1);
        let stop = TurnInterrupt::default();
        let held = pool.acquire("local", &stop, || panic!()).unwrap();
        std::thread::scope(|scope| {
            let (started, queue) = std::sync::mpsc::channel();
            let (admitted, order) = std::sync::mpsc::channel();
            for number in 0..3 {
                let (pool, stop, started, admitted) =
                    (&pool, &stop, started.clone(), admitted.clone());
                scope.spawn(move || {
                    let _permit = pool
                        .acquire("local", stop, || started.send(number).unwrap())
                        .unwrap();
                    admitted.send(number).unwrap();
                });
                assert_eq!(queue.recv().unwrap(), number);
            }
            // Opening one more slot must release all three in FIFO order,
            // even while the original model call is still running.
            pool.set_limit(2);
            for n in 0..3 {
                assert_eq!(order.recv().unwrap(), n);
            }
        });
        drop(held);
        assert!(pool.state.lock().unwrap().queues.is_empty());
    }

    #[test]
    fn stopped_waiter_releases_its_place_and_other_models_can_proceed() {
        let pool = ModelSlots::default();
        let stop = TurnInterrupt::default();
        let held = pool.acquire("a", &stop, || panic!()).unwrap();
        let waiter = TurnInterrupt::default();
        assert!(
            pool.acquire("a", &waiter, || {
                waiter.request();
            })
            .is_err()
        );
        let other = pool.acquire("b", &stop, || panic!()).unwrap();
        drop((held, other));
        let again = pool.acquire("a", &stop, || panic!()).unwrap();
        pool.set_limit(2);
        let second = pool.acquire("a", &stop, || panic!()).unwrap();
        drop((again, second));
        assert!(pool.state.lock().unwrap().queues.is_empty());
    }
}
