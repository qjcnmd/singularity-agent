use protocol::VisibleSubagent;
use serde::{Deserialize, Serialize};

use super::format::Result;
use super::store::SessionStore;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct SubagentDelivery {
    pub(crate) id: String,
    pub(crate) text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct SubagentMeta {
    pub(crate) visible: VisibleSubagent,
    pub(crate) last_result_id: Option<String>,
    pub(crate) disabled_modules: Vec<String>,
    pub(crate) allowed_mcp: Option<Vec<String>>,
    pub(crate) pending: Vec<SubagentDelivery>,
}

impl SessionStore {
    pub(crate) fn list_subagents(&self, session_id: &str) -> Result<Vec<SubagentMeta>> {
        let records = {
            let db = self.lock_read();
            let mut statement = db.prepare_cached(
                "SELECT metadata_json FROM subagents WHERE session_id = ?1 ORDER BY agent_id",
            )?;
            statement
                .query_map([session_id], |row| row.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?
        };
        records.into_iter().map(|json| Ok(serde_json::from_str(&json)?)).collect()
    }

    pub(crate) fn save_subagent(&self, session_id: &str, meta: &SubagentMeta) -> Result<()> {
        let json = serde_json::to_string(meta)?;
        self.lock().execute(
            "INSERT INTO subagents(session_id, agent_id, metadata_json) VALUES (?1, ?2, ?3)
             ON CONFLICT(session_id, agent_id) DO UPDATE SET metadata_json = excluded.metadata_json",
            rusqlite::params![session_id, meta.visible.agent_id, json],
        )?;
        Ok(())
    }
}
