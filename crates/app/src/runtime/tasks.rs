use std::collections::HashMap;

use tokio::task::{Id, JoinError, JoinSet};

// Multiple concurrent jobs may share a kind or even an RPC id. Match by task id
// so a panic or cancellation still identifies exactly one pending job.
pub(crate) struct TrackedTasks<K, T> {
    tasks: JoinSet<T>,
    pending: HashMap<Id, K>,
}

impl<K, T: Send + 'static> TrackedTasks<K, T> {
    pub(crate) fn new() -> Self {
        Self {
            tasks: JoinSet::new(),
            pending: HashMap::new(),
        }
    }

    pub(crate) fn spawn(&mut self, key: K, task: impl Future<Output = T> + Send + 'static) {
        let handle = self.tasks.spawn(task);
        self.pending.insert(handle.id(), key);
    }

    pub(crate) async fn join_next(&mut self) -> Option<(K, Result<T, JoinError>)> {
        let (id, result) = match self.tasks.join_next_with_id().await? {
            Ok((id, output)) => (id, Ok(output)),
            Err(error) => (error.id(), Err(error)),
        };
        let key = self.pending.remove(&id).expect("every task registered at spawn");
        Some((key, result))
    }

    pub(crate) fn pending(&self) -> impl ExactSizeIterator<Item = &K> {
        self.pending.values()
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.tasks.is_empty()
    }

    pub(crate) fn abort_all(&mut self) {
        self.tasks.abort_all();
    }
}
