use std::ops::Deref;

use protocol::StreamEnvelope;
use tokio::sync::mpsc;

pub use crate::desktop::AppServer;
#[cfg(windows)]
pub use crate::local_ops::{open_local_path, read_attachment_image, reveal_local_path};
use crate::startup;
pub use agent::image::{decode_base64, encode_base64};

pub struct EmbeddedServer {
    _data_lock: std::fs::File,
    server: AppServer,
    events: Option<mpsc::Receiver<StreamEnvelope>>,
}

impl EmbeddedServer {
    pub fn start(interactive_ui: bool) -> Result<Self, String> {
        Self::start_with_wake(None, interactive_ui, None)
    }

    pub fn start_in(home: &std::path::Path, interactive_ui: bool) -> Result<Self, String> {
        Self::start_with_wake(Some(home), interactive_ui, None)
    }

    pub fn start_with_wake(
        home: Option<&std::path::Path>,
        interactive_ui: bool,
        wake: Option<std::sync::Arc<dyn Fn() + Send + Sync>>,
    ) -> Result<Self, String> {
        let (data_lock, server, events) =
            startup::init(home, interactive_ui, "embedded backend starting", wake)?;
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
