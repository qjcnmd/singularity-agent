use std::sync::{Arc, Mutex};

use protocol::{SessionPhase, StreamEnvelope, StreamEvent, TurnEvent, TurnEventEnvelope};
use tokio::sync::mpsc;

pub(crate) const LIFECYCLE_RESERVE: usize = 1024;

pub(crate) struct StreamHub {
    state: Mutex<StreamState>,
    stream: mpsc::Sender<StreamEnvelope>,
    wake: Option<Arc<dyn Fn() + Send + Sync>>,
}

#[derive(Default)]
struct StreamState {
    revision: u64,
    focused_session: Option<String>,
    last_focus_seq: u64,
}

impl StreamHub {
    pub(crate) fn new(
        stream: mpsc::Sender<StreamEnvelope>,
        wake: Option<Arc<dyn Fn() + Send + Sync>>,
    ) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(StreamState::default()),
            stream,
            wake,
        })
    }

    pub(crate) fn set_focused_session(&self, session_id: Option<String>, focus_seq: Option<u64>) {
        let mut state = self.state.lock().expect("stream state lock poisoned");
        if let Some(seq) = focus_seq {
            if seq < state.last_focus_seq {
                return;
            }
            state.last_focus_seq = seq;
        }
        state.focused_session = session_id;
    }

    pub(crate) fn reset_focus(&self) {
        let mut state = self.state.lock().expect("stream state lock poisoned");
        state.focused_session = None;
        state.last_focus_seq = 0;
    }

    pub(crate) fn focused_session(&self) -> Option<String> {
        self.state.lock().expect("stream state lock poisoned").focused_session.clone()
    }

    pub(crate) fn revision(&self) -> u64 {
        self.state.lock().expect("stream state lock poisoned").revision
    }

    pub(crate) fn next_revision(&self) -> u64 {
        let mut state = self.state.lock().expect("stream state lock poisoned");
        state.revision += 1;
        state.revision
    }

    pub(crate) fn emit(&self, event: StreamEvent) -> u64 {
        self.emit_with(
            event,
            |event, focused| high_frequency_session(event).map(|target| focused == Some(target)),
            |event| event,
        )
    }

    pub(crate) fn emit_turn_event(
        &self,
        session_id: &str,
        turn_id: Option<&str>,
        phase: SessionPhase,
        event: TurnEvent,
    ) -> u64 {
        self.emit_with(
            event,
            |event, focused| is_high_frequency_turn_event(event).then_some(focused == Some(session_id)),
            |event| StreamEvent::TurnEvent {
                session_id: session_id.to_owned(),
                payload: Box::new(TurnEventEnvelope {
                    turn_id: turn_id.map(str::to_owned),
                    event,
                    phase,
                }),
            },
        )
    }

    fn emit_with<T>(
        &self,
        value: T,
        telemetry_focused: impl FnOnce(&T, Option<&str>) -> Option<bool>,
        build: impl FnOnce(T) -> StreamEvent,
    ) -> u64 {
        let mut state = self.state.lock().expect("stream state lock poisoned");
        if self.stream.is_closed() {
            return state.revision;
        }
        if let Some(focused) = telemetry_focused(&value, state.focused_session.as_deref()) {
            if !focused {
                return state.revision;
            }
            let remaining = self.stream.capacity();
            if remaining <= LIFECYCLE_RESERVE {
                let current = state.revision;
                drop(state);
                tracing::warn!(
                    revision = current,
                    remaining,
                    "stream channel within lifecycle headroom; dropping telemetry event"
                );
                return current;
            }
        }
        match self.stream.try_reserve() {
            Ok(permit) => {
                state.revision += 1;
                let current = state.revision;
                permit.send(StreamEnvelope { revision: current, event: build(value) });
                drop(state);
                if let Some(wake) = &self.wake {
                    wake();
                }
                current
            }
            Err(mpsc::error::TrySendError::Closed(())) => state.revision,
            Err(mpsc::error::TrySendError::Full(())) => {
                let current = state.revision;
                drop(state);
                tracing::warn!(revision = current, "stream channel saturated; dropping stream event");
                current
            }
        }
    }
}

fn is_high_frequency_turn_event(event: &TurnEvent) -> bool {
    match event {
        TurnEvent::TextDelta { .. } | TurnEvent::ToolOutput { .. } | TurnEvent::ToolPreparing(_) => true,
        TurnEvent::ContextLoaded { .. }
        | TurnEvent::ContextInvalidated
        | TurnEvent::TurnStarted { .. }
        | TurnEvent::ItemUpdated { .. }
        | TurnEvent::MessageFinished { .. }
        | TurnEvent::MessageDiscarded { .. }
        | TurnEvent::ToolFinished { .. }
        | TurnEvent::TurnCompleted { .. }
        | TurnEvent::TurnFailed { .. } => false,
    }
}

fn high_frequency_session(event: &StreamEvent) -> Option<&str> {
    match event {
        StreamEvent::TurnEvent { session_id, payload } => {
            is_high_frequency_turn_event(&payload.event).then_some(session_id.as_str())
        }
        StreamEvent::BackgroundTaskUpdated { session_id, payload } => {
            payload.task.state.is_running().then_some(session_id.as_str())
        }
        StreamEvent::Ready
        | StreamEvent::AppChanged { .. }
        | StreamEvent::SubagentsUpdated { .. }
        | StreamEvent::SessionChanged { .. }
        | StreamEvent::SessionSettled { .. }
        | StreamEvent::SessionSummaryChanged { .. }
        | StreamEvent::AppReadFailed { .. } => None,
    }
}
