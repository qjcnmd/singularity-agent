import { app, BrowserWindow, dialog, ipcMain, Menu, nativeImage, nativeTheme, net, protocol, shell, Tray } from 'electron'
import { join, resolve, relative, isAbsolute } from 'node:path'
import { fileURLToPath, pathToFileURL } from 'node:url'
import { homedir } from 'node:os'
import { createHash } from 'node:crypto'
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs'
import { Backend } from './backend.js'
import {
  APP_ENTRY,
  APP_NAME,
  APP_SCHEME,
  BACKEND_BINARY,
  DATA_DIR_NAME,
  HOME_ENV_VAR,
  IPC_CHANNELS,
} from '../src/identity.js'
import type { DirectoryPickResult, RpcResponse } from '../src/protocol.generated.js'

function resolveHome(): string {
  const raw = process.env[HOME_ENV_VAR]
  if (raw !== undefined && raw.trim() !== '') {
    if (!isAbsolute(raw)) {
      throw new Error(`${HOME_ENV_VAR} must be an absolute path: ${raw}`)
    }
    return resolve(raw)
  }
  return resolve(join(homedir(), DATA_DIR_NAME))
}

const home = resolveHome()
const userDataDir = join(app.getPath('appData'), APP_NAME, createHash('sha256').update(home.toLowerCase()).digest('hex').slice(0, 16))
app.setPath('userData', userDataDir)
const themeFile = join(userDataDir, 'theme')

function readSavedTheme(): 'light' | 'dark' {
  try {
    return readFileSync(themeFile, 'utf8').trim() === 'dark' ? 'dark' : 'light'
  } catch {
    return 'light'
  }
}

function titleBarOverlay(theme: 'light' | 'dark'): Electron.TitleBarOverlayOptions {
  return {
    color: '#00000000',
    symbolColor: theme === 'dark' ? '#ececec' : '#171717',
    height: 44,
  }
}
protocol.registerSchemesAsPrivileged([{ scheme: APP_SCHEME, privileges: { standard: true, secure: true, supportFetchAPI: true } }])
let window: BrowserWindow
let tray: Tray
let backend: Backend
let subscribed = false
let quitting = false
let stopping = false
let reloading = false
let nextFlushId = 0
let picker: Promise<Electron.OpenDialogReturnValue> | null = null

function show(): void {
  if (!window || window.isDestroyed()) return
  if (window.isMinimized()) window.restore()
  window.show()
  window.focus()
}

function isAppEntry(url: string): boolean {
  return url.split('#', 1)[0] === APP_ENTRY
}

function isTrustedSender(event: Electron.IpcMainInvokeEvent | Electron.IpcMainEvent): boolean {
  return event.sender === window.webContents && event.senderFrame !== null
    && event.senderFrame === window.webContents.mainFrame && isAppEntry(event.senderFrame.url)
}

function trusted(event: Electron.IpcMainInvokeEvent): void {
  if (!isTrustedSender(event)) throw new Error('Untrusted desktop IPC sender')
}

async function flushPersistence(): Promise<void> {
  if (!window || window.isDestroyed() || window.webContents.isCrashed()) return
  const frame = window.webContents.mainFrame
  if (!isAppEntry(frame.url)) return
  const id = ++nextFlushId
  await new Promise<void>(resolve => {
    const finish = () => {
      clearTimeout(timer)
      ipcMain.removeListener(IPC_CHANNELS.persistenceFlushed, acknowledge)
      resolve()
    }
    const acknowledge = (event: Electron.IpcMainEvent, received: number) => {
      if (received === id && event.senderFrame === frame && isTrustedSender(event)) finish()
    }
    const timer = setTimeout(finish, 1500)
    ipcMain.on(IPC_CHANNELS.persistenceFlushed, acknowledge)
    try { frame.send(IPC_CHANNELS.flushPersistence, id) } catch { finish() }
  })
}

async function reloadWindow(): Promise<void> {
  if (stopping || reloading) return
  reloading = true
  try {
    await flushPersistence()
    if (!stopping && !window.isDestroyed()) await window.loadURL(APP_ENTRY)
  } finally {
    reloading = false
  }
}

async function start(): Promise<void> {
  const assets = join(app.getAppPath(), 'dist')
  const icon = nativeImage.createFromPath(join(app.getAppPath(), 'resources', 'icon.png'))
  protocol.handle(APP_SCHEME, request => {
    const url = new URL(request.url)
    const file = resolve(assets, '.' + decodeURIComponent(url.pathname === '/' ? '/index.html' : url.pathname))
    const path = relative(assets, file)
    if (url.host !== 'app' || path.startsWith('..') || isAbsolute(path)) return new Response('Not found', { status: 404 })
    return net.fetch(pathToFileURL(file).href)
  })
  backend = new Backend(app.isPackaged ? join(process.resourcesPath, 'runtime', BACKEND_BINARY) : join(app.getAppPath(), 'desktop-runtime', BACKEND_BINARY))
  backend.on('failure', (error: Error) => {
    if (!window || window.isDestroyed()) return
    void dialog.showMessageBox({ type: 'error', title: APP_NAME, message: '工作台后端已停止', detail: error.message, buttons: ['退出'] }).then(() => app.quit())
  })
  await backend.ready
  const initialTheme = readSavedTheme()
  nativeTheme.themeSource = initialTheme
  window = new BrowserWindow({
    title: APP_NAME, width: 1440, height: 960, minWidth: 720, minHeight: 480,
    show: false, backgroundColor: initialTheme === 'dark' ? '#141414' : '#f5f5f7', icon,
    titleBarStyle: 'hidden',
    titleBarOverlay: titleBarOverlay(initialTheme),
    webPreferences: { preload: join(fileURLToPath(new URL('.', import.meta.url)), 'preload.cjs'), contextIsolation: true, sandbox: true, nodeIntegration: false },
  })
  Menu.setApplicationMenu(Menu.buildFromTemplate([{ label: APP_NAME, submenu: [
    { label: '刷新工作台', accelerator: 'CmdOrCtrl+R', click: () => { void reloadWindow() } },
    { role: 'toggleDevTools' }, { type: 'separator' }, { label: '退出', click: () => app.quit() },
  ] }, { role: 'editMenu' }]))
  window.setMenuBarVisibility(false)
  window.webContents.setWindowOpenHandler(({ url }) => {
    if (/^https?:\/\//.test(url)) void shell.openExternal(url)
    return { action: 'deny' }
  })
  window.webContents.on('will-navigate', (event, url) => { if (url !== APP_ENTRY) event.preventDefault() })
  window.webContents.on('did-start-loading', () => { subscribed = false })
  window.webContents.session.setPermissionRequestHandler((contents, permission, callback) => {
    callback(contents === window.webContents && isAppEntry(contents.getURL()) && permission === 'clipboard-sanitized-write')
  })
  backend.on('frame', frame => { if (subscribed && !window.isDestroyed()) window.webContents.send(IPC_CHANNELS.frame, frame) })
  ipcMain.handle(IPC_CHANNELS.connect, async event => {
    trusted(event)
    const frame = await backend.connect()
    subscribed = true
    return frame
  })
  ipcMain.handle(IPC_CHANNELS.theme, (event, theme) => {
    trusted(event)
    const next = theme === 'dark' ? 'dark' : 'light'
    nativeTheme.themeSource = next
    try {
      mkdirSync(userDataDir, { recursive: true })
      writeFileSync(themeFile, next, 'utf8')
    } catch {}
    window.setBackgroundColor(next === 'dark' ? '#141414' : '#f5f5f7')
    window.setTitleBarOverlay(titleBarOverlay(next))
  })
  ipcMain.handle(IPC_CHANNELS.rpc, async (event, request): Promise<RpcResponse> => {
    trusted(event)
    if (request?.method !== 'directory.pick') return backend.rpc(request)
    try {
      show()
      picker ??= dialog.showOpenDialog(window, { title: '选择工作区文件夹', properties: ['openDirectory'] }).finally(() => { picker = null })
      const result = await picker
      const selected: DirectoryPickResult = { path: result.canceled ? null : result.filePaths[0] }
      return { type: 'success', result: selected }
    } catch (error) {
      return { type: 'error', error: { message: `无法选择文件夹：${String(error)}` } }
    }
  })
  tray = new Tray(icon.resize({ width: 20, height: 20 }))
  tray.setToolTip(APP_NAME)
  tray.setContextMenu(Menu.buildFromTemplate([{ label: `打开 ${APP_NAME}`, click: show }, { label: '退出', click: () => app.quit() }]))
  tray.on('click', show)
  window.on('close', event => { if (!quitting) { event.preventDefault(); window.hide() } })
  await window.loadURL(APP_ENTRY)
  show()
}

if (!app.requestSingleInstanceLock()) app.quit()
else {
  app.on('second-instance', show)
  app.on('before-quit', event => {
    if (quitting) return
    event.preventDefault()
    if (stopping) return
    stopping = true
    void (async () => {
      await flushPersistence()
      await backend?.stop()
      quitting = true
      tray?.destroy()
      app.quit()
    })()
  })
  void app.whenReady().then(start).catch(error => { dialog.showErrorBox(`${APP_NAME} 启动失败`, String(error)); app.quit() })
}
