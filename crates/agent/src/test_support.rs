use std::path::PathBuf;

use proptest::prelude::*;
use protocol::ModelSelection;

use crate::session::{SessionManager, SessionStore};

pub(crate) struct TempDir(pub(crate) PathBuf);

impl TempDir {
    pub(crate) fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("singularity-agent-{tag}-{}", uuid::Uuid::now_v7()));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        Self(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub(crate) fn unicode_seed_strategy(min_len: usize, max_len: usize) -> impl Strategy<Value = String> {
    const CHARS: &[char] = &['a', 'Z', '0', ' ', '\n', '中', '文', '测', '试', '🚀', 'é'];
    prop::collection::vec(proptest::sample::select(CHARS), min_len..max_len)
        .prop_map(|chars| chars.into_iter().collect())
}

pub(crate) fn new_test_session(
    tag: &str,
    provider: &str,
    model: &str,
) -> (TempDir, SessionStore, String, SessionManager) {
    let tmp = TempDir::new(tag);
    let (workspace, home) = (tmp.0.join("ws"), tmp.0.join("home"));
    std::fs::create_dir_all(&workspace).expect("create workspace");
    let sid = uuid::Uuid::now_v7();
    let sel = ModelSelection {
        provider: provider.into(),
        model: model.into(),
        reasoning: None,
    };
    let store = SessionStore::open(&home).expect("open session store");
    let mgr = store.create(&workspace, sid, sel, vec![]).expect("create session");
    (tmp, store, sid.to_string(), mgr)
}
