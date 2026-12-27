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
    pub(crate) id: String,
    pub(crate) text: String,
}

// Keep the single-report object readable when a new assignment finishes before
// the parent has consumed its previous result.
#[derive(Serialize, Deserialize)]
struct StoredResult {
    #[serde(flatten)]
    latest: SubagentDelivery,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    earlier: Vec<SubagentDelivery>,
}

#[derive(Debug, Clone)]
pub(crate) struct SubagentMeta {
    pub(crate) agent_id: String,
    pub(crate) anchor: String,
    pub(crate) visible: VisibleSubagent,
    pub(crate) disabled_modules: Vec<String>,
    pub(crate) allowed_mcp: Option<Vec<String>>,
    pub(crate) status: SubagentStatus,
    pub(crate) pending: Vec<SubagentDelivery>,
}

impl SessionStore {
    pub(crate) fn list_subagents(&self, session_id: &str) -> Result<Vec<SubagentMeta>> {
        type RawSubagentRow = (String, String, String, String, Option<String>, String, Option<String>);
        let raw: Vec<RawSubagentRow> = {
            let db = self.lock_read();
            let mut statement = db.prepare_cached(
                "SELECT agent_id, anchor, visible_json, disabled_modules_json,
                        allowed_mcp_json, status, result_json
                 FROM subagents WHERE session_id = ?1 ORDER BY updated_at DESC, rowid DESC",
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
                ))
            })?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        let mut metas = std::collections::BTreeMap::new();
        for (agent_id, anchor, visible_json, disabled_json, allowed_json, status, result_json) in raw {
            if metas.contains_key(&agent_id) {
                continue;
            }
            let status = SubagentStatus::parse(&status).ok_or_else(|| {
                super::SessionError::InvalidSession(format!("invalid subagent status: {status}"))
            })?;
            metas.insert(
                agent_id.clone(),
                SubagentMeta {
                    agent_id,
                    anchor,
                    visible: serde_json::from_str(&visible_json)?,
                    disabled_modules: serde_json::from_str(&disabled_json)?,
                    allowed_mcp: allowed_json.as_deref().map(serde_json::from_str).transpose()?,
                    status,
                    pending: match result_json {
                        Some(json)
                            if matches!(status, SubagentStatus::Running | SubagentStatus::Undelivered) =>
                        {
                            let StoredResult { latest, mut earlier } = serde_json::from_str(&json)?;
                            earlier.push(latest);
                            earlier
                        }
                        _ => Vec::new(),
                    },
                },
            );
        }
        Ok(metas.into_values().collect())
    }

    pub(crate) fn save_subagent(&self, session_id: &str, meta: &SubagentMeta) -> Result<()> {
        let visible_json = serde_json::to_string(&meta.visible)?;
        let disabled_json = serde_json::to_string(&meta.disabled_modules)?;
        let allowed_json = meta.allowed_mcp.as_ref().map(serde_json::to_string).transpose()?;
        let result_json = meta
            .pending
            .split_last()
            .map(|(latest, earlier)| {
                serde_json::to_string(&StoredResult {
                    latest: latest.clone(),
                    earlier: earlier.to_vec(),
                })
            })
            .transpose()?;
        self.lock().execute(
            "INSERT INTO subagents(
                session_id, agent_id, anchor, visible_json, disabled_modules_json,
                allowed_mcp_json, status, result_json, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT(session_id, agent_id, anchor) DO UPDATE SET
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
