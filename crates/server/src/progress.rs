//! Best-effort desktop progress. One background worker per observed turn keeps
//! filesystem and provider IO off both the model loop and the dispatch thread.
//! No new session events, Git refs, turns, user permissions or model input.
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::mpsc::{self, Sender};
use std::time::{Duration, Instant};

use hephaestus_events::{
    Event, EventBody, JournalEvent, Seq, SessionId, SurfaceEvent, ToolCallId, ToolOutcome, TurnId,
};
use hephaestus_protocol::{ModelProfileView, TurnProgress};
use hephaestus_vcs::{self as vcs, CaptureResult};

use crate::controls::Inbound;

struct Workspace {
    cwd: String,
    root: String,
    base: vcs::ObjectId,
}

impl Workspace {
    fn preview(&self, through: Seq) -> Option<TurnProgress> {
        let tree = vcs::worktree_tree(Path::new(&self.cwd), &self.root)?;
        let vcs::ManifestResult::Computed {
            files,
            omitted_files,
            ..
        } = vcs::manifest(Path::new(&self.root), &self.base, &tree)
        else {
            return None;
        };
        // Keep unsolicited frames small. The final snapshot has its normal limit.
        let mut omitted = omitted_files;
        let files = files
            .into_iter()
            .filter_map(|file| {
                if file.path.len() > 4096
                    || file.previous_path.as_ref().is_some_and(|p| p.len() > 4096)
                {
                    omitted = omitted.saturating_add(1);
                    None
                } else {
                    Some(crate::vcs_map::file_change_to_wire(file))
                }
            })
            .collect::<Vec<_>>();
        let mut files = files;
        omitted = omitted.saturating_add(files.len().saturating_sub(64) as u32);
        files.truncate(64);
        Some(TurnProgress::Files {
            through,
            files,
            omitted,
        })
    }
}

#[derive(Default)]
pub(crate) struct Observer {
    tx: Option<Sender<Signal>>,
    // true while dispatched, false during human approval.
    mutations: BTreeMap<ToolCallId, bool>,
    model: Option<String>,
    waiting: Option<Seq>,
    ended: bool,
    // A reconnect gets the current observations after its event replay.
    residency: Option<TurnProgress>,
    team: Option<TurnProgress>,
    files: Option<TurnProgress>,
}

enum Signal {
    Tool {
        seq: Seq,
        running: bool,
        finished: bool,
    },
    Model(Option<Seq>),
}

impl Observer {
    pub(crate) fn start(
        session: &SessionId,
        turn: TurnId,
        cwd: &str,
        baseline: &CaptureResult,
        model: &str,
        profiles: &[ModelProfileView],
        dispatch: Sender<Inbound>,
    ) -> Self {
        let workspace = match baseline {
            CaptureResult::Captured { root, tree, .. } => Some(Workspace {
                cwd: cwd.to_owned(),
                root: root.clone(),
                base: tree.clone(),
            }),
            _ => None,
        };
        let profile = profiles
            .iter()
            .find(|m| m.name == model)
            .or_else(|| profiles.iter().find(|m| m.model_tag == model))
            .filter(|m| {
                matches!(
                    m.base_url.trim_end_matches('/'),
                    "http://127.0.0.1:11434" | "http://localhost:11434" | "http://[::1]:11434"
                )
            });
        if workspace.is_none() && profile.is_none() {
            return Self::default();
        }
        let ollama = profile.map(|m| (m.base_url.clone(), m.model_tag.clone()));
        let session = session.clone();
        let (tx, rx) = mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name("turn-progress".into())
            .spawn(move || {
                observe(rx, workspace, ollama, |progress| {
                    let _ = dispatch.send(Inbound::Progress {
                        session: session.clone(),
                        turn,
                        progress,
                    });
                });
            });
        Self {
            tx: spawned.ok().map(|_| tx),
            model: profile.map(|m| m.model_tag.clone()),
            ..Self::default()
        }
    }

    pub(crate) fn current(&self) -> impl Iterator<Item = &TurnProgress> {
        self.files
            .iter()
            .chain(self.residency.iter())
            .chain(self.team.iter())
    }

    /// Dispatch is the only writer of these slots. Drop late samples before
    /// either sending them to current clients or replaying to a new one.
    pub(crate) fn update(&mut self, progress: &TurnProgress) -> bool {
        if self.ended {
            return false;
        }
        let slot = match progress {
            TurnProgress::Team { .. } => &mut self.team,
            TurnProgress::Ollama { request, .. } if self.waiting == Some(*request) => {
                &mut self.residency
            }
            TurnProgress::Ollama { .. } => return false,
            TurnProgress::Files { through, .. } => {
                if matches!(&self.files, Some(TurnProgress::Files { through: last, .. }) if last > through)
                {
                    return false;
                }
                &mut self.files
            }
        };
        if slot.as_ref() == Some(progress) {
            return false;
        }
        *slot = Some(progress.clone());
        true
    }

    pub(crate) fn record(&mut self, event: &Event) {
        let Some(tx) = &self.tx else { return };
        let mut finished = false;
        match &event.body {
            EventBody::Journal(JournalEvent::RequestStarted { model, .. }) => {
                self.residency = None;
                self.waiting = (self.model.as_ref() == Some(model)).then_some(event.seq);
                if self.model.is_some() {
                    let _ = tx.send(Signal::Model(self.waiting));
                }
                return;
            }
            EventBody::Journal(
                JournalEvent::StreamDelta { .. }
                | JournalEvent::RequestFailed { .. }
                | JournalEvent::StepEnded { .. },
            )
            | EventBody::Surface(SurfaceEvent::AssistantMessage(_)) => {
                self.residency = None;
                if self.waiting.take().is_some() {
                    let _ = tx.send(Signal::Model(None));
                }
                return;
            }
            EventBody::Journal(JournalEvent::TurnEnded { .. }) => {
                self.tx = None;
                self.ended = true;
                self.team = None;
                self.residency = None;
                self.files = None;
                return;
            }
            EventBody::Journal(JournalEvent::ToolCallDispatched { call, name, .. })
                if matches!(
                    name.as_str(),
                    "edit" | "write" | "bash" | "task" | "mcp_call"
                ) =>
            {
                self.mutations.insert(call.clone(), true);
            }
            EventBody::Journal(JournalEvent::ApprovalRequested { call, .. }) => {
                let Some(running) = self.mutations.get_mut(call) else {
                    return;
                };
                *running = false;
            }
            EventBody::Journal(JournalEvent::ApprovalDecided { call, .. }) => {
                let Some(running) = self.mutations.get_mut(call) else {
                    return;
                };
                *running = true;
            }
            EventBody::Surface(SurfaceEvent::ToolResult(result)) => {
                if self.mutations.remove(&result.call).is_none() {
                    return;
                }
                // A failing command can still have written files. A denied one didn't run.
                finished = !matches!(result.outcome, ToolOutcome::Synthetic { .. });
            }
            _ => return,
        }
        let _ = tx.send(Signal::Tool {
            seq: event.seq,
            running: self.mutations.values().any(|b| *b),
            finished,
        });
    }
}

fn observe(
    rx: mpsc::Receiver<Signal>,
    workspace: Option<Workspace>,
    ollama: Option<(String, String)>,
    mut publish: impl FnMut(TurnProgress),
) {
    // A cold Ollama instance can block /api/ps for the entire load. Sample
    // concurrently with turn setup, before the first request takes that lock.
    // Never block the provider on telemetry or reuse this across requests.
    let mut initial = ollama.as_ref().and_then(|(origin, tag)| {
        hephaestus_core::local_ollama_loaded(origin, tag).map(|loaded| (Instant::now(), loaded))
    });
    let mut request = None;
    let mut last_sample = None;
    let mut running = None;
    let mut refresh = None;
    loop {
        // The 18s silent first request in the desktop review warrants one sample per
        // UI clock tick. Slow commands get at most one comparison every two ticks.
        let signal = if refresh.is_some() {
            match rx.try_recv() {
                Ok(next) => Some(next),
                Err(mpsc::TryRecvError::Empty) => None,
                Err(mpsc::TryRecvError::Disconnected) => break,
            }
        } else if request.is_some() || running.is_some() {
            let seconds = if request.is_some() { 1 } else { 2 };
            match rx.recv_timeout(Duration::from_secs(seconds)) {
                Ok(next) => Some(next),
                Err(mpsc::RecvTimeoutError::Timeout) => None,
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        } else {
            let Ok(next) = rx.recv() else { break };
            Some(next)
        };
        match signal {
            Some(Signal::Model(seq)) => {
                request = seq;
                last_sample = None;
                if let (Some(seq), Some((at, loaded))) = (seq, initial.take())
                    && at.elapsed() < Duration::from_secs(1)
                {
                    publish(TurnProgress::Ollama {
                        request: seq,
                        loaded,
                    });
                    last_sample = Some(loaded);
                    if loaded {
                        request = None;
                    }
                }
            }
            Some(Signal::Tool {
                seq,
                running: busy,
                finished,
            }) => {
                if workspace.is_some() {
                    running = busy.then_some(seq);
                    if finished {
                        refresh = Some(seq);
                    }
                }
            }
            None => {
                if let Some(through) = refresh.take().or(running) {
                    if let Some(preview) = workspace.as_ref().and_then(|w| w.preview(through)) {
                        publish(preview);
                    }
                } else if let (Some(seq), Some((origin, tag))) = (request, &ollama) {
                    let Some(loaded) = hephaestus_core::local_ollama_loaded(origin, tag) else {
                        // A timeout says nothing about residency. Keep the UI's
                        // last observation and try again on the next silent tick.
                        continue;
                    };
                    if last_sample != Some(loaded) {
                        publish(TurnProgress::Ollama {
                            request: seq,
                            loaded,
                        });
                        last_sample = Some(loaded);
                    }
                    if loaded {
                        request = None;
                    }
                }
            }
        }
    }
}
