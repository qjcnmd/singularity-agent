use protocol::VisibleSubagent;
use serde::{Deserialize, Serialize};

use super::format::Result;
use super::store::SessionStore;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum SubagentStatus {
    Running,
    Finalizing,
    Undelivered,
    Delivered,
    Suppressed,
}

impl SubagentStatus {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Finalizing => "finalizing",
            Self::Undelivered => "undelivered",
            Self::Delivered => "delivered",
            Self::Suppressed => "suppressed",
        }
    }

    pub(crate) fn parse(value: &str) -> Option<Self> {
        match value {
            "running" => Some(Self::Running),
            "finalizing" => Some(Self::Finalizing),
            "undelivered" => Some(Self::Undelivered),
            "delivered" => Some(Self::Delivered),
            "suppressed" => Some(Self::Suppressed),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct SubagentDelivery {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) repeats: Option<String>,
    pub(crate) id: String,
    pub(crate) text: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) delivered_ids: Vec<String>,
}

impl SubagentDelivery {
    pub(crate) fn remember_delivery(&mut self) {
        if !self.delivered_ids.contains(&self.id) {
            self.delivered_ids.push(self.id.clone());
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct SubagentMeta {
    pub(crate) agent_id: String,
    pub(crate) anchor: String,
    pub(crate) leaf: Option<String>,
    pub(crate) visible: VisibleSubagent,
    pub(crate) disabled_modules: Vec<String>,
    pub(crate) allowed_mcp: Option<Vec<String>>,
    pub(crate) status: SubagentStatus,
    pub(crate) result: Option<SubagentDelivery>,
}

impl SessionStore {
    pub(crate) fn list_subagents(&self, session_id: &str) -> Result<Vec<SubagentMeta>> {
        type RawSubagentRow =
            (String, String, Option<String>, String, String, Option<String>, String, Option<String>);
        let raw: Vec<RawSubagentRow> = {
            let db = self.lock_read();
            let mut statement = db.prepare_cached(
                "SELECT agent_id, anchor, leaf, visible_json, disabled_modules_json,
                        allowed_mcp_json, status, result_json
                 FROM subagents WHERE session_id = ?1 ORDER BY agent_id",
            )?;
            let rows = statement.query_map([session_id], |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                    row.get(6)?,
                    row.get(7)?,
                ))
            })?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        let mut metas = Vec::with_capacity(raw.len());
        for (agent_id, anchor, leaf, visible_json, disabled_json, allowed_json, status, result_json) in raw {
            let status = SubagentStatus::parse(&status).ok_or_else(|| {
                super::SessionError::InvalidSession(format!("invalid subagent status: {status}"))
            })?;
            metas.push(SubagentMeta {
                agent_id,
                anchor,
                leaf,
                visible: serde_json::from_str(&visible_json)?,
                disabled_modules: serde_json::from_str(&disabled_json)?,
                allowed_mcp: allowed_json.as_deref().map(serde_json::from_str).transpose()?,
                status,
                result: result_json.as_deref().map(serde_json::from_str).transpose()?,
            });
        }
        Ok(metas)
    }

    pub(crate) fn delete_subagent(&self, session_id: &str, agent_id: &str, anchor: &str) -> Result<()> {
        self.lock().execute(
            "DELETE FROM subagents WHERE session_id = ?1 AND agent_id = ?2 AND anchor = ?3",
            rusqlite::params![session_id, agent_id, anchor],
        )?;
        Ok(())
    }

    pub(crate) fn save_subagent(&self, session_id: &str, meta: &SubagentMeta) -> Result<()> {
        let visible_json = serde_json::to_string(&meta.visible)?;
        let disabled_json = serde_json::to_string(&meta.disabled_modules)?;
        let allowed_json = meta.allowed_mcp.as_ref().map(serde_json::to_string).transpose()?;
        let result_json = meta.result.as_ref().map(serde_json::to_string).transpose()?;
        self.lock().execute(
            "INSERT INTO subagents(
                session_id, agent_id, anchor, leaf, visible_json, disabled_modules_json,
                allowed_mcp_json, status, result_json, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
             ON CONFLICT(session_id, agent_id, anchor) DO UPDATE SET
                leaf = excluded.leaf,
                visible_json = excluded.visible_json,
                disabled_modules_json = excluded.disabled_modules_json,
                allowed_mcp_json = excluded.allowed_mcp_json,
                status = excluded.status,
                result_json = excluded.result_json,
                updated_at = excluded.updated_at",
            rusqlite::params![
                session_id,
                meta.agent_id,
                meta.anchor,
                meta.leaf,
                visible_json,
                disabled_json,
                allowed_json,
                meta.status.as_str(),
                result_json,
                app_core::now_iso(),
            ],
        )?;
        Ok(())
    }
}
