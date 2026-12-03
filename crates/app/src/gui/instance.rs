use std::fmt::Write as _;
use std::fs::{File, TryLockError};
use std::io;
use std::path::Path;
use std::time::{Duration, Instant};

use interprocess::local_socket::tokio::{Listener, Stream, prelude::*};
use interprocess::local_socket::{GenericNamespaced, ListenerOptions};
use sha2::{Digest, Sha256};

use crate::startup;

pub(super) async fn acquire(home: &Path) -> Result<Option<(File, Listener)>, String> {
    let canonical = home.canonicalize().map_err(|error| error.to_string())?;
    let key = Sha256::digest(app_core::workspace_key(&canonical).as_bytes());
    let mut pipe = String::with_capacity("singularity-".len() + key.len() * 2);
    pipe.push_str("singularity-");
    for byte in key {
        let _ = write!(pipe, "{byte:02x}");
    }
    let name = pipe.to_ns_name::<GenericNamespaced>().map_err(|error| error.to_string())?;
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        match startup::lock(home) {
            Ok(lock) => {
                let listener = ListenerOptions::new()
                    .name(name)
                    .create_tokio()
                    .map_err(|error| format!("cannot listen for desktop activation: {error}"))?;
                return Ok(Some((lock, listener)));
            }
            Err(TryLockError::WouldBlock) if Instant::now() < deadline => {
                match tokio::time::timeout_at(deadline.into(), Stream::connect(name.borrow())).await {
                    Ok(Ok(_)) => return Ok(None),
                    Ok(Err(error)) if error.kind() == io::ErrorKind::NotFound => {
                        tokio::time::sleep(Duration::from_millis(50)).await;
                    }
                    Ok(Err(error)) => return Err(format!("cannot activate desktop: {error}")),
                    Err(_) => return Err(startup::lock_message(home, &TryLockError::WouldBlock)),
                }
            }
            Err(error) => return Err(startup::lock_message(home, &error)),
        }
    }
}
