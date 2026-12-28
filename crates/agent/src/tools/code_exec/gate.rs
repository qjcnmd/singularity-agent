use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

use crate::tools::registry::ToolConcurrency;

pub(super) const MAX_INNER_PARALLEL_TOOLS: usize = 8;

#[derive(Default)]
struct GateState {
    next_id: usize,
    in_flight: Vec<(usize, ToolConcurrency)>,
    waiters: VecDeque<(usize, ToolConcurrency)>,
}

impl GateState {
    fn try_start(&mut self, id: usize) -> bool {
        if self.in_flight.len() >= MAX_INNER_PARALLEL_TOOLS {
            return false;
        }
        let pos = self
            .waiters
            .iter()
            .position(|(waiter_id, _)| *waiter_id == id)
            .expect("pending permit owns a queued waiter");
        let candidate = &self.waiters[pos].1;
        let mut blockers = self.in_flight.iter().chain(self.waiters.iter().take(pos));
        if blockers.any(|(_, other)| !other.is_compatible_with(candidate)) {
            return false;
        }
        self.in_flight.push(self.waiters.remove(pos).expect("queued waiter exists at position"));
        true
    }
}

#[derive(Default)]
pub(super) struct InnerConcurrencyGate {
    state: Mutex<GateState>,
    notify: Notify,
}

pub(super) struct InnerPermit {
    gate: Arc<InnerConcurrencyGate>,
    id: usize,
}

impl Drop for InnerPermit {
    fn drop(&mut self) {
        {
            let mut state = self.gate.state.lock().expect("inner concurrency gate lock poisoned");
            if let Some(pos) = state.in_flight.iter().position(|(id, _)| *id == self.id) {
                state.in_flight.swap_remove(pos);
            } else {
                state.waiters.retain(|(id, _)| *id != self.id);
            }
        }
        self.gate.notify.notify_waiters();
    }
}

impl InnerConcurrencyGate {
    pub(super) async fn acquire(
        self: &Arc<Self>,
        concurrency: ToolConcurrency,
        signal: &CancellationToken,
    ) -> Option<InnerPermit> {
        if signal.is_cancelled() {
            return None;
        }
        let permit = {
            let mut state = self.state.lock().expect("inner concurrency gate lock poisoned");
            state.next_id = state.next_id.wrapping_add(1);
            let id = state.next_id;
            state.waiters.push_back((id, concurrency));
            InnerPermit { gate: Arc::clone(self), id }
        };
        loop {
            if signal.is_cancelled() {
                return None;
            }
            let notified = self.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.state.lock().expect("inner concurrency gate lock poisoned").try_start(permit.id) {
                return Some(permit);
            }
            tokio::select! {
                biased;
                () = signal.cancelled() => return None,
                () = notified => {}
            }
        }
    }
}
