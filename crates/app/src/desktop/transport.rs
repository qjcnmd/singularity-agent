use std::sync::Arc;
use std::time::Duration;

use protocol::{RpcError, RpcRequest, StreamEnvelope, StreamEvent, TurnEvent};
use serde::Deserialize;
use serde_json::value::RawValue;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;

use super::app_server::AppServer;
use super::rpc::{self, encode_error, encode_line};
use crate::runtime::TrackedTasks;

#[derive(Deserialize)]
struct Request {
    id: u64,
    request: Box<RawValue>,
}

#[derive(Deserialize)]
struct RequestEnvelopeId {
    id: u64,
}

const STDOUT_WRITER_CAPACITY: usize = 512;
const STDOUT_WRITE_BATCH_BYTES: usize = 64 * 1024;
const SHUTDOWN_DRAIN_TIMEOUT: Duration = Duration::from_secs(5);

type Requests = TrackedTasks<u64, Result<Vec<u8>, String>>;

pub(crate) async fn run(app: AppServer, mut events: mpsc::Receiver<StreamEnvelope>) -> Result<(), String> {
    let app = Arc::new(app);
    let (writer_tx, writer_rx) = mpsc::channel(STDOUT_WRITER_CAPACITY);
    let writer = tokio::spawn(write_stdout(writer_rx));
    let mut requests = TrackedTasks::new();
    let result = serve(&app, &mut events, &mut requests, &writer_tx).await;
    app.cancel_requests();
    let drain = async {
        while let Some((_, joined)) = requests.join_next().await {
            if let Err(error) = joined {
                tracing::error!(%error, "accepted RPC task failed during shutdown");
            }
        }
    };
    if tokio::time::timeout(SHUTDOWN_DRAIN_TIMEOUT, drain).await.is_err() {
        tracing::warn!(
            remaining = requests.pending().len(),
            timeout_secs = SHUTDOWN_DRAIN_TIMEOUT.as_secs(),
            "timed out waiting for in-flight RPC tasks to drain during shutdown"
        );
        requests.abort_all();
    }
    app.shutdown().await;
    if result.is_ok() {
        while let Ok(frame) = events.try_recv() {
            if let Ok(Some(bytes)) = encode_event(&frame)
                && writer_tx.send(bytes).await.is_err()
            {
                break;
            }
        }
    }
    drop(writer_tx);
    writer.await.map_err(|error| format!("stdio rpc writer task failed: {error}"))??;
    result
}

async fn serve(
    app: &Arc<AppServer>,
    events: &mut mpsc::Receiver<StreamEnvelope>,
    requests: &mut Requests,
    writer: &mpsc::Sender<Vec<u8>>,
) -> Result<(), String> {
    let mut input = BufReader::new(tokio::io::stdin()).lines();
    let mut stdin_open = true;
    let ready = encode_line(&StreamEnvelope {
        revision: app.revision(),
        event: StreamEvent::Ready,
    })?;
    writer.send(ready).await.map_err(|_| "stdio rpc writer closed")?;
    while stdin_open || !requests.is_empty() {
        let bytes = tokio::select! {
            biased;
            line = input.next_line(), if stdin_open => {
                let Some(line) = line.map_err(|e| format!("read stdio rpc: {e}"))? else {
                    stdin_open = false;
                    continue;
                };
                if line.trim().is_empty() {
                    continue;
                }
                match serde_json::from_str::<Request>(&line) {
                    Ok(call) => {
                        requests.spawn(call.id, call.execute(Arc::clone(app)));
                        continue;
                    }
                    Err(error) => {
                        tracing::warn!(%error, "invalid stdio rpc envelope");
                        let Ok(envelope) = serde_json::from_str::<RequestEnvelopeId>(&line) else {
                            continue;
                        };
                        encode_error(envelope.id, RpcError::new(format!("invalid stdio rpc envelope: {error}")))?
                    }
                }
            }
            Some((call_id, result)) = requests.join_next() => match result {
                Ok(line) => line?,
                Err(error) => {
                    tracing::error!(%error, "RPC task failed");
                    encode_error(call_id, RpcError::new("internal RPC task failed"))?
                }
            },
            event = events.recv() => {
                let Some(frame) = event else { break };
                let Some(bytes) = encode_event(&frame)? else { continue };
                bytes
            }
        };
        writer.send(bytes).await.map_err(|_| "stdio rpc writer closed")?;
    }
    Ok(())
}

impl Request {
    async fn execute(self, app: Arc<AppServer>) -> Result<Vec<u8>, String> {
        let result = match serde_json::from_str::<RpcRequest>(self.request.get()) {
            Ok(request) => rpc::handle(&app, self.id, request).await,
            Err(error) => Err(RpcError::new(error)),
        };
        result.or_else(|error| encode_error(self.id, error))
    }
}

fn encode_event(frame: &StreamEnvelope) -> Result<Option<Vec<u8>>, String> {
    if matches!(&frame.event, StreamEvent::TurnEvent { payload, .. }
        if matches!(payload.event, TurnEvent::ToolPreparing(_)))
    {
        return Ok(None);
    }
    encode_line(frame).map(Some)
}

async fn write_stdout(mut rx: mpsc::Receiver<Vec<u8>>) -> Result<(), String> {
    let mut output = tokio::io::stdout();
    let mut batch = Vec::with_capacity(STDOUT_WRITE_BATCH_BYTES);
    while let Some(bytes) = rx.recv().await {
        batch.clear();
        batch.extend_from_slice(&bytes);
        while batch.len() < STDOUT_WRITE_BATCH_BYTES
            && let Ok(more) = rx.try_recv()
        {
            batch.extend_from_slice(&more);
        }
        output.write_all(&batch).await.map_err(|e| format!("write stdio rpc: {e}"))?;
        output.flush().await.map_err(|e| format!("flush stdio rpc: {e}"))?;
    }
    Ok(())
}
