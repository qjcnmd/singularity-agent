import { execFileSync, spawn } from 'node:child_process'
import { createHash } from 'node:crypto'
import { existsSync, mkdirSync } from 'node:fs'
import { createServer } from 'node:http'
import { dirname, join, resolve } from 'node:path'
import { createInterface } from 'node:readline'
import { fileURLToPath } from 'node:url'

const WS_GUID = '258EAFA5-E914-47DA-95CA-C5AB0DC85B11'
const desktopDir = resolve(dirname(fileURLToPath(import.meta.url)), '..')
const repoRoot = resolve(desktopDir, '..', '..')

function resolveBackendBinary() {
  if (process.env.SINGULARITY_BIN) return resolve(process.env.SINGULARITY_BIN)
  const meta = JSON.parse(execFileSync('cargo', ['metadata', '--format-version', '1', '--no-deps', '--locked'], { cwd: repoRoot, encoding: 'utf8' }))
  return join(meta.target_directory, 'debug', process.platform === 'win32' ? 'singularity.exe' : 'singularity')
}

function sendWsFrame(socket, payload, opcode = 0x1) {
  if (socket.destroyed || !socket.writable) return
  const data = Buffer.isBuffer(payload) ? payload : Buffer.from(payload, 'utf8')
  const len = data.length
  const header = len < 126
    ? Buffer.from([0x80 | opcode, len])
    : len < 65536
      ? Buffer.from([0x80 | opcode, 126, (len >> 8) & 0xff, len & 0xff])
      : (() => { const h = Buffer.alloc(10); h[0] = 0x80 | opcode; h[1] = 127; h.writeBigUInt64BE(BigInt(len), 2); return h })()
  socket.write(Buffer.concat([header, data]))
}

function attachWsClient(socket, onMessage, onClose) {
  let buf = Buffer.alloc(0)
  let fragments = []
  socket.on('data', chunk => {
    buf = Buffer.concat([buf, chunk])
    while (buf.length >= 2) {
      const fin = (buf[0] & 0x80) !== 0, opcode = buf[0] & 0x0f, masked = (buf[1] & 0x80) !== 0
      let len = buf[1] & 0x7f, offset = 2
      if (len === 126) { if (buf.length < 4) return; len = buf.readUInt16BE(2); offset = 4 }
      else if (len === 127) { if (buf.length < 10) return; len = Number(buf.readBigUInt64BE(2)); offset = 10 }
      const need = offset + (masked ? 4 : 0) + len
      if (buf.length < need) return
      const payload = Buffer.alloc(len)
      if (masked) {
        const mask = buf.subarray(offset, offset + 4), raw = buf.subarray(offset + 4, need)
        for (let i = 0; i < len; i += 1) payload[i] = raw[i] ^ mask[i & 3]
      } else buf.copy(payload, 0, offset, need)
      buf = buf.subarray(need)
      if (opcode === 0x8) { sendWsFrame(socket, Buffer.alloc(0), 0x8); socket.end(); return }
      if (opcode === 0x9) { sendWsFrame(socket, payload, 0xa); continue }
      if (opcode === 0x1 || opcode === 0x0) {
        fragments.push(payload)
        if (fin) { onMessage(Buffer.concat(fragments).toString('utf8')); fragments = [] }
      }
    }
  })
  socket.on('close', onClose)
  socket.on('error', onClose)
}

const bin = resolveBackendBinary()
if (!existsSync(bin)) {
  console.error(`Backend binary missing: ${bin}\nBuild first: cargo build -p app --bin singularity --locked`)
  process.exit(1)
}
const home = process.env.SINGULARITY_HOME ? resolve(process.env.SINGULARITY_HOME) : resolve(repoRoot, 'outputs', 'dev-preview-home')
mkdirSync(home, { recursive: true })

const backend = spawn(bin, { cwd: repoRoot, env: { ...process.env, SINGULARITY_HOME: home, SINGULARITY_INTERACTIVE_UI: '1' }, stdio: ['pipe', 'pipe', 'inherit'] })
const clients = new Set(), pending = new Map()
let nextBridgeId = 1, lastRevision = 0
let vite = null, shuttingDown = false

const server = createServer((_req, res) => { res.writeHead(426).end('WebSocket bridge only') })
function shutdown(code = 0) {
  if (shuttingDown) return
  shuttingDown = true
  for (const sock of clients) sock.destroy()
  server.close()
  if (vite && !vite.killed && vite.exitCode === null) vite.kill()
  if (!backend.killed && backend.exitCode === null) {
    backend.stdin.end()
    setTimeout(() => { if (backend.exitCode === null) backend.kill() }, 1500).unref()
  }
  process.exitCode = code
}
backend.once('exit', code => { if (!shuttingDown) { console.error(`[dev-bridge] backend exited (${code})`); shutdown(code ?? 1) } })
process.on('SIGINT', () => shutdown(0))
process.on('SIGTERM', () => shutdown(0))

createInterface({ input: backend.stdout }).on('line', line => {
  if (!line.trim()) return
  let msg
  try { msg = JSON.parse(line) } catch { return }
  if (typeof msg.id === 'number') {
    const target = pending.get(msg.id)
    if (target) { pending.delete(msg.id); sendWsFrame(target.socket, JSON.stringify({ id: target.clientId, response: msg.response })) }
    return
  }
  if (typeof msg.revision === 'number') lastRevision = Math.max(lastRevision, msg.revision)
  for (const sock of clients) sendWsFrame(sock, line)
})

server.on('upgrade', (req, socket) => {
  const key = req.headers['sec-websocket-key']
  if (typeof key !== 'string') { socket.destroy(); return }
  const accept = createHash('sha1').update(key + WS_GUID).digest('base64')
  socket.write(`HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: ${accept}\r\n\r\n`)
  clients.add(socket)
  attachWsClient(socket, text => {
    let msg
    try { msg = JSON.parse(text) } catch { return }
    if (msg?.type === 'connect') { sendWsFrame(socket, JSON.stringify({ type: 'ready', revision: lastRevision })); return }
    if (typeof msg?.id === 'number' && msg.request && backend.stdin.writable) {
      const bridgeId = nextBridgeId++
      pending.set(bridgeId, { socket, clientId: msg.id })
      backend.stdin.write(`${JSON.stringify({ id: bridgeId, request: msg.request })}\n`)
    }
  }, () => {
    clients.delete(socket)
    for (const [id, entry] of pending) if (entry.socket === socket) pending.delete(id)
  })
})

server.listen(Number(process.env.SINGULARITY_BRIDGE_PORT ?? 0), '127.0.0.1', () => {
  if (shuttingDown || backend.exitCode !== null) { shutdown(backend.exitCode ?? 1); return }
  const wsUrl = `ws://127.0.0.1:${server.address().port}`
  console.log(`[dev-bridge] backend=${bin}\n[dev-bridge] SINGULARITY_HOME=${home}\n[dev-bridge] ws=${wsUrl}`)
  vite = spawn(process.execPath, [resolve(desktopDir, 'node_modules', 'vite', 'bin', 'vite.js'), ...process.argv.slice(2)], {
    cwd: desktopDir, stdio: 'inherit', env: { ...process.env, SINGULARITY_DEV_BRIDGE: '1', SINGULARITY_BRIDGE_WS_URL: wsUrl },
  })
  vite.once('exit', code => shutdown(code ?? 0))
})
