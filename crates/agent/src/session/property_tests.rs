use std::path::PathBuf;

use model::Message;
use proptest::prelude::*;
use protocol::ModelSelection;

use super::SessionStore;

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("singularity-session-prop-{tag}-{}", uuid::Uuid::now_v7()));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        Self(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]

    #[test]
    fn search_cjk_bigram_and_fts_exact_parity_with_instr_oracle(
        session_docs in prop::collection::vec(
            prop::collection::vec(
                prop::collection::vec(
                    prop_oneof![
                        Just("量子"), Just("压缩"), Just("量子压"), Just("模型"), Just("测试"),
                        Just("，"), Just("。"), Just("a量"), Just("量b"), Just("Fn"), Just("code"),
                        Just(" "), Just("αβ"), Just("🚀🔥"),
                    ],
                    1..=6,
                ),
                1..=5,
            ),
            1..=4,
        ),
        delete_last in any::<bool>(),
        rewind_first in any::<bool>(),
    ) {
        let tmp = TempDir::new("search-cjk");
        let home = tmp.0.join("home");
        let ws = tmp.0.join("ws");
        std::fs::create_dir_all(&ws).expect("ws");
        let store = SessionStore::open(&home).expect("open store");
        let ws_info = store.add_workspace(&ws).expect("add ws");
        let sel = ModelSelection { provider: "p".into(), model: "m".into(), reasoning: None };

        let mut session_ids = Vec::new();
        for (s_idx, docs) in session_docs.iter().enumerate() {
            let sid = uuid::Uuid::now_v7();
            let mut mgr = store
                .create(std::path::Path::new(&ws_info.root), sid, sel.clone(), Vec::new())
                .expect("create");
            for (m_idx, pieces) in docs.iter().enumerate() {
                let text = pieces.join("");
                let msg = if m_idx % 2 == 0 {
                    Message::user(text)
                } else {
                    Message::assistant(text, String::new(), Vec::new(), None)
                };
                mgr.append_message_with_id(&format!("s{s_idx}_m{m_idx}"), msg, None, None).expect("append");
            }
            if rewind_first && s_idx == 0 {
                let input = crate::agent::UserInput::from_uploads(
                    "改写后的量子压缩测试".into(),
                    vec![],
                    vec![],
                    vec![],
                    mgr.data().cwd(),
                    &home,
                )
                .expect("input");
                mgr.rewind_before_message("s0_m0:text:0", "rw_0".into(), &input).expect("rewind");
            }
            session_ids.push(sid.to_string());
        }
        if delete_last && session_ids.len() > 1 {
            let removed = session_ids.pop().expect("last session");
            store.delete(&removed).expect("delete session");
        }

        let conn = rusqlite::Connection::open(home.join("singularity.db")).expect("oracle conn");
        let queries = [
            "量", "量子", "压缩", "量子压", "，量", "αβ", "🚀🔥", "a量", "量b", "fn", "Fn", "code", "a量子",
            "不存在词", "abc\0def",
        ];
        for query in queries {
            let actual: Vec<(String, String)> = store
                .search(query, None)
                .expect("search")
                .into_iter()
                .map(|hit| (hit.session_id, hit.entry_id))
                .collect();
            let folded: String = query.trim().chars().flat_map(char::to_lowercase).collect();
            let mut stmt = conn
                .prepare(
                    "WITH hits AS MATERIALIZED (
                        SELECT s.id, s.updated_at, max(d.rowid) AS seq
                        FROM search_docs d JOIN sessions s ON s.id = d.session_id
                        JOIN workspaces w ON w.root_key = s.root_key
                        WHERE instr(d.content_folded, ?1) > 0
                        GROUP BY s.id ORDER BY s.updated_at DESC, s.id LIMIT 50
                     )
                     SELECT hits.id, d.entry_id
                     FROM hits JOIN search_docs d ON d.rowid = hits.seq
                     ORDER BY hits.updated_at DESC, hits.id",
                )
                .expect("oracle sql");
            let expected: Vec<(String, String)> = stmt
                .query_map([&folded], |row| Ok((row.get(0)?, row.get(1)?)))
                .expect("oracle run")
                .collect::<rusqlite::Result<_>>()
                .expect("oracle collect");
            prop_assert_eq!(actual, expected, "mismatch for query {:?}", query);
        }
    }
}
