import assert from 'node:assert/strict'
import { execFileSync, spawn } from 'node:child_process'
import { once } from 'node:events'
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { createServer } from 'node:net'
import { tmpdir } from 'node:os'
import { dirname, join, resolve } from 'node:path'
import { setTimeout as delay } from 'node:timers/promises'
import { fileURLToPath } from 'node:url'
import { chromium } from 'playwright-core'

import {
  createGate,
  messagesTextEvents,
  messagesToolEvents,
  startMockModelServer,
} from './mock-model-server.mjs'

const here = dirname(fileURLToPath(import.meta.url))
const desktopDir = resolve(here, '..')

const packagedArg = process.argv.find(arg => arg.startsWith('--packaged='))
const exeArg = process.argv.find(arg => arg.startsWith('--exe='))
const packagedOnly = Boolean(packagedArg)
const customExe = packagedArg
  ? resolve(packagedArg.slice('--packaged='.length))
  : exeArg
    ? resolve(exeArg.slice('--exe='.length))
    : null

function desktopExecutable() {
  if (customExe) return customExe
  const metadata = JSON.parse(execFileSync('cargo', ['metadata', '--format-version', '1', '--no-deps', '--locked'], {
    cwd: desktopDir,
    encoding: 'utf8',
  }))
  return join(metadata.target_directory, 'debug', 'singularity-desktop.exe')
}

async function reserveCdpPort() {
  const listener = createServer().listen(0, '127.0.0.1')
  await once(listener, 'listening')
  const { port } = listener.address()
  await new Promise(resolve => listener.close(resolve))
  return port
}

function createIsolatedEnv(root, baseUrl) {
  const home = join(root, 'home')
  const workspace = join(root, 'workspace')
  mkdirSync(home, { recursive: true })
  mkdirSync(workspace, { recursive: true })

  writeFileSync(join(workspace, 'readme.md'), '# E2E Sample\n\nWORKSPACE_FILE_BODY\n', 'utf8')
  const skillDir = join(workspace, '.singularity', 'skills', 'e2e-skill')
  mkdirSync(skillDir, { recursive: true })
  writeFileSync(
    join(skillDir, 'SKILL.md'),
    '---\nname: e2e-skill\ndescription: E2E sample skill\n---\nSkill body\n',
    'utf8',
  )

  const runGit = args => execFileSync('git', args, { cwd: workspace, stdio: 'ignore' })
  runGit(['init', '-q'])
  runGit(['config', 'user.email', 'e2e@example.invalid'])
  runGit(['config', 'user.name', 'E2E'])
  runGit(['add', '-A'])
  runGit(['commit', '-q', '-m', 'baseline'])

  writeFileSync(
    join(home, 'config.json'),
    JSON.stringify(
      {
        default_model: { provider: 'e2e-local', model: 'e2e-model', reasoning: 'high' },
        providers: {
          'e2e-local': {
            api_key: 'sk-e2e-secret-keep',
            base_url: baseUrl,
            api_protocol: 'messages',
            models: {
              'e2e-model': {
                max_context_tokens: 16000,
                max_output_tokens: 2048,
                reasoning_variants: ['off', 'high'],
              },
            },
          },
        },
      },
      null,
      2,
    ),
    'utf8',
  )

  return { home, workspace }
}

function pushRing(buffer, entry, limit) {
  buffer.push(entry)
  if (buffer.length > limit) buffer.splice(0, buffer.length - limit)
}

async function saveFailureArtifacts({ page, consoleEvents, mock, home, error }) {
  const stamp = new Date().toISOString().replace(/[:.]/g, '-')
  const artifactDir = resolve(desktopDir, '..', '..', 'outputs', 'e2e-failures', `${stamp}-${process.pid}`)
  mkdirSync(artifactDir, { recursive: true })
  if (page && !page.isClosed()) {
    await page.screenshot({ path: join(artifactDir, 'failure.png'), timeout: 5_000 }).catch(err => {
      writeFileSync(join(artifactDir, 'screenshot-error.txt'), String(err), 'utf8')
    })
    const aria = await page.locator('body').ariaSnapshot({ timeout: 5_000 }).catch(err => `<ariaSnapshot failed: ${err}>`)
    const dom = await page.evaluate(() => ({
      title: document.title,
      url: location.href,
      activeTag: document.activeElement?.tagName ?? null,
      textSample: (document.body?.innerText ?? '').slice(0, 8_000),
    })).catch(err => ({ evalError: String(err) }))
    writeFileSync(join(artifactDir, 'dom-snapshot.txt'), `=== ARIA SNAPSHOT ===\n${aria}\n\n=== DOM SUMMARY ===\n${JSON.stringify(dom, null, 2)}\n`, 'utf8')
  }
  const recentMockRequests = mock.requests().slice(-20).map(req => ({
    method: req.method,
    url: req.url,
    messageCount: Array.isArray(req.body?.messages) ? req.body.messages.length : null,
    rawPreview: req.raw.slice(0, 1_500),
  }))
  writeFileSync(join(artifactDir, 'console-and-mock.json'), JSON.stringify({
    error: error instanceof Error ? (error.stack ?? error.message) : String(error),
    consoleEvents: consoleEvents.slice(-50),
    recentMockRequests,
  }, null, 2), 'utf8')
  const logPath = home ? join(home, 'logs', 'singularity.log') : null
  if (logPath && existsSync(logPath)) {
    const lines = readFileSync(logPath, 'utf8').split(/\r?\n/)
    writeFileSync(join(artifactDir, 'singularity.log.tail.txt'), `${lines.slice(-150).join('\n')}\n`, 'utf8')
  }
  console.error(`Saved E2E failure artifacts to: ${artifactDir}`)
}

function desktopEnv(extra) {
  const env = { ...process.env, ...extra }
  if (process.env.SINGULARITY_E2E_SHOW === '1') delete env.SINGULARITY_E2E_BACKGROUND
  else env.SINGULARITY_E2E_BACKGROUND = '1'
  return env
}

async function launchWindow({ executable, home }, newWorkspace, consoleEvents = []) {
  const cdpPort = await reserveCdpPort()
  const child = spawn(executable, {
    cwd: dirname(executable),
    env: desktopEnv({ SINGULARITY_HOME: home, SINGULARITY_CDP_PORT: String(cdpPort), SINGULARITY_LOG: 'info' }),
    stdio: 'inherit',
  })
  let exitStatus
  const exited = new Promise(resolve => {
    const recordExit = status => { exitStatus = status; resolve(status) }
    child.once('error', error => recordExit({ error }))
    child.once('exit', (code, signal) => recordExit({ code, signal }))
  })
  let browser
  const dispose = async () => {
    if (!exitStatus) child.kill()
    await exited
    await browser?.close()
  }
  try {
    const endpoint = `http://127.0.0.1:${cdpPort}/json/version`
    const deadline = performance.now() + 20_000
    let lastError
    do {
      if (exitStatus) throw exitStatus.error ?? new Error(`Desktop exited during launch (${exitStatus.code ?? exitStatus.signal})`)
      try {
        const response = await fetch(endpoint, { signal: AbortSignal.timeout(1000) })
        if (response.ok) {
          const { webSocketDebuggerUrl } = await response.json()
          browser = await chromium.connectOverCDP(webSocketDebuggerUrl, { noDefaults: true, timeout: 5_000 })
          break
        }
      } catch (error) {
        lastError = error
        browser = undefined
      }
      await delay(100)
    } while (performance.now() < deadline)
    assert.ok(browser, `WebView2 CDP endpoint did not start at ${endpoint}${lastError ? `: ${lastError}` : ''}`)

    const context = browser.contexts()[0]
    const page = context.pages()[0] ?? await context.waitForEvent('page', { timeout: 20_000 })
    page.on('console', msg => {
      pushRing(consoleEvents, { ts: new Date().toISOString(), kind: 'console', type: msg.type(), text: msg.text() }, 50)
    })
    page.on('pageerror', err => {
      pushRing(consoleEvents, { ts: new Date().toISOString(), kind: 'pageerror', type: 'error', text: err.stack ?? err.message }, 50)
    })
    await page.waitForFunction(() => typeof window.__TAURI_INTERNALS__?.invoke === 'function', undefined, { timeout: 20_000 })
    if (newWorkspace) {
      const added = await desktopRpc(page, { method: 'workspace.add', params: { root: newWorkspace } })
      assert.equal(added.type, 'success', JSON.stringify(added))
    }
    await page.getByRole('button', { name: /在 workspace 新建任务/ }).waitFor({ state: 'visible', timeout: 20_000 })
    if (newWorkspace) {
      await page.getByRole('button', { name: /在 workspace 新建任务/ }).click()
      await page.getByLabel('任务说明').waitFor({ state: 'visible', timeout: 20_000 })
    }
    return {
      page,
      dispose,
      async close() {
        let quitError
        void page.evaluate(() => window.__TAURI_INTERNALS__.invoke('desktop_quit')).catch(error => { quitError = error })
        try {
          const status = await Promise.race([exited, delay(20_000, null, { ref: false })])
          if (!status) throw new Error('Desktop did not exit after desktop_quit', { cause: quitError })
          if (status.error) throw status.error
          assert.equal(status.code, 0, `Desktop did not exit cleanly (${status.signal ?? status.code})`)
        } finally {
          await dispose()
        }
      },
    }
  } catch (error) {
    await dispose().catch(() => {})
    throw error
  }
}

function desktopRpc(page, request) {
  return page.evaluate(input => window.__TAURI_INTERNALS__.invoke('desktop_rpc', { request: input }), request)
}

async function reloadWindow(page) {
  await Promise.all([
    page.waitForEvent('framenavigated', { predicate: frame => frame === page.mainFrame(), timeout: 20_000 }),
    page.keyboard.press('Control+r'),
  ])
  await page.waitForLoadState('domcontentloaded')
}

async function waitForIdle(page) {
  await page.getByRole('button', { name: '发送消息' }).waitFor({ state: 'visible', timeout: 20_000 })
}

async function submitPrompt(page, text) {
  const input = page.getByLabel('任务说明')
  await input.fill(text)
  await input.press('Enter')
}

async function waitForPersistence(check, description) {
  const deadline = performance.now() + 10_000
  do {
    if (await check()) return
    await delay(100)
  } while (performance.now() < deadline)
  assert.fail(description)
}

async function waitForDraftPersisted(page, expectedText) {
  await waitForPersistence(async () => {
    const response = await desktopRpc(page, { method: 'app.bootstrap', params: {} })
    const draft = response.result?.drafts?.['new-task']
    return draft?.text === expectedText && draft.images?.[0]?.name === 'draft.png'
  }, 'Draft text and image were not persisted')
}

async function selectAssistantPhrase(page, phrase) {
  const selected = await page.evaluate(target => {
    const bodies = [...document.querySelectorAll('[data-annotatable-message-id]')]
    for (const body of bodies) {
      const walker = document.createTreeWalker(body, NodeFilter.SHOW_TEXT)
      for (let node = walker.nextNode(); node; node = walker.nextNode()) {
        const text = node.nodeValue ?? ''
        const idx = text.indexOf(target)
        if (idx === -1) continue
        const parent = node.parentElement
        if (!parent) continue
        parent.scrollIntoView({ block: 'center', behavior: 'instant' })
        const range = document.createRange()
        range.setStart(node, idx)
        range.setEnd(node, idx + target.length)
        const selection = window.getSelection()
        selection?.removeAllRanges()
        selection?.addRange(range)
        parent.dispatchEvent(new PointerEvent('pointerup', { bubbles: true }))
        return true
      }
    }
    return false
  }, phrase)
  assert.ok(selected, `could not locate annotatable assistant phrase: ${phrase}`)
}

async function runPackagedSmoke(page, mock) {
  console.log('  [packaged] cold start -> stream reply -> reload recovery')
  mock.enqueue(
    messagesTextEvents({
      thinking: 'packaged thought',
      text: 'PACKAGED_SMOKE_REPLY_OK',
    }),
  )
  await submitPrompt(page, 'packaged smoke prompt')
  await page.getByText('PACKAGED_SMOKE_REPLY_OK').waitFor({ state: 'visible', timeout: 20_000 })
  await waitForIdle(page)
  await reloadWindow(page)
  await page.getByText('PACKAGED_SMOKE_REPLY_OK').waitFor({ state: 'visible', timeout: 20_000 })
  mock.assertQueueDrained()
}

async function runStage1RichRendering(page, mock) {
  console.log('  [1/5] rich rendering (KaTeX + Mermaid), TurnChangesCard, Changes diff & reload recovery')
  await page.emulateMedia({ reducedMotion: 'reduce' })
  mock.enqueue(
    messagesToolEvents({
      calls: [
        { id: 'read_1', name: 'read', args: { path: 'readme.md' } },
        {
          id: 'edit_1',
          name: 'edit',
          args: {
            path: 'readme.md',
            edits: [{ old_text: 'WORKSPACE_FILE_BODY', new_text: 'WORKSPACE_FILE_UPDATED_E2E' }],
          },
        },
        { id: 'write_1', name: 'write', args: { path: 'notes.txt', content: 'E2E_NEW_NOTE_LINE\n' } },
        {
          id: 'todo_1',
          name: 'todo',
          args: {
            todos: [
              { content: 'Audit E2E step', status: 'completed' },
              { content: 'Verify RunPanel', status: 'in_progress' },
            ],
          },
        },
      ],
    }),
  )
  const richMarkdown = [
    'RICH_RENDER_MARKER',
    '',
    'ANNOTATE_TARGET_PHRASE for reply annotation testing.',
    '',
    '行内公式：$E = mc^2$',
    '',
    '```mermaid',
    'flowchart LR',
    '  A[Start] --> B[Verified]',
    '```',
    '',
    '查看文件：`readme.md`',
    '',
    'COMPACTION_PREFIX_PAD '.repeat(60),
  ].join('\n')
  mock.enqueue(
    messagesTextEvents({
      thinking: 'checking readme before answering',
      text: richMarkdown,
    }),
  )

  await submitPrompt(page, 'inspect readme and render diagram')
  await page.getByText('RICH_RENDER_MARKER').waitFor({ state: 'visible', timeout: 20_000 })
  await waitForIdle(page)
  await page.locator('.katex').first().waitFor({ state: 'visible', timeout: 15_000 })
  await page.locator('.mermaid-diagram svg').first().waitFor({ state: 'visible', timeout: 15_000 })
  const mermaidBox = await page.locator('.mermaid-diagram svg').first().boundingBox()
  assert.ok(mermaidBox && mermaidBox.width > 40 && mermaidBox.height > 20, 'Mermaid SVG must have non-zero size under reducedMotion')

  await page.getByRole('button', { name: 'readme.md' }).first().click()
  const filePanel = page.getByRole('complementary', { name: '文件' })
  await filePanel.waitFor({ state: 'visible', timeout: 10_000 })
  await filePanel.getByText('WORKSPACE_FILE_UPDATED_E2E').waitFor({ state: 'visible', timeout: 10_000 })
  await filePanel.getByRole('button', { name: '关闭 readme.md' }).click()
  await filePanel.waitFor({ state: 'hidden', timeout: 10_000 })

  const turnChanges = page.locator('.turn-changes-card').last()
  await turnChanges.waitFor({ state: 'visible', timeout: 10_000 })
  await turnChanges.locator('.turn-changes-toggle').click()
  await turnChanges.locator('.turn-changes-row[title="readme.md"]').click()
  await filePanel.waitFor({ state: 'visible', timeout: 10_000 })
  const changesTab = filePanel.getByRole('tab', { name: /^改动/ })
  await changesTab.waitFor({ state: 'visible', timeout: 10_000 })
  assert.equal(await changesTab.getAttribute('aria-selected'), 'true')
  const readmeDiff = filePanel.getByRole('region', { name: 'readme.md 的代码差异' })
  await readmeDiff.waitFor({ state: 'visible', timeout: 10_000 })
  await readmeDiff.getByText('WORKSPACE_FILE_UPDATED_E2E').waitFor({ state: 'visible', timeout: 10_000 })
  await filePanel.locator('.changes-row[title="notes.txt"]').click()
  const notesDiff = filePanel.getByRole('region', { name: 'notes.txt 的代码差异' })
  await notesDiff.waitFor({ state: 'visible', timeout: 10_000 })
  await notesDiff.getByText('E2E_NEW_NOTE_LINE').waitFor({ state: 'visible', timeout: 10_000 })
  await filePanel.getByRole('button', { name: /^关闭 改动/ }).click()
  await filePanel.waitFor({ state: 'hidden', timeout: 10_000 })

  await reloadWindow(page)
  await page.getByText('RICH_RENDER_MARKER').waitFor({ state: 'visible', timeout: 20_000 })
}

async function runStage2AnnotationAndRewind(page, mock) {
  console.log('  [2/5] assistant reply annotation & inline user message edit/rewind')
  await selectAssistantPhrase(page, 'ANNOTATE_TARGET_PHRASE')
  const annotateBtn = page.locator('.annotation-trigger-button')
  await annotateBtn.waitFor({ state: 'visible', timeout: 10_000 })
  await annotateBtn.click()
  const annotateDialog = page.getByRole('dialog', { name: '添加批注' })
  await annotateDialog.waitFor({ state: 'visible', timeout: 10_000 })
  await annotateDialog.getByLabel('批注内容').fill('E2E_ANNOTATION_COMMENT')
  await annotateDialog.getByRole('button', { name: '保存批注' }).click()
  const draftTray = page.locator('.draft-annotations')
  await draftTray.waitFor({ state: 'visible', timeout: 10_000 })
  await draftTray.getByText('1 条批注').waitFor({ state: 'visible', timeout: 10_000 })

  mock.enqueue(messagesTextEvents({ text: 'ORIGINAL_REPLY_TO_REPLACE 压缩' }))
  await submitPrompt(page, 'follow up with annotation')
  await page.getByText(/ORIGINAL_REPLY_TO_REPLACE/).waitFor({ state: 'visible', timeout: 15_000 })
  await waitForIdle(page)
  const annotatedReq = mock.requests().at(-1)?.raw ?? ''
  assert.ok(
    annotatedReq.includes('<annotations>')
      && annotatedReq.includes('ANNOTATE_TARGET_PHRASE')
      && annotatedReq.includes('E2E_ANNOTATION_COMMENT'),
    'upstream model request must include quote and comment from reply annotation',
  )
  assert.equal(await draftTray.count(), 0, 'draft annotations must clear after submit')
  await page.locator('.sent-annotations').last().waitFor({ state: 'visible', timeout: 10_000 })

  await page.getByRole('button', { name: '编辑消息' }).last().click()
  const editInput = page.getByLabel('编辑消息内容')
  await editInput.waitFor({ state: 'visible', timeout: 10_000 })
  await editInput.fill('edited user prompt after rewind')
  const longRetainedTail = `EDITED_REWIND_REPLY_OK\n\n${'compaction tail segment '.repeat(400)}`
  mock.enqueue(messagesTextEvents({ text: longRetainedTail }))
  await page.getByRole('button', { name: '发送', exact: true }).click()
  await page.getByText('EDITED_REWIND_REPLY_OK').waitFor({ state: 'visible', timeout: 15_000 })
  await waitForIdle(page)
  assert.equal(await page.getByText(/ORIGINAL_REPLY_TO_REPLACE/).count(), 0, 'rewound old reply must be replaced')

  await reloadWindow(page)
  await page.getByText('EDITED_REWIND_REPLY_OK').waitFor({ state: 'visible', timeout: 20_000 })
  await page.getByText('edited user prompt after rewind').waitFor({ state: 'visible', timeout: 10_000 })
  assert.equal(await page.getByText(/ORIGINAL_REPLY_TO_REPLACE/).count(), 0)

  const search = page.getByRole('searchbox', { name: '搜索任务' })
  await search.fill('压缩')
  await page.getByRole('region', { name: '搜索结果' }).getByRole('button', { name: /ORIGINAL_REPLY_TO_REPLACE/ }).click()
  await page.getByLabel('任务内容').getByText(/ORIGINAL_REPLY_TO_REPLACE/).waitFor({ state: 'visible', timeout: 10_000 })
  await search.press('Escape')
  await page.getByRole('button', { name: '下一个分支' }).click()
  await page.getByText('EDITED_REWIND_REPLY_OK').waitFor({ state: 'visible', timeout: 10_000 })
  await page.getByRole('button', { name: '上一个分支' }).click()
  await page.getByText(/ORIGINAL_REPLY_TO_REPLACE/).waitFor({ state: 'visible', timeout: 10_000 })
  await page.getByRole('button', { name: '下一个分支' }).click()
  await page.getByText('EDITED_REWIND_REPLY_OK').waitFor({ state: 'visible', timeout: 10_000 })
}

async function assertSingleInstanceGuard(env, page) {
  const envCopy = desktopEnv({ SINGULARITY_HOME: env.home, SINGULARITY_LOG: 'info' })
  delete envCopy.SINGULARITY_CDP_PORT
  const second = spawn(env.executable, {
    cwd: dirname(env.executable),
    env: envCopy,
    stdio: 'ignore',
  })
  const exited = new Promise(resolve => {
    second.once('error', error => resolve({ error }))
    second.once('exit', (code, signal) => resolve({ code, signal }))
  })
  try {
    const status = await Promise.race([exited, delay(10_000, null, { ref: false })])
    assert.ok(status, 'second desktop instance must activate primary and exit promptly')
    if (status.error) throw status.error
    assert.equal(status.code, 0, `second instance exited abnormally (${status.signal ?? status.code})`)
  } finally {
    if (second.exitCode === null && second.signalCode === null) {
      second.kill()
      await Promise.race([exited, delay(3_000, null, { ref: false })])
    }
  }
  const boot = await desktopRpc(page, { method: 'app.bootstrap', params: {} })
  assert.equal(boot.type, 'success', 'primary instance must remain healthy after second-instance activation')
}

async function runStage3RestartAndRunPanel(ctx, env, mock) {
  console.log('  [3/5] cold restart, single-instance guard & RunPanel (Context lazy load, Todos, Compact -> Confirm)')
  await ctx.window.close()
  ctx.window = await launchWindow(env, undefined, ctx.consoleEvents)
  const { page } = ctx.window
  await assertSingleInstanceGuard(env, page)
  await page.emulateMedia({ reducedMotion: 'reduce' })
  await page.locator('.session-main').first().click()
  await page.getByText('EDITED_REWIND_REPLY_OK').waitFor({ state: 'visible', timeout: 20_000 })

  await page.getByRole('button', { name: '展开状态面板' }).click()
  const runPanel = page.getByRole('complementary', { name: '状态面板' })
  await runPanel.waitFor({ state: 'visible', timeout: 10_000 })

  const todoList = runPanel.getByRole('list', { name: '待办清单' })
  await todoList.waitFor({ state: 'visible', timeout: 10_000 })
  await todoList.getByText('Audit E2E step').waitFor({ state: 'visible', timeout: 10_000 })
  await todoList.getByText('Verify RunPanel').waitFor({ state: 'visible', timeout: 10_000 })
  await runPanel.getByText('1/2').waitFor({ state: 'visible', timeout: 10_000 })

  await runPanel.getByRole('button', { name: '展开已加载内容' }).click()
  const contextPanel = runPanel.locator('.context-panel')
  await contextPanel.waitFor({ state: 'visible', timeout: 15_000 })
  const toolsGroup = contextPanel.getByRole('button', { name: /工具/ })
  await toolsGroup.waitFor({ state: 'visible', timeout: 10_000 })
  await toolsGroup.click()
  await contextPanel.locator('.context-item-row').first().waitFor({ state: 'visible', timeout: 10_000 })

  const compactBtn = runPanel.locator('.compact-button')
  await compactBtn.waitFor({ state: 'visible', timeout: 10_000 })
  assert.equal((await compactBtn.textContent())?.trim(), '压缩')
  await compactBtn.click()
  await runPanel.getByRole('button', { name: '确认压缩上下文' }).waitFor({ state: 'visible', timeout: 10_000 })
  await runPanel.locator('.context-usage-text').click()
  await runPanel.getByRole('button', { name: /压缩上下文/ }).waitFor({ state: 'visible', timeout: 10_000 })

  const cardsBeforeCompact = await page.locator('.activity-card').count()
  mock.enqueue(messagesTextEvents({ text: 'E2E_COMPACTED_CHECKPOINT_OK' }))
  await compactBtn.click()
  await runPanel.getByRole('button', { name: '确认压缩上下文' }).click()
  await page.waitForFunction(
    prevCount => document.querySelectorAll('.activity-card').length > prevCount,
    cardsBeforeCompact,
    { timeout: 15_000 },
  )
  await waitForIdle(page)
  await page.keyboard.press('Escape')
  await runPanel.waitFor({ state: 'hidden', timeout: 10_000 })
  await page.getByText('上下文已压缩').waitFor({ state: 'visible', timeout: 10_000 })
}

async function runStage4MultiSessionAndRecovery(page, mock) {
  console.log('  [4/5] multi-session isolation, stop, question panel, error recovery & session delete')
  const gateABeforeDelta = createGate()
  const gateAHoldAfterDelta = createGate()
  const deltaTransmitted = createGate()
  mock.enqueue(
    messagesTextEvents({ text: 'SESSION_A_STREAM_SHOULD_NOT_LEAK' }),
    {
      matchText: 'long task on session A',
      gates: [
        { afterIndex: 1, gate: gateABeforeDelta },
        { afterIndex: 2, gate: gateAHoldAfterDelta, onReached: deltaTransmitted.release },
      ],
    },
  )
  await page.getByRole('button', { name: '新建任务', exact: true }).click()
  await submitPrompt(page, 'long task on session A')
  await page.getByRole('button', { name: '停止当前回合' }).waitFor({ state: 'visible', timeout: 15_000 })

  mock.enqueue(
    messagesTextEvents({ text: 'SESSION_B_CLEAN_REPLY' }),
    { matchText: 'quick task on session B' },
  )
  await page.getByRole('button', { name: '新建任务', exact: true }).click()
  await submitPrompt(page, 'quick task on session B')
  await page.getByText('SESSION_B_CLEAN_REPLY').waitFor({ state: 'visible', timeout: 15_000 })
  gateABeforeDelta.release()
  await deltaTransmitted.promise
  await desktopRpc(page, { method: 'model.read', params: {} })
  await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))))
  assert.equal(await page.getByText('SESSION_A_STREAM_SHOULD_NOT_LEAK').count(), 0, 'session A text must not leak into session B')

  await page.getByRole('button', { name: /正在运行/ }).first().click()
  await page.getByRole('button', { name: '停止当前回合' }).waitFor({ state: 'visible', timeout: 10_000 })
  await page.getByLabel('任务说明').fill('MID_STREAM_RELOAD_DRAFT')
  await reloadWindow(page)
  await page.waitForFunction(
    expected => {
      const el = document.querySelector('textarea[aria-label="任务说明"]')
      return el instanceof HTMLTextAreaElement && el.value === expected
    },
    'MID_STREAM_RELOAD_DRAFT',
    { timeout: 20_000 },
  )
  await page.getByLabel('任务说明').fill('')
  await page.getByRole('button', { name: '停止当前回合' }).waitFor({ state: 'visible', timeout: 10_000 })
  await page.getByRole('button', { name: '停止当前回合' }).click()
  gateAHoldAfterDelta.release()
  await waitForIdle(page)

  mock.enqueue(
    messagesToolEvents({
      calls: [
        {
          id: 'ask_e2e',
          name: 'ask_user_question',
          args: {
            questions: [
              {
                id: 'choice',
                question: 'Choose E2E path?',
                options: [{ label: 'Option Alpha' }, { label: 'Option Beta' }],
              },
            ],
          },
        },
      ],
    }),
  )
  mock.enqueue(messagesTextEvents({ text: 'QUESTION_ANSWER_CONFIRMED' }))
  await submitPrompt(page, 'ask me a question')
  const questionForm = page.getByRole('form', { name: '回答问题' })
  await questionForm.waitFor({ state: 'visible', timeout: 15_000 })
  await questionForm.getByRole('radio', { name: /Option Alpha/ }).click()
  await questionForm.getByRole('button', { name: /提交|发送|确认/ }).click()
  await page.getByText('QUESTION_ANSWER_CONFIRMED').waitFor({ state: 'visible', timeout: 15_000 })

  mock.enqueueError(400, {
    error: { code: 'insufficient_quota', message: 'E2E_SIMULATED_QUOTA_ERR' },
  })
  mock.enqueue(messagesTextEvents({ text: 'RECOVERED_AFTER_UI_ERROR' }))
  await submitPrompt(page, 'trigger upstream api error')
  await page.getByText(/E2E_SIMULATED_QUOTA_ERR/).first().waitFor({ state: 'visible', timeout: 15_000 })
  await waitForIdle(page)
  await submitPrompt(page, 'recover after api error')
  await page.getByText('RECOVERED_AFTER_UI_ERROR').waitFor({ state: 'visible', timeout: 15_000 })

  const sessionRows = page.locator('.session-row')
  const countBeforeDelete = await sessionRows.count()
  assert.ok(countBeforeDelete >= 2, 'expected at least 2 sessions before UI delete')
  await sessionRows.first().click({ button: 'right' })
  await page.getByRole('menuitem', { name: '删除任务' }).click()
  const deleteDialog = page.getByRole('dialog', { name: '删除任务' })
  await deleteDialog.waitFor({ state: 'visible', timeout: 10_000 })
  await deleteDialog.getByRole('button', { name: '删除', exact: true }).click()
  await deleteDialog.waitFor({ state: 'hidden', timeout: 10_000 })
  await page.waitForFunction(
    expected => document.querySelectorAll('.session-row').length === expected,
    countBeforeDelete - 1,
    { timeout: 10_000 },
  )
}

async function runStage5PersistenceAndSettings(page) {
  console.log('  [5/5] draft & theme persistence, settings provider / web search / instructions / skills / mcp')
  await page.getByRole('button', { name: '新建任务', exact: true }).click()
  const composer = page.getByLabel('任务说明')
  await composer.fill('UNSENT_DRAFT_SURVIVES_RELOAD')
  await composer.evaluate(element => {
    const bytes = Uint8Array.fromBase64('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==')
    const clipboardData = new DataTransfer()
    clipboardData.items.add(new File([bytes], 'draft.png', { type: 'image/png' }))
    element.dispatchEvent(new ClipboardEvent('paste', { bubbles: true, cancelable: true, clipboardData }))
  })
  await waitForDraftPersisted(page, 'UNSENT_DRAFT_SURVIVES_RELOAD')
  await page.locator('.session-main').first().click()
  await page.getByRole('button', { name: '新建任务', exact: true }).click()
  assert.equal(await composer.inputValue(), 'UNSENT_DRAFT_SURVIVES_RELOAD')

  const openSettingsSection = async name => {
    await page.getByRole('button', { name: '设置', exact: true }).click()
    const dialog = page.getByRole('dialog', { name: '设置' })
    await dialog.waitFor({ state: 'visible', timeout: 10_000 })
    await dialog.getByRole('navigation', { name: '设置分类' }).getByRole('button', { name, exact: true }).click()
    return dialog
  }

  const appearanceDialog = await openSettingsSection('外观')
  await appearanceDialog.getByRole('radio', { name: '深色' }).click()
  await waitForPersistence(async () => {
    const response = await desktopRpc(page, { method: 'app.bootstrap', params: {} })
    return response.result?.uiPrefs?.theme === 'dark'
  }, 'Dark theme was not persisted')
  await appearanceDialog.getByRole('button', { name: '关闭设置' }).click()
  await reloadWindow(page)
  await page.getByLabel('任务说明').waitFor({ state: 'visible', timeout: 20_000 })
  await page.waitForFunction(
    expected => {
      const el = document.querySelector('textarea[aria-label="任务说明"]')
      return el instanceof HTMLTextAreaElement && el.value === expected
    },
    'UNSENT_DRAFT_SURVIVES_RELOAD',
    { timeout: 10_000 },
  )
  await page.getByRole('button', { name: '查看图片 draft.png' }).waitFor({ state: 'visible', timeout: 10_000 })
  assert.equal(await page.evaluate(() => document.documentElement.dataset.theme), 'dark')

  const instructionsTrigger = page.getByRole('button', { name: /^指令/ })
  await instructionsTrigger.waitFor({ state: 'visible', timeout: 10_000 })
  await instructionsTrigger.click()
  const globalInstructionsSwitch = page.getByRole('switch', { name: /全局指令/ })
  await globalInstructionsSwitch.waitFor({ state: 'visible', timeout: 10_000 })
  await page.keyboard.press('Escape')

  const modelsDialog = await openSettingsSection('模型')
  await modelsDialog.getByRole('button', { name: /e2e-local/ }).click()
  await modelsDialog.getByLabel('显示名称').fill('E2E Local Updated')
  await modelsDialog.getByRole('button', { name: '保存配置' }).click()
  await modelsDialog.getByText('E2E Local Updated').waitFor({ state: 'visible', timeout: 10_000 })
  assert.equal(await modelsDialog.getByText('未设密钥').count(), 0, 'Configured provider must not show missing-key notice')
  assert.equal(await page.getByText('sk-e2e-secret-keep').count(), 0, 'API key must stay redacted in UI')
  await modelsDialog.getByRole('button', { name: '关闭设置' }).click()

  const webSearchDialog = await openSettingsSection('联网搜索')
  const webKeyInput = webSearchDialog.getByLabel('API 密钥')
  await webKeyInput.fill('sk-e2e-web-secret')
  await webSearchDialog.getByRole('button', { name: '保存配置' }).click()
  await webSearchDialog.getByText('已保存').waitFor({ state: 'visible', timeout: 10_000 })
  await webSearchDialog.getByRole('button', { name: '清除密钥' }).waitFor({ state: 'visible', timeout: 10_000 })
  assert.equal(await webKeyInput.inputValue(), '', 'Web search key input must clear after save')
  assert.equal(await page.getByText('sk-e2e-web-secret').count(), 0, 'Web search API key must stay redacted in UI')
  await webSearchDialog.getByRole('button', { name: '关闭设置' }).click()

  const instructionsDialog = await openSettingsSection('自定义指令')
  const instructionsInput = instructionsDialog.getByLabel('自定义指令内容')
  await instructionsInput.waitFor({ state: 'visible', timeout: 10_000 })
  await instructionsInput.fill('E2E_GLOBAL_INSTRUCTION_RULE')
  await instructionsDialog.getByRole('button', { name: '保存', exact: true }).click()
  await instructionsDialog.getByText('保存成功').waitFor({ state: 'visible', timeout: 10_000 })
  await instructionsDialog.getByRole('button', { name: '关闭设置' }).click()

  const skillsDialog = await openSettingsSection('Skills')
  await skillsDialog.getByText('e2e-skill').waitFor({ state: 'visible', timeout: 10_000 })
  await skillsDialog.getByText('e2e-skill').click()
  await skillsDialog.getByRole('button', { name: '返回 Skills' }).waitFor({ state: 'visible', timeout: 10_000 })
  await skillsDialog.getByRole('button', { name: '返回 Skills' }).click()
  await skillsDialog.getByRole('button', { name: '关闭设置' }).click()

  const mcpDialog = await openSettingsSection('MCP')
  await mcpDialog.getByRole('heading', { name: /MCP/ }).first().waitFor({ state: 'visible', timeout: 10_000 })
  await mcpDialog.getByRole('button', { name: '关闭设置' }).click()
  const toolsTrigger = page.getByRole('button', { name: /^工具/ })
  await toolsTrigger.click()
  await page.getByRole('switch', { name: /web_\*/ }).waitFor({ state: 'visible', timeout: 10_000 })
  await page.keyboard.press('Escape')
  await instructionsTrigger.click()
  await globalInstructionsSwitch.waitFor({ state: 'visible', timeout: 10_000 })
  assert.match(await globalInstructionsSwitch.getAttribute('title') ?? '', /AGENTS\.md/i)
  await page.keyboard.press('Escape')
}

async function runFullSmoke(ctx, env, mock) {
  await runStage1RichRendering(ctx.window.page, mock)
  await runStage2AnnotationAndRewind(ctx.window.page, mock)
  await runStage3RestartAndRunPanel(ctx, env, mock)
  await runStage4MultiSessionAndRecovery(ctx.window.page, mock)
  await runStage5PersistenceAndSettings(ctx.window.page)
  mock.assertQueueDrained()
}

async function removeDirWithRetry(dir) {
  for (let attempt = 0; attempt < 60; attempt += 1) {
    try {
      rmSync(dir, { recursive: true, force: true })
      return
    } catch (error) {
      if (attempt === 59) throw error
      await delay(200)
    }
  }
}

async function main() {
  const executable = desktopExecutable()
  const mock = await startMockModelServer()
  const ctx = { window: null, consoleEvents: [] }
  let root
  let env
  try {
    root = mkdtempSync(join(tmpdir(), 'singularity-e2e-'))
    env = { ...createIsolatedEnv(root, mock.baseUrl), executable }
    console.log(
      packagedOnly
        ? `Running packaged E2E smoke: ${executable}`
        : `Running full desktop E2E smoke: ${executable}`,
    )
    ctx.window = await launchWindow(env, env.workspace, ctx.consoleEvents)
    if (packagedOnly) {
      await runPackagedSmoke(ctx.window.page, mock)
    } else {
      await runFullSmoke(ctx, env, mock)
    }
    await ctx.window.close()
    ctx.window = null
    console.log('Desktop E2E smoke passed.')
  } catch (error) {
    await saveFailureArtifacts({
      page: ctx.window?.page,
      consoleEvents: ctx.consoleEvents,
      mock,
      home: env?.home,
      error,
    }).catch(artifactError => {
      console.error('Failed to save E2E failure artifacts:', artifactError)
    })
    throw error
  } finally {
    await ctx.window?.dispose().catch(() => {})
    await mock.close().catch(() => {})
    if (root) await removeDirWithRetry(root)
  }
}

main().catch(error => {
  console.error('Desktop E2E smoke failed:', error)
  process.exit(1)
})
