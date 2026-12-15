use std::sync::{Arc, Mutex};

use protocol::{StreamEnvelope, StreamEvent};
use tokio::sync::mpsc;

pub(crate) struct StreamHub {
    state: Mutex<StreamState>,
    stream: mpsc::Sender<StreamEnvelope>,
}

#[derive(Default)]
struct StreamState {
    revision: u64,
    focused_session: Option<String>,
    last_focus_seq: u64,
}

impl StreamHub {
    pub(crate) fn new(stream: mpsc::Sender<StreamEnvelope>) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(StreamState::default()),
            stream,
        })
    }

    pub(crate) fn set_focused_session(
        &self,
        session_id: Option<String>,
        focus_seq: Option<u64>,
        explicit: bool,
    ) {
        let mut state = self.state.lock().expect("stream state lock poisoned");
        match focus_seq {
            Some(seq) => {
                if seq < state.last_focus_seq {
                    return;
                }
                state.last_focus_seq = seq;
                state.focused_session = session_id;
            }
            None if explicit || state.last_focus_seq == 0 => {
                state.focused_session = session_id;
            }
            None => {}
        }
    }

    pub(crate) fn reset_focus(&self) {
        let mut state = self.state.lock().expect("stream state lock poisoned");
        state.focused_session = None;
        state.last_focus_seq = 0;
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
        let mut state = self.state.lock().expect("stream state lock poisoned");
        if self.stream.is_closed() {
            return state.revision;
        }
        if let Some(target_session) = high_frequency_session(&event)
            && state.focused_session.as_deref() != Some(target_session)
        {
            return state.revision;
        }
        match self.stream.try_reserve() {
            Ok(permit) => {
                state.revision += 1;
                let current = state.revision;
                permit.send(StreamEnvelope { revision: current, event });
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

fn high_frequency_session(event: &StreamEvent) -> Option<&str> {
    match event {
        StreamEvent::TurnEvent { session_id, payload }
            if matches!(
                payload.event,
                protocol::TurnEvent::TextDelta { .. } | protocol::TurnEvent::ToolOutput { .. }
            ) =>
        {
            Some(session_id.as_str())
        }
        StreamEvent::BackgroundTaskUpdated { session_id, payload } if payload.task.state.is_running() => {
            Some(session_id.as_str())
        }
        _ => None,
    }
}
