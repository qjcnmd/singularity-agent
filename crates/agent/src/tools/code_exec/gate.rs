use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

use crate::tools::registry::ToolConcurrency;

pub(super) const MAX_INNER_PARALLEL_TOOLS: usize = 8;

#[derive(Default)]
struct GateState {
    in_flight: Vec<(usize, ToolConcurrency)>,
    waiters: VecDeque<(usize, ToolConcurrency)>,
}

pub(super) struct InnerConcurrencyGate {
    state: Mutex<GateState>,
    next_id: AtomicUsize,
    notify: Notify,
}

impl Default for InnerConcurrencyGate {
    fn default() -> Self {
        Self {
            state: Mutex::new(GateState::default()),
            next_id: AtomicUsize::new(1),
            notify: Notify::new(),
        }
    }
}

pub(super) struct InnerPermit {
    gate: Arc<InnerConcurrencyGate>,
    id: usize,
}

impl Drop for InnerPermit {
    fn drop(&mut self) {
        {
            let mut state = self.gate.state.lock().expect("inner concurrency gate lock poisoned");
            state.in_flight.retain(|(entry_id, _)| *entry_id != self.id);
        }
        self.gate.notify.notify_waiters();
    }
}

struct WaiterGuard<'a> {
    gate: &'a InnerConcurrencyGate,
    id: usize,
    acquired: bool,
}

impl Drop for WaiterGuard<'_> {
    fn drop(&mut self) {
        if self.acquired {
            return;
        }
        {
            let mut state = self.gate.state.lock().expect("inner concurrency gate lock poisoned");
            state.waiters.retain(|(waiter_id, _)| *waiter_id != self.id);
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
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        {
            let mut state = self.state.lock().expect("inner concurrency gate lock poisoned");
            state.waiters.push_back((id, concurrency));
        }
        let mut guard = WaiterGuard { gate: self, id, acquired: false };
        loop {
            if signal.is_cancelled() {
                return None;
            }
            let notified = self.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            {
                let mut state = self.state.lock().expect("inner concurrency gate lock poisoned");
                if let Some(pos) = state.waiters.iter().position(|(waiter_id, _)| *waiter_id == id)
                    && state.in_flight.len() < MAX_INNER_PARALLEL_TOOLS
                {
                    let candidate = &state.waiters[pos].1;
                    let compatible_with_active =
                        state.in_flight.iter().all(|(_, active)| active.is_compatible_with(candidate));
                    let compatible_with_earlier = state.waiters.iter().take(pos).all(|(_, prev)| {
                        !matches!(prev, ToolConcurrency::GlobalBarrier) && prev.is_compatible_with(candidate)
                    });
                    if compatible_with_active && compatible_with_earlier {
                        let (_, acquired_concurrency) =
                            state.waiters.remove(pos).expect("queued waiter exists at position");
                        state.in_flight.push((id, acquired_concurrency));
                        guard.acquired = true;
                        return Some(InnerPermit { gate: Arc::clone(self), id });
                    }
                }
            }
            tokio::select! {
                biased;
                () = signal.cancelled() => return None,
                () = notified => {}
            }
        }
    }
}
