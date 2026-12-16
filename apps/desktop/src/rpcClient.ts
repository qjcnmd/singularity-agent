import { desktopBridge } from './desktopBridge'
import type {
  RpcMethod,
  RpcParams,
  RpcResponse,
  RpcResult,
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

export interface RpcClientHooks {
  connect?: (onFrame: (frame: StreamEnvelope) => void) => Promise<StreamEnvelope>
  rpc?: <M extends RpcMethod>(method: M, params: RpcParams<M>) => Promise<RpcResponse<M>>
}

export class RpcClient {
  private readonly onFrame: (frame: StreamEnvelope) => void
  private readonly hooks: RpcClientHooks

  constructor(
    onFrame: (frame: StreamEnvelope) => void,
    hooks: RpcClientHooks = {},
  ) {
    this.onFrame = onFrame
    this.hooks = hooks
  }

  start(): Promise<StreamEnvelope> {
    const onFrame = (frame: StreamEnvelope) => this.onFrame(frame)
    return this.hooks.connect ? this.hooks.connect(onFrame) : desktopBridge.connect(onFrame)
  }

  async rpc<M extends RpcMethod>(method: M, params: RpcParams<M>): Promise<RpcResult<M>> {
    let envelope: RpcResponse<M>
    try {
      envelope = await (this.hooks.rpc ? this.hooks.rpc(method, params) : desktopBridge.rpc(method, params))
    } catch {
      throw new RpcFailure('工作台后端不可用。')
    }
    if (envelope.type === 'error') {
      throw new RpcFailure(envelope.error.message)
    }
    return envelope.result
  }
}
