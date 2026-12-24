use std::collections::HashMap;
use std::time::{Duration, Instant};

use protocol::ToolPreparation;
use serde::Deserializer;
use serde::de::{IgnoredAny, MapAccess, Visitor};

use super::ProviderStreamEvent;

#[derive(Default)]
pub(crate) struct ToolProgress {
    calls: HashMap<u64, Call>,
    last_update: Option<Instant>,
}

struct Call {
    started: Instant,
    prefix: String,
    progress: ToolPreparation,
}

impl Call {
    fn new(ordinal: usize, name: String) -> Self {
        Self {
            started: Instant::now(),
            prefix: String::new(),
            progress: ToolPreparation {
                ordinal,
                name,
                path: None,
                argument_bytes: 0,
            },
        }
    }
}

impl ToolProgress {
    pub(crate) fn start(&mut self, index: u64, name: String) {
        let ordinal = self.calls.len() + 1;
        self.calls.entry(index).or_insert_with(|| Call::new(ordinal, name));
    }

    pub(crate) fn delta(&mut self, index: u64, chunk: &str) -> ProviderStreamEvent {
        let ordinal = self.calls.len() + 1;
        let call = self.calls.entry(index).or_insert_with(|| Call::new(ordinal, String::new()));
        let progress = &mut call.progress;
        const PREFIX_LIMIT: usize = 4096;
        if progress.path.is_none() && progress.argument_bytes < PREFIX_LIMIT {
            let end = chunk.floor_char_boundary(PREFIX_LIMIT - progress.argument_bytes);
            call.prefix.push_str(&chunk[..end]);
        }
        progress.argument_bytes += chunk.len();
        // Avoid flashing a second status for short calls. Preserve the first-token
        // signal even when no progress snapshot needs to reach the desktop.
        if (progress.argument_bytes < 1024 && call.started.elapsed() < Duration::from_millis(350))
            || self.last_update.is_some_and(|at| at.elapsed() < Duration::from_millis(120))
        {
            return ProviderStreamEvent::ToolCallDelta(None);
        }
        self.last_update = Some(Instant::now());
        if progress.path.is_none() && !call.prefix.is_empty() {
            // serde_json checks for a closing brace after the visitor returns.
            // That check usually fails mid-stream, even with a complete path.
            let _ = serde_json::Deserializer::from_str(&call.prefix)
                .deserialize_map(PathField(&mut progress.path));
            if progress.path.is_some() || progress.argument_bytes >= PREFIX_LIMIT {
                call.prefix = String::new();
            }
        }
        ProviderStreamEvent::ToolCallDelta(Some(progress.clone()))
    }
}

// Return only a complete top-level path. The following value (e.g. file
// contents) can still be open, and may itself contain text resembling a path.
struct PathField<'a>(&'a mut Option<String>);

impl<'de> Visitor<'de> for PathField<'_> {
    type Value = ();

    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("tool arguments")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        while let Some(key) = map.next_key::<String>()? {
            if key == "path" {
                let path = map.next_value::<String>()?;
                if !path.trim().is_empty() && !path.contains(char::is_control) {
                    *self.0 = Some(path);
                }
                break;
            }
            map.next_value::<IgnoredAny>()?;
        }
        Ok(())
    }
}
