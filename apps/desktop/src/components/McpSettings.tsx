import { X } from 'lucide-react'
import { useCallback, useEffect, useRef, useState, type FormEvent } from 'react'
import { appStore } from '../appStore'
import type { McpConnectionState, McpServerInput, McpServerState } from '../protocol'
import { errorMessage } from '../rpcClient'
import { ConfirmDialog, Dialog } from './Dialog'
import { Disclosure } from './Disclosure'
import { ExpandChevron } from './ExpandChevron'

type ModalState =
  | { kind: 'closed' }
  | { kind: 'create' }
  | { kind: 'edit'; server: McpServerInput }
  | { kind: 'remove'; server: McpServerInput }

const connectionLabels: Record<McpConnectionState['status'], string> = {
  not_connected: '尚未连接', connecting: '连接中…', connected: '已连接', failed: '连接失败',
}

export function McpSettings({ workspaceRoot }: { workspaceRoot: string | null }) {
  const [busy, setBusy] = useState(false)
  const [reconnecting, setReconnecting] = useState(0)
  const [servers, setServers] = useState<McpServerState[]>([])
  const [loading, setLoading] = useState(true)
  const [loadError, setLoadError] = useState<string | null>(null)
  const [mutationError, setMutationError] = useState<string | null>(null)
  const [expanded, setExpanded] = useState<string | null>(null)
  const [modal, setModal] = useState<ModalState>({ kind: 'closed' })
  const requestId = useRef(0)
  const workspaceEpoch = useRef(0)
  const reconnectIds = useRef(new Map<string, number>())

  const load = useCallback(async () => {
    const id = ++requestId.current
    try {
      const servers = await appStore.transport.rpc('mcp.list', { workspaceRoot })
      if (id === requestId.current) {
        setLoadError(null)
        setServers(servers)
      }
    } catch (error) {
      if (id === requestId.current) {
        setLoadError(errorMessage(error, '读取 MCP 配置失败。'))
      }
    } finally {
      if (id === requestId.current) setLoading(false)
    }
  }, [workspaceRoot])

  useEffect(() => {
    workspaceEpoch.current += 1
    reconnectIds.current.clear()
    setModal({ kind: 'closed' })
    setExpanded(null)
    setLoading(true)
    setLoadError(null)
    setMutationError(null)
    void load()
    return () => {
      requestId.current += 1
      workspaceEpoch.current += 1
    }
  }, [load])

  const hasConnecting = servers.some(server => server.connection.status === 'connecting')
  useEffect(() => {
    if (busy || loading || loadError || reconnecting > 0 || !hasConnecting) return
    const timer = window.setTimeout(() => {
      void load()
    }, 1000)
    return () => window.clearTimeout(timer)
  }, [busy, loading, loadError, reconnecting, hasConnecting, servers, load])

  async function reconnect(serverId: string) {
    const epoch = workspaceEpoch.current
    const id = (reconnectIds.current.get(serverId) ?? 0) + 1
    reconnectIds.current.set(serverId, id)
    setReconnecting(count => count + 1)
    setServers(current => current.map(state => state.server.serverId === serverId
      ? { ...state, connection: { status: 'connecting' } } : state))
    try {
      const result = await appStore.transport.rpc('mcp.reconnect', { serverId, workspaceRoot })
      if (epoch === workspaceEpoch.current && reconnectIds.current.get(serverId) === id) {
        setServers(current => current.map(state => state.server.serverId === serverId ? result : state))
      }
    } catch (error) {
      if (epoch === workspaceEpoch.current && reconnectIds.current.get(serverId) === id) {
        setServers(current => current.map(state => state.server.serverId === serverId
          ? { ...state, connection: { status: 'failed', error: errorMessage(error, '连接 MCP 失败。') } } : state))
      }
    } finally {
      setReconnecting(count => Math.max(0, count - 1))
    }
  }

  async function mutate(action: () => Promise<McpServerState[]>) {
    if (busy) return false
    setBusy(true)
    setMutationError(null)
    const id = ++requestId.current
    workspaceEpoch.current += 1
    reconnectIds.current.clear()
    try {
      const servers = await action()
      if (id !== requestId.current) return false
      setLoadError(null)
      setServers(servers)
      setLoading(false)
      return true
    } catch (error) {
      if (id === requestId.current) setMutationError(errorMessage(error, '保存 MCP 配置失败。'))
      return false
    } finally { setBusy(false) }
  }

  async function retryLoad() {
    if (busy) return
    setBusy(true)
    setLoading(true)
    setLoadError(null)
    try {
      await load()
    } finally { setBusy(false) }
  }

  const closeModal = () => { if (!busy) { setMutationError(null); setModal({ kind: 'closed' }) } }

  return <section aria-label="MCP" aria-busy={loading}>
    {loadError && <p role="alert" className="form-error">{loadError} <button type="button" className="quiet-button" disabled={busy || loading} onClick={() => void retryLoad()}>重新读取</button></p>}
    <div className="settings-group">
      {servers.map(result => {
        const { server, connection } = result
        const open = expanded === server.serverId
        const transportLabel = server.transport.type === 'stdio' ? 'stdio' : 'HTTP'
        const endpoint = server.transport.type === 'stdio' ? `${server.transport.command} ${server.transport.args.join(' ')}`.trim() : server.transport.url
        const hasDetails = connection.status === 'failed' || (connection.status === 'connected' && connection.tools.length > 0)
        return <div key={server.serverId}>
          <div className="sg-row-head mcp-row-head">
            <button type="button" className="sg-provider-toggle" aria-expanded={open} aria-controls={`mcp-tools-${server.serverId}`} onClick={() => setExpanded(open ? null : server.serverId)}>
              <span className="row-card-title">
                <strong>{server.serverId}</strong>
                <small className="mcp-endpoint-inline">{transportLabel} · {endpoint}</small>
              </span>
              <span className={`mcp-status status-${connection.status}`}>
                {connection.status === 'connected' ? `${connection.tools.length} 个工具` : connectionLabels[connection.status]}
              </span>
              <ExpandChevron expanded={open} size={15} />
            </button>
            {open && <span className="sg-row-actions">
              <button type="button" className="quiet-button" disabled={busy || loading} aria-label={`编辑 MCP ${server.serverId}`} onClick={() => { setMutationError(null); setModal({ kind: 'edit', server }) }}>编辑</button>
              <button type="button" className="quiet-button danger" disabled={busy || loading} aria-label={`删除 MCP ${server.serverId}`} onClick={() => { setMutationError(null); setModal({ kind: 'remove', server }) }}>删除</button>
            </span>}
          </div>
          {hasDetails && (
            <Disclosure open={open}><div id={`mcp-tools-${server.serverId}`} className="mcp-tools">
              {connection.status === 'failed' && <>
                {connection.error && <p role="alert" className="form-error">{connection.error}</p>}
                <button type="button" className="secondary-button small" disabled={busy || loading} onClick={() => void reconnect(server.serverId)}>重试连接</button>
              </>}
              {connection.status === 'connected' && connection.tools.length > 0 && <div className="mcp-tool-list">
                {connection.tools.map(tool => <div key={tool.name} className="mcp-tool"><strong>{tool.name}</strong>{tool.description && <p>{tool.description}</p>}</div>)}
              </div>}
            </div></Disclosure>
          )}
        </div>
      })}
      <button type="button" className="settings-row settings-add" disabled={busy || loading} onClick={() => { setMutationError(null); setModal({ kind: 'create' }) }}>添加 MCP</button>
    </div>
    <Dialog open={modal.kind === 'create' || modal.kind === 'edit'} onClose={closeModal} labelledBy="mcp-editor-title" className="mcp-editor-modal">
      <header className="modal-header"><h2 id="mcp-editor-title">{modal.kind === 'create' ? '添加 MCP' : '编辑 MCP'}</h2><button type="button" className="icon-button" aria-label="关闭" disabled={busy} onClick={closeModal}><X size={18} /></button></header>
      {(modal.kind === 'create' || modal.kind === 'edit') && (
        <McpEditor
          key={modal.kind === 'create' ? 'new' : modal.server.serverId}
          server={modal.kind === 'edit' ? modal.server : undefined}
          onCancel={closeModal}
          busy={busy}
          error={mutationError}
          onSave={async server => {
            if (modal.kind === 'create' && servers.some(current => current.server.serverId === server.serverId)) throw new Error('该 MCP 名称已存在，请编辑已有服务器。')
            if (await mutate(() => appStore.transport.rpc('mcp.save', { server, workspaceRoot }))) {
              setMutationError(null)
              setModal({ kind: 'closed' })
            }
          }}
        />
      )}
    </Dialog>
    <ConfirmDialog
      open={modal.kind === 'remove'}
      onClose={closeModal}
      onConfirm={() => {
        if (modal.kind !== 'remove') return
        const targetId = modal.server.serverId
        void mutate(() => appStore.transport.rpc('mcp.remove', { serverId: targetId, workspaceRoot })).then(saved => {
          if (saved) { setMutationError(null); setModal({ kind: 'closed' }) }
        })
      }}
      title="删除 MCP"
      message={`删除“${modal.kind === 'remove' ? modal.server.serverId : ''}”的配置？`}
      confirmLabel="删除"
      danger
      pending={busy}
      error={mutationError}
    />
  </section>
}

function McpEditor({ server, busy, error, onSave, onCancel }: { server?: McpServerInput; onCancel: () => void; busy: boolean; error: string | null; onSave: (server: McpServerInput) => Promise<void> }) {
  const [id, setId] = useState(server?.serverId ?? '')
  const [type, setType] = useState(server?.transport.type ?? 'stdio')
  const stdio = server?.transport.type === 'stdio' ? server.transport : null
  const http = server?.transport.type === 'http' ? server.transport : null
  const [command, setCommand] = useState(stdio?.command ?? '')
  const [args, setArgs] = useState(JSON.stringify(stdio?.args ?? [], null, 2))
  const [cwd, setCwd] = useState(stdio?.cwd ?? '')
  const [env, setEnv] = useState(JSON.stringify(stdio?.env ?? {}, null, 2))
  const [url, setUrl] = useState(http?.url ?? '')
  const [headers, setHeaders] = useState(JSON.stringify(http?.headers ?? {}, null, 2))
  const [startup, setStartup] = useState(String(server?.startupTimeoutSec ?? 30))
  const [timeout, setTimeout] = useState(String(server?.toolTimeoutSec ?? 120))
  const [failure, setFailure] = useState<string | null>(null)

  async function save(event: FormEvent) {
    event.preventDefault()
    if (busy) return
    setFailure(null)
    try {
      const parsedArgs: unknown = type === 'stdio' ? JSON.parse(args) : []
      if (!Array.isArray(parsedArgs) || !parsedArgs.every((value): value is string => typeof value === 'string')) throw new Error('参数必须是字符串组成的 JSON 数组。')
      const startupTimeoutSec = positiveInteger(startup, '连接超时')
      const toolTimeoutSec = positiveInteger(timeout, '调用超时')
      await onSave({ serverId: id.trim(), startupTimeoutSec, toolTimeoutSec,
        transport: type === 'stdio' ? { type, command: command.trim(), args: parsedArgs, cwd: cwd.trim() || null, env: stringMap(env, '环境变量') }
          : { type, url: url.trim(), headers: stringMap(headers, '请求头') },
      })
    } catch (error) { setFailure(errorMessage(error, '配置格式无效。')) }
  }

  return <form className="sg-editor mcp-editor" onSubmit={event => void save(event)}>
    <fieldset className="mcp-editor-scroll" disabled={busy}>
      <label className="sg-field"><span>名称</span><input className="input" data-autofocus={!server ? '' : undefined} aria-label="MCP 名称" required pattern="[A-Za-z0-9_\-]+" disabled={!!server} value={id} onChange={event => setId(event.target.value)} /></label>
      <label className="sg-field"><span>连接方式</span><select className="input" aria-label="MCP 连接方式" value={type} onChange={event => setType(event.target.value as typeof type)}><option value="stdio">本地进程（stdio）</option><option value="http">远程服务（Streamable HTTP）</option></select></label>
      {type === 'stdio' ? <>
        <label className="sg-field"><span>命令</span><input className="input" data-autofocus={server ? '' : undefined} aria-label="MCP 命令" required value={command} onChange={event => setCommand(event.target.value)} /></label>
        <label className="sg-field"><span>参数</span><textarea className="input" aria-label="MCP 参数" placeholder='["--flag", "value"]' rows={3} value={args} onChange={event => setArgs(event.target.value)} /></label>
        <label className="sg-field"><span>工作目录</span><input className="input" aria-label="MCP 工作目录" placeholder="默认使用项目目录" value={cwd} onChange={event => setCwd(event.target.value)} /></label>
        <label className="sg-field"><span>环境变量</span><textarea className="input" aria-label="MCP 环境变量" placeholder='{"KEY": "VALUE"}' rows={3} spellCheck={false} value={env} onChange={event => setEnv(event.target.value)} /></label>
      </> : <>
        <label className="sg-field"><span>服务地址</span><input className="input" data-autofocus={server ? '' : undefined} aria-label="MCP 服务地址" type="url" required value={url} onChange={event => setUrl(event.target.value)} /></label>
        <label className="sg-field"><span>请求头</span><textarea className="input" aria-label="MCP 请求头" placeholder='{"Authorization": "Bearer ..."}' rows={3} spellCheck={false} value={headers} onChange={event => setHeaders(event.target.value)} /></label>
      </>}
      <div className="mcp-timeouts">
        <label className="sg-field">
          <span>连接超时</span>
          <span className="mcp-timeout-input">
            <input
              className="input"
              aria-label="MCP 连接超时"
              type="number"
              min={1}
              step={1}
              required
              value={startup}
              onChange={event => setStartup(event.target.value)}
            />
            <span>秒</span>
          </span>
        </label>
        <label className="sg-field">
          <span>调用超时</span>
          <span className="mcp-timeout-input">
            <input
              className="input"
              aria-label="MCP 调用超时"
              type="number"
              min={1}
              step={1}
              required
              value={timeout}
              onChange={event => setTimeout(event.target.value)}
            />
            <span>秒</span>
          </span>
        </label>
      </div>
      {(failure || error) && <p role="alert" className="form-error">{failure || error}</p>}
    </fieldset>
    <footer><button type="button" className="secondary-button" disabled={busy} onClick={onCancel}>取消</button><button type="submit" className="primary-button" disabled={busy}>{busy ? '保存中…' : '保存'}</button></footer>
  </form>
}

function positiveInteger(raw: string, label: string): number {
  const value = Number(raw.trim())
  if (!Number.isInteger(value) || value < 1) throw new Error(`${label}必须是大于 0 的整数。`)
  return value
}

function stringMap(text: string, label: string): Record<string, string> {
  const parsed: unknown = JSON.parse(text)
  if (parsed === null || typeof parsed !== 'object' || Array.isArray(parsed) || !Object.values(parsed).every(value => typeof value === 'string')) throw new Error(`${label}必须是值为字符串的 JSON 对象。`)
  return parsed as Record<string, string>
}
