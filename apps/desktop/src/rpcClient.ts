import { Channel, invoke } from '@tauri-apps/api/core'
import type {
  RpcResponse,
  RpcMethod, RpcParams, RpcResult,
  StreamEnvelope,
} from './protocol'

class RpcFailure extends Error {
  constructor(message: string) {
    super(message)
    this.name = 'RpcFailure'
  }
}

export function errorMessage(error: unknown, fallback?: string): string {
  return error instanceof Error ? error.message : fallback ?? String(error)
}

export class RpcClient {
  constructor(
    private readonly onFrame: (frame: StreamEnvelope) => void,
    private readonly onConnectError?: (error: unknown) => void,
  ) {}

  start(): void {
    const channel = new Channel<StreamEnvelope>(frame => this.onFrame(frame))
    void invoke<StreamEnvelope>('desktop_connect', { channel }).then(
      frame => this.onFrame(frame),
      error => { this.onConnectError?.(error) },
    )
  }

  async rpc<M extends RpcMethod>(method: M, params: RpcParams<M>): Promise<RpcResult<M>> {
    let envelope: RpcResponse<M>
    try {
      envelope = await invoke<RpcResponse<M>>('desktop_rpc', { request: { method, params } })
    } catch {
      throw new RpcFailure('工作台后端不可用。')
    }
    if (envelope.type === 'error') {
      throw new RpcFailure(envelope.error.message)
    }
    return envelope.result
  }
}
