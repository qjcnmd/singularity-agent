use std::ops::Deref;

use protocol::StreamEnvelope;
use tokio::sync::mpsc;

pub use crate::desktop::AppServer;
#[cfg(windows)]
pub use crate::local_ops::{open_local_path, read_attachment_image, reveal_local_path};
use crate::startup;
pub use agent::image::{decode_base64, encode_base64};

/// In-process typed backend facade for native frontends (zero JSON-RPC serialization overhead).
pub struct EmbeddedServer {
    _data_lock: std::fs::File,
    server: AppServer,
    events: Option<mpsc::Receiver<StreamEnvelope>>,
}

impl EmbeddedServer {
    /// Open and lock `SINGULARITY_HOME` (or `~/.singularity`) and start the in-process server.
    ///
    /// Must be called inside an active Tokio runtime context (`let _enter = rt.enter();`).
    ///
    /// # Errors
    ///
    /// Returns directory, lock, or database initialization errors.
    pub fn start(interactive_ui: bool) -> Result<Self, String> {
        let (data_lock, server, events) = startup::init(interactive_ui, "embedded backend starting")?;
        Ok(Self {
            _data_lock: data_lock,
            server,
            events: Some(events),
        })
    }

    /// Open and lock an explicit data directory and start the in-process server.
    ///
    /// # Errors
    ///
    /// Returns directory, lock, or database initialization errors.
    pub fn start_in(home: &std::path::Path, interactive_ui: bool) -> Result<Self, String> {
        let (data_lock, server, events) =
            startup::init_in(home, interactive_ui, "embedded backend starting")?;
        Ok(Self {
            _data_lock: data_lock,
            server,
            events: Some(events),
        })
    }

    pub fn take_events(&mut self) -> Option<mpsc::Receiver<StreamEnvelope>> {
        self.events.take()
    }
}

impl Deref for EmbeddedServer {
    type Target = AppServer;

    fn deref(&self) -> &Self::Target {
        &self.server
    }
}
