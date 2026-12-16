use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use protocol::{RpcError, RpcRequest, RpcResponse, StreamEvent};
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

use super::{app_server::AppServer, rpc};

#[derive(Deserialize)]
struct Request {
    id: u64,
    request: Box<RawValue>,
}

#[derive(Deserialize)]
struct RequestEnvelopeId {
    id: u64,
}

#[derive(Serialize)]
struct Response {
    id: u64,
    response: RpcResponse<Box<RawValue>>,
}

const STDOUT_WRITER_CAPACITY: usize = 512;
const STDOUT_WRITE_BATCH_BYTES: usize = 64 * 1024;
const SHUTDOWN_DRAIN_TIMEOUT: Duration = Duration::from_secs(5);

pub(crate) async fn run(
    app: Arc<AppServer>,
    mut events: mpsc::Receiver<protocol::StreamEnvelope>,
) -> Result<(), String> {
    let mut input = BufReader::new(tokio::io::stdin()).lines();
    let (writer_tx, mut writer_rx) = mpsc::channel::<Vec<u8>>(STDOUT_WRITER_CAPACITY);
    let writer = tokio::spawn(async move {
        let mut output = tokio::io::stdout();
        while let Some(mut bytes) = writer_rx.recv().await {
            while bytes.len() < STDOUT_WRITE_BATCH_BYTES
                && let Ok(more) = writer_rx.try_recv()
            {
                bytes.extend_from_slice(&more);
            }
            output.write_all(&bytes).await.map_err(|e| format!("write desktop pipe: {e}"))?;
            output.flush().await.map_err(|e| format!("flush desktop pipe: {e}"))?;
        }
        Ok::<(), String>(())
    });
    let mut requests = JoinSet::new();
    let mut pending_requests: HashMap<tokio::task::Id, u64> = HashMap::new();
    let shutdown = CancellationToken::new();
    let result = async {
        let ready = encode_line(&protocol::StreamEnvelope {
            revision: app.revision(),
            event: StreamEvent::Ready,
        })?;
        writer_tx.send(ready).await.map_err(|_| "desktop pipe writer closed".to_string())?;
        let mut pending_write: Option<Vec<u8>> = None;
        let mut stdin_open = true;
        loop {
            if !stdin_open && requests.is_empty() && pending_write.is_none() {
                break;
            }
            tokio::select! {
                biased;
                permit = writer_tx.reserve(), if pending_write.is_some() => {
                    let permit = permit.map_err(|_| "desktop pipe writer closed".to_string())?;
                    permit.send(pending_write.take().expect("pending_write is guarded by is_some"));
                }
                line = input.next_line(), if stdin_open && pending_write.is_none() => {
                    let Some(line) = line.map_err(|e| format!("read desktop pipe: {e}"))? else {
                        stdin_open = false;
                        continue;
                    };
                    if line.trim().is_empty() {
                        continue;
                    }
                    let call: Request = match serde_json::from_str(&line) {
                        Ok(call) => call,
                        Err(error) => {
                            tracing::warn!(%error, "invalid desktop pipe envelope");
                            if let Ok(envelope) = serde_json::from_str::<RequestEnvelopeId>(&line) {
                                pending_write = Some(encode_line(&Response {
                                    id: envelope.id,
                                    response: RpcResponse::Error {
                                        error: RpcError::new(format!(
                                            "invalid desktop pipe envelope: {error}"
                                        )),
                                    },
                                })?);
                            }
                            continue;
                        }
                    };
                    let app = Arc::clone(&app);
                    let shutdown = shutdown.clone();
                    let call_id = call.id;
                    let handle = requests.spawn(async move {
                        let response = match serde_json::from_str::<RpcRequest>(call.request.get()) {
                            Ok(request) => rpc::handle(&app, request, &shutdown).await,
                            Err(error) => Err(RpcError::new(error)),
                        };
                        let response = match response {
                            Ok(result) => RpcResponse::Success { result },
                            Err(error) => RpcResponse::Error { error },
                        };
                        encode_line(&Response { id: call_id, response })
                    });
                    pending_requests.insert(handle.id(), call_id);
                }
                result = requests.join_next_with_id(), if !requests.is_empty() && pending_write.is_none() => {
                    pending_write = match result.expect("nonempty RPC task set") {
                        Ok((id, line)) => {
                            pending_requests.remove(&id);
                            Some(line?)
                        }
                        Err(join_error) => {
                            tracing::error!(error = %join_error, "RPC task failed");
                            pending_requests
                                .remove(&join_error.id())
                                .map(|id| {
                                    encode_line(&Response {
                                        id,
                                        response: RpcResponse::Error {
                                            error: RpcError::new("internal RPC task failed"),
                                        },
                                    })
                                })
                                .transpose()?
                        }
                    };
                }
                event = events.recv(), if pending_write.is_none() => {
                    let Some(frame) = event else { break };
                    pending_write = Some(encode_line(&frame)?);
                }
            }
        }
        Ok(())
    }
    .await;
    shutdown.cancel();
    if tokio::time::timeout(SHUTDOWN_DRAIN_TIMEOUT, async {
        while let Some(joined) = requests.join_next().await {
            if let Err(error) = joined {
                tracing::error!(%error, "accepted RPC task failed during shutdown");
            }
        }
    })
    .await
    .is_err()
    {
        tracing::warn!(
            remaining = requests.len(),
            timeout_secs = SHUTDOWN_DRAIN_TIMEOUT.as_secs(),
            "timed out waiting for in-flight RPC tasks to drain during shutdown"
        );
        requests.abort_all();
    }
    app.shutdown().await;
    if result.is_ok() {
        while let Ok(frame) = events.try_recv() {
            if let Ok(bytes) = encode_line(&frame)
                && writer_tx.send(bytes).await.is_err()
            {
                break;
            }
        }
    }
    drop(writer_tx);
    let write_result = writer
        .await
        .map_err(|error| format!("desktop pipe writer task failed: {error}"))
        .and_then(|res| res);
    write_result.and(result)
}

fn encode_line(value: &impl Serialize) -> Result<Vec<u8>, String> {
    let mut bytes = serde_json::to_vec(value).map_err(|e| e.to_string())?;
    bytes.push(b'\n');
    Ok(bytes)
}
