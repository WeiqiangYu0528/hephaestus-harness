//! The only way `core` writes (core spec §3.1). `server` implements [`EventSink`] over
//! `SessionStore`, which is what puts every turn event through the same transaction and
//! subscriber fan-out as a client's `log/append` (server spec §6.2). `core` holds no
//! `EventLog` of its own and mints no `Seq` — every append, and every read of the
//! model-visible context, goes through this trait.

use std::time::Duration;

use hephaestus_events::{
    AppendError, BlobHash, BlobSource, EventBody, EventLog, ModelContext, Seq, SessionId,
    SurfaceRange, SystemPrompt, Timestamp, project, project_for_summary,
};

/// The only way `core` writes. `server` implements this over `SessionStore`, which is what
/// puts every turn event through the same transaction and subscriber fan-out as a client's
/// `log/append` (server spec §6.2).
pub trait EventSink {
    /// Mints the `Seq` and persists. Mirrors `SessionStore::append` for one draft.
    fn append(&mut self, at: Timestamp, body: EventBody) -> Result<Seq, SinkError>;

    /// One transaction. Used wherever the log would otherwise be briefly inconsistent —
    /// the turn frame, a batch of synthetic results.
    ///
    /// ALL OR NOTHING: on `SinkError::Invariant` the log is left exactly as it was, with no
    /// prefix of drafts partially applied. The one exception is
    /// `SinkError::Storage { kind: Poisoned }`, where the in-memory log may be ahead of disk
    /// — that is what poisoning means. `core` must not continue the turn in that case; the
    /// session has to be reloaded to converge.
    fn append_batch(&mut self, drafts: &[(Timestamp, EventBody)]) -> Result<Vec<Seq>, SinkError>;

    /// The projection `providers::Provider::shape` consumes. Re-projected from the durable
    /// log every call — `core` must never cache a context across appends.
    fn context(&self) -> Result<ModelContext, SinkError>;

    /// The narrowed projection compaction's tier 2 shapes its summarization request from
    /// (compaction.md §4.5, compaction-plan.md Task 7 — **the one new `EventSink` method this
    /// whole compaction plan adds**). In the exact shape of [`EventSink::context`] beside it:
    /// re-projected every call, never cached. Returns a `ModelContext`, never raw events —
    /// `core` still cannot read a `JournalEvent` through this seam, honouring todo.md §5.4's
    /// explicit request not to widen this trait for todo while widening it here for
    /// compaction's own reason. `server` implements this over `SessionStore` by calling
    /// `events::project_for_summary`.
    fn summary_context(
        &self,
        range: SurfaceRange,
        prompt: SystemPrompt,
    ) -> Result<ModelContext, SinkError>;

    /// The blob resolver `providers::Provider::shape` uses to turn a `ContentBlock::Image`'s
    /// hash into bytes it can put on the wire. A `core`-defined seam a layer above implements
    /// — the same direction as `context()` — because `core` opens no database and `events` has
    /// no clock or hasher to have produced the bytes in the first place
    /// (protocol-amendments-gui.md §2.6, Ruling B6).
    fn blobs(&self) -> &dyn BlobSource;
}

/// A `BlobSource` that resolves nothing. `MemorySink` and the turn-scoped
/// `InstantRecordingSink` test double (`step.rs`) have no session storage behind them, so this
/// is what every offline test's `shape()` call resolves against — the fixture `BlobSource` used
/// by tests that actually exercise image resolution lives in `providers/tests/`, not here
/// (Constraint 23: a production crate does not export a test fixture).
struct NoBlobs;

impl BlobSource for NoBlobs {
    fn get(&self, _hash: &BlobHash) -> Option<hephaestus_events::BlobBytes> {
        None
    }
}

/// Why not `AppendError`: that type is exclusively a vocabulary of log-invariant violations,
/// and the sink crosses a disk. The two failures want different responses and a shared
/// variant would lie about which happened.
#[derive(Clone, PartialEq, Debug)]
pub enum SinkError {
    /// `core` built an illegal event — a `core` BUG. Never retryable: the same append fails
    /// identically. Fail the turn loudly and diagnosably.
    Invariant(AppendError),
    /// The store could not persist. Environmental and terminal, and — decisively — it means
    /// `core` cannot append ANYTHING, including an event describing the failure. So a storage
    /// failure is never logged and never enters the recovery ladder (§8.1): it is propagated
    /// to `server`, which still has a working protocol channel to report it on. Retrying a
    /// model call because the disk is full would spend money on a result that cannot be
    /// stored.
    Storage {
        /// Which of the two ways the store can fail.
        kind: StorageFailure,
        /// Human-readable detail for diagnostics — not matched on.
        detail: String,
    },
}

impl std::fmt::Display for SinkError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SinkError::Invariant(err) => write!(f, "invariant violation: {err}"),
            SinkError::Storage { kind, detail } => {
                write!(f, "storage failure ({kind:?}): {detail}")
            }
        }
    }
}

impl std::error::Error for SinkError {}

impl From<AppendError> for SinkError {
    fn from(err: AppendError) -> Self {
        SinkError::Invariant(err)
    }
}

/// Carried instead of `server`'s `StoreError` because `core` cannot name it — the dependency
/// runs `server -> core`. Two variants, because they imply different operator actions.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum StorageFailure {
    /// The in-memory log is ahead of disk after a failed commit. Reloading the session
    /// converges it (server spec §2.3).
    Poisoned,
    /// The store could not be read or written at all — disk full, IO error, a closed or
    /// unloaded session.
    Unavailable,
}

/// Test double: an in-memory [`EventLog`] behind the same trait `server` implements over
/// `SessionStore`. Lives in `src/`, not `tests/`, because every later task's tests need it.
pub struct MemorySink {
    log: EventLog,
    // `RefCell`, not a plain field: `context` takes `&self` (spec §3.1 — `core` may re-project
    // without a mutable borrow), but the seam is one-shot regardless of which of the three
    // methods consumes it, so the take has to work under a shared reference too.
    fail_next: std::cell::RefCell<Option<SinkError>>,
}

impl MemorySink {
    /// Starts an empty log for `session`.
    pub fn new(session: SessionId) -> Self {
        Self {
            log: EventLog::new(session),
            fail_next: std::cell::RefCell::new(None),
        }
    }

    /// Borrows the underlying log for inspection. `MemorySink` is the only writer to it.
    pub fn log(&self) -> &EventLog {
        &self.log
    }

    /// Makes the next `append`/`append_batch`/`context` fail with `err` instead of touching the
    /// log. `MemorySink` has no disk, so this is the only way to exercise `SinkError::Storage`
    /// before Task 10 wires a real store — Task 7's abort-without-logging path needs it.
    pub fn fail_next_with(&mut self, err: SinkError) {
        *self.fail_next.get_mut() = Some(err);
    }
}

impl EventSink for MemorySink {
    fn append(&mut self, at: Timestamp, body: EventBody) -> Result<Seq, SinkError> {
        if let Some(err) = self.fail_next.get_mut().take() {
            return Err(err);
        }
        Ok(self.log.append(at, body)?)
    }

    fn append_batch(&mut self, drafts: &[(Timestamp, EventBody)]) -> Result<Vec<Seq>, SinkError> {
        if let Some(err) = self.fail_next.get_mut().take() {
            return Err(err);
        }
        // All-or-nothing: apply every draft to a trial clone first, and only replace the real
        // log if every draft in the batch succeeded. `EventLog::append` itself leaves the log
        // untouched on a single failure, but that guarantee is per-call — without the trial
        // clone, drafts 1 and 2 of a three-draft batch would already be durable by the time
        // draft 3 is rejected.
        let mut trial = self.log.clone();
        let mut seqs = Vec::with_capacity(drafts.len());
        for (at, body) in drafts {
            let seq = trial.append(*at, body.clone())?;
            seqs.push(seq);
        }
        self.log = trial;
        Ok(seqs)
    }

    fn context(&self) -> Result<ModelContext, SinkError> {
        if let Some(err) = self.fail_next.borrow_mut().take() {
            return Err(err);
        }
        Ok(project(&self.log))
    }

    fn summary_context(
        &self,
        range: SurfaceRange,
        prompt: SystemPrompt,
    ) -> Result<ModelContext, SinkError> {
        if let Some(err) = self.fail_next.borrow_mut().take() {
            return Err(err);
        }
        Ok(project_for_summary(&self.log, range, prompt))
    }

    fn blobs(&self) -> &dyn BlobSource {
        const NO_BLOBS: NoBlobs = NoBlobs;
        &NO_BLOBS
    }
}

/// Injected so every timestamp in a test is chosen, not observed.
pub trait Clock: Send + Sync {
    /// The current time, per this clock's source.
    fn now(&self) -> Timestamp;

    /// Waits `d` before returning. The backoff seam (core spec §8.2): `turn.rs`'s recovery
    /// ladder routes every `Retry` delay through here rather than calling
    /// `std::thread::sleep` directly, so a test can make the ladder climb — Retry×3 → Rotate →
    /// FallBack → Abort — without actually waiting out real `2s`/`4s`/`8s` backoffs.
    /// [`SystemClock`] sleeps for real; [`FixedClock`] only advances its virtual time.
    fn sleep(&self, d: Duration);
}

/// Reads the wall clock. The only place in `core` allowed to call `SystemTime::now()`.
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Timestamp {
        let millis = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system clock is before the Unix epoch")
            .as_millis();
        Timestamp(u64::try_from(millis).unwrap_or(u64::MAX))
    }

    fn sleep(&self, d: Duration) {
        std::thread::sleep(d);
    }
}

/// A clock that only moves when told to. Every timestamp in a test is chosen, not observed.
pub struct FixedClock {
    now_ms: std::sync::atomic::AtomicU64,
}

impl FixedClock {
    /// Starts the clock at `start_ms`.
    pub fn new(start_ms: u64) -> Self {
        Self {
            now_ms: std::sync::atomic::AtomicU64::new(start_ms),
        }
    }

    /// Advances the clock by `ms`. Takes `&self` — interior mutability — because most callers
    /// hold only `&dyn Clock`, and this is the seam that still lets a test move time forward.
    pub fn advance(&self, ms: u64) {
        self.now_ms
            .fetch_add(ms, std::sync::atomic::Ordering::SeqCst);
    }
}

impl Clock for FixedClock {
    fn now(&self) -> Timestamp {
        Timestamp(self.now_ms.load(std::sync::atomic::Ordering::SeqCst))
    }

    /// No real sleep — advances the virtual clock by `d` and returns immediately, so a ladder
    /// test that climbs through real backoff delays (2s/4s/8s.../30s, §8.2) runs instantly.
    fn sleep(&self, d: Duration) {
        let ms = u64::try_from(d.as_millis()).unwrap_or(u64::MAX);
        self.advance(ms);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hephaestus_events::{
        ContentBlock, Preamble, StepId, SurfaceEvent, SystemPrompt, UserMessage, UserOrigin,
    };

    fn preamble_body() -> EventBody {
        EventBody::Surface(SurfaceEvent::Preamble(Preamble {
            system_prompt: SystemPrompt("you are a helpful agent".to_string()),
            tools: vec![],
        }))
    }

    fn user_message_body(step: StepId, slot: u16) -> EventBody {
        EventBody::Surface(SurfaceEvent::UserMessage(UserMessage {
            step,
            slot,
            origin: UserOrigin::Human,
            content: vec![ContentBlock::text("hi")],
        }))
    }

    #[test]
    fn memory_sink_appends_and_projects() {
        let mut sink = MemorySink::new(SessionId::new("s1"));
        sink.append(Timestamp(0), preamble_body()).unwrap();
        sink.append(Timestamp(1), user_message_body(StepId::new(0, 0), 0))
            .unwrap();

        let context = sink.context().unwrap();
        assert!(context.system_prompt().is_some());
        assert_eq!(context.nodes().len(), 1);
    }

    #[test]
    fn memory_sink_surfaces_append_errors() {
        let mut sink = MemorySink::new(SessionId::new("s1"));
        sink.append(Timestamp(0), preamble_body()).unwrap();
        let err = sink.append(Timestamp(1), preamble_body()).unwrap_err();
        assert_eq!(
            err,
            SinkError::Invariant(AppendError::PreambleAlreadyPresent)
        );
    }

    #[test]
    fn append_batch_is_all_or_nothing() {
        let mut sink = MemorySink::new(SessionId::new("s1"));
        sink.append(Timestamp(0), preamble_body()).unwrap();

        // Draft 3 collides with draft 1's key: the whole batch must be rejected, and drafts 1
        // and 2 must not have been applied either.
        let drafts = vec![
            (Timestamp(1), user_message_body(StepId::new(0, 0), 0)),
            (Timestamp(2), user_message_body(StepId::new(0, 1), 0)),
            (Timestamp(3), user_message_body(StepId::new(0, 0), 0)),
        ];
        let before_len = sink.log().len();
        let before_next_seq = sink.log().next_seq();

        let err = sink.append_batch(&drafts).unwrap_err();
        assert!(matches!(
            err,
            SinkError::Invariant(AppendError::KeyOccupied { .. })
        ));
        assert_eq!(sink.log().len(), before_len);
        assert_eq!(sink.log().next_seq(), before_next_seq);
    }

    #[test]
    fn storage_failure_is_distinct_from_invariant() {
        let mut sink = MemorySink::new(SessionId::new("s1"));
        sink.append(Timestamp(0), preamble_body()).unwrap();

        let before_len = sink.log().len();
        let before_next_seq = sink.log().next_seq();

        sink.fail_next_with(SinkError::Storage {
            kind: StorageFailure::Poisoned,
            detail: "commit failed after write".to_string(),
        });
        let err = sink
            .append(Timestamp(1), user_message_body(StepId::new(0, 0), 0))
            .unwrap_err();
        assert_eq!(
            err,
            SinkError::Storage {
                kind: StorageFailure::Poisoned,
                detail: "commit failed after write".to_string(),
            }
        );
        assert!(!matches!(err, SinkError::Invariant(_)));

        // The failed call must not have touched the log.
        assert_eq!(sink.log().len(), before_len);
        assert_eq!(sink.log().next_seq(), before_next_seq);

        // One-shot: the seam is consumed, so the next call succeeds normally.
        let seq = sink
            .append(Timestamp(1), user_message_body(StepId::new(0, 0), 0))
            .unwrap();
        assert_eq!(sink.log().len(), before_len + 1);
        assert_eq!(seq, before_next_seq);
    }

    #[test]
    fn memory_sink_summary_context_is_narrowed_and_never_todo() {
        let mut sink = MemorySink::new(SessionId::new("s1"));
        sink.append(Timestamp(0), preamble_body()).unwrap();
        sink.append(Timestamp(1), user_message_body(StepId::new(0, 0), 0))
            .unwrap();
        sink.append(Timestamp(2), user_message_body(StepId::new(0, 1), 0))
            .unwrap();

        let range = hephaestus_events::SurfaceRange::new(StepId::new(0, 0), StepId::new(0, 0))
            .expect("a single-step range is legal");
        let prompt = SystemPrompt("summarize this".to_string());
        let narrowed = sink.summary_context(range, prompt.clone()).unwrap();

        assert_eq!(narrowed.system_prompt(), Some(&prompt));
        assert!(narrowed.tools().is_empty());
        assert_eq!(narrowed.nodes().len(), 1);

        // The ordinary `context()` is untouched by this call — it still projects the session's
        // own prompt and every node, proving the two projections do not share state.
        let ordinary = sink.context().unwrap();
        assert_ne!(ordinary.system_prompt(), Some(&prompt));
        assert_eq!(ordinary.nodes().len(), 2);
    }

    #[test]
    fn fixed_clock_is_deterministic() {
        let clock = FixedClock::new(1_000);
        assert_eq!(clock.now(), clock.now());
        assert_eq!(clock.now(), Timestamp(1_000));

        clock.advance(500);
        assert_eq!(clock.now(), Timestamp(1_500));
    }
}
