//! Preserve ureq's default proxy/TLS chain and the caller's original deadline.
//! Slice only idle reads. Retrying a send could duplicate a request or a write.

use crate::TurnInterrupt;
use std::time::{Duration, Instant};
use ureq::unversioned::resolver::DefaultResolver;
use ureq::unversioned::transport::{
    Buffers, ConnectionDetails, Connector, DefaultConnector, NextTimeout, Transport,
    time::Duration as WireDuration,
};

// The Lantern desktop walkthrough saw Escape at 380 ms wait for all 6.38 s of
// Qwen's answer. Poll at most 20 times/s during silence, including before headers.
const STOP_POLL: Duration = Duration::from_millis(50);

pub(super) fn agent(config: ureq::config::Config, interrupt: TurnInterrupt) -> ureq::Agent {
    ureq::Agent::with_parts(
        config,
        StopConnector {
            inner: DefaultConnector::default(),
            interrupt,
        },
        DefaultResolver::default(),
    )
}

#[derive(Debug)]
struct StopConnector {
    inner: DefaultConnector,
    interrupt: TurnInterrupt,
}

fn check(interrupt: &TurnInterrupt) -> Result<(), ureq::Error> {
    if interrupt.requested() {
        // io::ErrorKind::Interrupted would be retried by std::io::Read.
        return Err(ureq::Error::Io(std::io::Error::other("turn stopped")));
    }
    Ok(())
}

impl Connector for StopConnector {
    type Out = StopTransport;

    fn connect(
        &self,
        details: &ConnectionDetails<'_>,
        chained: Option<()>,
    ) -> Result<Option<Self::Out>, ureq::Error> {
        check(&self.interrupt)?;
        Ok(self
            .inner
            .connect(details, chained)?
            .map(|inner| StopTransport {
                inner,
                interrupt: self.interrupt.clone(),
            }))
    }
}

#[derive(Debug)]
struct StopTransport {
    inner: Box<dyn Transport>,
    interrupt: TurnInterrupt,
}

impl Transport for StopTransport {
    fn buffers(&mut self) -> &mut dyn Buffers {
        self.inner.buffers()
    }

    fn is_open(&mut self) -> bool {
        !self.interrupt.requested() && self.inner.is_open()
    }

    fn is_tls(&self) -> bool {
        self.inner.is_tls()
    }

    fn transmit_output(&mut self, amount: usize, timeout: NextTimeout) -> Result<(), ureq::Error> {
        check(&self.interrupt)?;
        self.inner.transmit_output(amount, timeout)
    }

    fn await_input(&mut self, timeout: NextTimeout) -> Result<bool, ureq::Error> {
        let started = Instant::now();
        loop {
            check(&self.interrupt)?;
            let remaining = (*timeout.after).saturating_sub(started.elapsed());
            if remaining.is_zero() {
                return Err(ureq::Error::Timeout(timeout.reason));
            }
            let slice = NextTimeout {
                after: WireDuration::Exact(remaining.min(STOP_POLL)),
                ..timeout
            };
            match self.inner.await_input(slice) {
                Err(ureq::Error::Timeout(_)) if remaining > STOP_POLL => continue,
                other => return other,
            }
        }
    }
}
