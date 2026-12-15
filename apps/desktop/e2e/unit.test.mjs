import assert from 'node:assert/strict'
import fs from 'node:fs'
import { registerHooks } from 'node:module'
import path from 'node:path'
import { unified } from 'unified'
import remarkParse from 'remark-parse'
import remarkMath from 'remark-math'
import { describe, it } from 'node:test'
import { fileURLToPath, pathToFileURL } from 'node:url'
import { splitMarkdownBlocks } from '../src/markdownBlocks.ts'
import { sessionTitles } from '../src/sessionTitle.ts'
import { latestTodos, parseTodos, todoSummary } from '../src/todos.ts'
import { displayPath, resolveFileUrl, workspaceRelativePath } from '../src/workspace.ts'

registerHooks({
  resolve(specifier, context, nextResolve) {
    if (context.parentURL && (specifier.startsWith('./') || specifier.startsWith('../')) && !path.extname(specifier)) {
      const base = path.resolve(path.dirname(fileURLToPath(context.parentURL)), specifier)
      if (fs.existsSync(`${base}.ts`)) {
        return { url: pathToFileURL(`${base}.ts`).href, shortCircuit: true }
      }
    }
    return nextResolve(specifier, context)
  },
})

const {
  acceptModelCatalog,
  acceptSessionRead,
  acceptSessionStart,
  coalesceTextDelta,
  pruneStaleSelection,
  reduceStream,
  resetBaseline,
} = await import('../src/sync.ts')

function mulberry32(seed) {
  let state = seed >>> 0
  return () => {
    state = (state + 0x6d2b79f5) >>> 0
    let t = Math.imul(state ^ (state >>> 15), 1 | state)
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296
  }
}

const pick = (rng, list) => list[Math.floor(rng() * list.length)]

describe('sessionTitles', () => {
  it('numbers multiple untitled sessions chronologically and preserves explicit titles', () => {
    const sessions = [
      { threadId: 'b', cwd: 'C:/repo', createdAt: '2026-01-02T00:00:00Z', updatedAt: '', title: null, status: null, manuallyStopped: false },
      { threadId: 'a', cwd: 'C:/repo', createdAt: '2026-01-01T00:00:00Z', updatedAt: '', title: '   ', status: null, manuallyStopped: false },
      { threadId: 'c', cwd: 'C:/repo', createdAt: '2026-01-03T00:00:00Z', updatedAt: '', title: 'Custom', status: null, manuallyStopped: false },
    ]
    const label = sessionTitles(sessions)
    assert.equal(label(sessions[1]), '新任务 1')
    assert.equal(label(sessions[0]), '新任务 2')
    assert.equal(label(sessions[2]), 'Custom')
  })
})

describe('todos', () => {
  it('extracts the latest completed non-error todo snapshot and summarizes progress', () => {
    assert.equal(parseTodos({ todos: 'invalid' }), null)
    const turns = [
      {
        id: 't1',
        startedAt: '',
        items: [
          { type: 'tool', id: '1', name: 'todo', status: 'completed', args: { todos: [{ content: 'Step 1', status: 'completed' }, { content: 'Step 2', status: 'in_progress' }] }, result: { isError: false } },
          { type: 'tool', id: '2', name: 'todo', status: 'completed', args: { todos: [{ content: 'Broken', status: 'pending' }] }, result: { isError: true } },
        ],
      },
    ]
    const items = latestTodos(turns)
    assert.deepEqual(items, [
      { content: 'Step 1', status: 'completed' },
      { content: 'Step 2', status: 'in_progress' },
    ])
    assert.equal(todoSummary(items), '1/2 · Step 2')
    assert.equal(todoSummary([]), '已清空')
  })
})

describe('workspace paths', () => {
  it('normalizes Windows paths, rejects traversal, and encodes file URLs', () => {
    assert.equal(workspaceRelativePath('c:\\Repo\\src\\a.ts', 'C:/repo'), 'src/a.ts')
    assert.equal(workspaceRelativePath('../outside.ts', 'C:/repo'), null)
    assert.equal(workspaceRelativePath('D:/other/a.ts', 'C:/repo'), null)
    assert.equal(displayPath('C:\\Users\\Me\\file.txt', 'C:/repo', 'C:\\Users\\Me'), '~/file.txt')
    assert.equal(resolveFileUrl('docs/a#b?c.md', 'C:/repo')?.href, 'file:///C:/repo/docs/a%23b%3Fc.md')
  })
})

describe('sync state machine property invariants', () => {
  const wsRoot = 'C:/repo'
  const wsKey = 'c:/repo'
  const makeSummary = (threadId, title, updatedAt = '2026-01-01T00:00:00Z') => ({
    threadId,
    cwd: wsRoot,
    createdAt: '2026-01-01T00:00:00Z',
    updatedAt,
    title,
    status: 'running',
    manuallyStopped: false,
  })
  const makeCatalog = tag => ({
    defaultSelection: null,
    providers: [{ providerId: tag, displayName: tag, apiProtocol: 'messages', baseUrl: 'https://example.invalid', hasApiKey: true, models: [] }],
    webSearch: null,
    error: null,
  })
  const makeBootstrap = (revision, sessions, catalogTag = 'base') => ({
    revision,
    userHome: 'C:/Users/Test',
    workspaces: [{ root: wsRoot }],
    sessionsByWorkspace: { [wsKey]: sessions },
    sessionStates: Object.fromEntries(sessions.map(s => [s.threadId, { phase: 'running', failure: null }])),
    modelCatalog: makeCatalog(catalogTag),
  })
  const makeRead = (threadId, revision, text) => ({
    revision,
    backgroundTasks: [],
    context: [],
    runtime: {
      phase: 'running',
      failure: null,
      selection: { provider: 'base', model: 'm1', reasoning: null },
      contextUsage: null,
      modelUsage: null,
      pendingQuestion: null,
    },
    history: {
      summary: makeSummary(threadId, `title-${revision}`),
      turns: [{
        turnId: 't1',
        startedAt: '2026-01-01T00:00:00Z',
        status: 'running',
        items: [{ type: 'message', id: 'm1', role: 'assistant', text, status: 'running' }],
      }],
    },
  })
  const makeDeltaFrame = (sessionId, revision, delta) => ({
    type: 'turn_event',
    revision,
    sessionId,
    payload: {
      turnId: 't1',
      phase: 'running',
      method: 'item/textDelta',
      params: { itemId: 'm1', delta, thinking: false },
    },
  })

  it('never duplicates text across session.read and preserves monotonic revisions under random out-of-order streams', () => {
    const rng = mulberry32(0x51a7c0de)
    for (let trial = 0; trial < 120; trial += 1) {
      const sid = 's1'
      const chunks = Array.from({ length: 12 }, (_, idx) => `[${idx}]`)
      // Backend emits revisions 10..21 for chunks[0..11]
      const frames = chunks.map((delta, idx) => makeDeltaFrame(sid, 10 + idx, delta))
      const readAt = 1 + Math.floor(rng() * (chunks.length - 2)) // snapshot at rev 10 + readAt - 1
      const snapshotRev = 10 + readAt - 1
      const snapshotText = chunks.slice(0, readAt).join('')

      let state = resetBaseline(makeBootstrap(5, [makeSummary(sid, 'init')]))
      let pending = null
      const commitPending = () => {
        if (pending === null) return
        const d = pending
        pending = null
        state = reduceStream(state, d)
      }

      // Apply a random prefix of early deltas before session.read, then accept session.read
      const preCount = Math.floor(rng() * (readAt + 1))
      state = acceptSessionRead(state, makeRead(sid, 5, ''))
      for (let i = 0; i < preCount; i += 1) {
        const step = coalesceTextDelta(state, pending, frames[i])
        if (step.action === 'merge') pending = step.next
        else if (step.action === 'replace') { commitPending(); pending = step.next }
        else if (step.action === 'passthrough') { commitPending(); state = reduceStream(state, frames[i]) }
      }
      // Snapshot read lands (clears pending for sid, advances liveSessions[sid].revision = snapshotRev)
      pending = null
      state = acceptSessionRead(state, makeRead(sid, snapshotRev, snapshotText))
      let prevLiveRev = state.liveSessions[sid].revision

      // Deliver a random mix of stale (pre-snapshot), duplicate, and post-snapshot deltas in shuffled order
      const remaining = []
      for (let i = 0; i < frames.length; i += 1) {
        if (i < readAt && rng() < 0.6) remaining.push(frames[i]) // stale in-flight frame!
        if (i >= readAt) remaining.push(frames[i])
        if (rng() < 0.3) remaining.push(frames[i]) // duplicate
      }
      // Keep post-snapshot frames in monotonic order (as network stream delivers), while stale frames interleave anywhere
      const post = frames.slice(readAt)
      const stale = remaining.filter(f => f.revision <= snapshotRev)
      const stream = []
      let pi = 0
      let si = 0
      while (pi < post.length || si < stale.length) {
        if (si < stale.length && (pi >= post.length || rng() < 0.5)) stream.push(stale[si++])
        else stream.push(post[pi++])
      }

      for (const frame of stream) {
        const step = coalesceTextDelta(state, pending, frame)
        if (step.action === 'merge') pending = step.next
        else if (step.action === 'replace') { commitPending(); pending = step.next }
        else if (step.action === 'passthrough') { commitPending(); state = reduceStream(state, frame) }
        if (rng() < 0.35) commitPending()
        assert.ok(state.liveSessions[sid].revision >= prevLiveRev, 'liveSession revision must be monotonic')
        prevLiveRev = state.liveSessions[sid].revision
      }
      commitPending()

      const finalMsg = state.session?.facts[0]?.items[0]
      assert.equal(finalMsg?.type, 'message')
      assert.equal(finalMsg.text, chunks.join(''), `trial ${trial}: streamed text must match exact backend sequence with zero duplication`)
    }
  })

  it('never reverts newer modelCatalog or evicts newly started sessions on stale app_changed, and prunes deleted sessions immediately after session_settled', () => {
    const rng = mulberry32(0xb00757a9)
    for (let trial = 0; trial < 100; trial += 1) {
      let state = resetBaseline(makeBootstrap(10, [makeSummary('s0', 'old')], 'v0'))
      const startRev = 11 + Math.floor(rng() * 4)
      const catalogRev = 11 + Math.floor(rng() * 4)
      const staleBootstrapRev = Math.min(startRev, catalogRev) - 1

      state = acceptSessionStart(state, {
        revision: startRev,
        summary: makeSummary('s-new', 'new-session', '2026-01-02T00:00:00Z'),
        status: { phase: 'running', failure: null },
      })
      state = acceptModelCatalog(state, { revision: catalogRev, catalog: makeCatalog('v-saved') })

      // Stale app_changed (payload.revision < startRev/catalogRev) arrives at higher envelope rev
      const envelopeRev = Math.max(startRev, catalogRev) + 1
      const afterBootstrap = reduceStream(state, {
        type: 'app_changed',
        revision: envelopeRev,
        payload: makeBootstrap(staleBootstrapRev, [makeSummary('s0', 'old')], 'v-stale'),
      })

      assert.equal(afterBootstrap.bootstrap?.modelCatalog.providers[0].providerId, 'v-saved', `trial ${trial}: must not revert saved modelCatalog`)
      const pruned = pruneStaleSelection(afterBootstrap.bootstrap, {
        liveSessions: afterBootstrap.liveSessions,
        session: afterBootstrap.session,
        selectedWorkspaceRoot: wsKey,
        selectedSessionId: 's-new',
      })
      assert.equal(pruned.selectionDropped, false, `trial ${trial}: must not evict newly started session`)
      assert.equal(pruned.selectedSessionId, 's-new')

      // Delete immediately after session_settled(R): backend snapshot has payload.revision === R, envelope R+1
      const settledRev = envelopeRev + 1
      const settled = reduceStream(afterBootstrap, {
        type: 'session_settled',
        revision: settledRev,
        sessionId: 's-new',
        payload: { phase: 'idle', failure: null, pendingQuestion: null },
        summary: makeSummary('s-new', 'settled-session', '2026-01-02T00:01:00Z'),
      })
      const afterDelete = reduceStream(settled, {
        type: 'app_changed',
        revision: settledRev + 1,
        payload: makeBootstrap(settledRev, [makeSummary('s0', 'old')], 'v-newer'),
      })
      assert.equal(afterDelete.bootstrap?.modelCatalog.providers[0].providerId, 'v-newer')
      const prunedAfterDelete = pruneStaleSelection(afterDelete.bootstrap, {
        liveSessions: afterDelete.liveSessions,
        session: afterDelete.session,
        selectedWorkspaceRoot: wsKey,
        selectedSessionId: 's-new',
      })
      assert.equal(prunedAfterDelete.selectionDropped, true, `trial ${trial}: delete after session_settled(R) with payload.revision === R must prune deleted session`)
    }
  })
})

describe('splitMarkdownBlocks property invariants', () => {
  const atoms = [
    () => 'Paragraph with **bold**, `inline.ts`, and [link](https://example.com).',
    () => '## Section Heading\nFollowed by a second line.',
    () => '```ts\nconst a = 1;\n\n// blank line inside fence\n# not a heading\n```',
    () => '```yaml\n[section]: value\n\nkey: 1\n```',
    () => '~~~rust\nfn main() {\n\n    println!("hi");\n}\n~~~',
    () => '$$\n\\sum_{i=1}^n i\n\n= \\frac{n(n+1)}{2}\n$$',
    () => '$$$\na + b\n\n= c\n$$$',
    () => '    const x = 1;\n    const y = 2;',
    () => '| Col A | Col B |\n| --- | --- |\n| 1 | 2 |\n| 3 | 4 |',
    () => '- item one\n\n  continuation paragraph\n\n- item two',
    () => '> quote line 1\n>\n> quote line 2',
  ]

  const mdParser = unified().use(remarkParse).use(remarkMath)

  function stripPositions(node) {
    if (Array.isArray(node)) return node.map(stripPositions)
    if (!node || typeof node !== 'object') return node
    const out = {}
    for (const [key, value] of Object.entries(node)) {
      if (key === 'position') continue
      out[key] = stripPositions(value)
    }
    return out
  }

  function parseTopLevel(text) {
    return stripPositions(mdParser.parse(text).children)
  }

  function nonBlankLines(text) {
    return text.replace(/\r\n/g, '\n').split('\n').filter(line => line.trim() !== '')
  }

  it('preserves all non-blank content, matches remark-math top-level AST equivalence, and keeps closed prefixes stable while streaming', () => {
    const rng = mulberry32(0x1a2b3c4d)
    for (let trial = 0; trial < 150; trial += 1) {
      const count = 2 + Math.floor(rng() * 7)
      const parts = Array.from({ length: count }, () => pick(rng, atoms)())
      const full = parts.join('\n\n')
      const fullBlocks = splitMarkdownBlocks(full)

      // 1. Lossless non-blank line preservation
      assert.deepEqual(
        fullBlocks.flatMap(nonBlankLines),
        nonBlankLines(full),
        `trial ${trial}: non-blank lines must be preserved losslessly`,
      )

      // 2. Splitting must preserve exact remark-parse + remark-math top-level AST
      assert.deepEqual(
        fullBlocks.flatMap(parseTopLevel),
        parseTopLevel(full),
        `trial ${trial}: split blocks diverged from full remark-math AST`,
      )

      // 3. Streaming prefix stability: appending new text never mutates already-closed blocks
      let prevBlocks = []
      const steps = 12
      for (let s = 1; s <= steps; s += 1) {
        const prefix = full.slice(0, Math.ceil((full.length * s) / steps))
        const curBlocks = splitMarkdownBlocks(prefix)
        assert.deepEqual(curBlocks.flatMap(nonBlankLines), nonBlankLines(prefix))
        // Every block strictly before the last block of prevBlocks is closed and must stay identical
        const stableCount = Math.max(0, prevBlocks.length - 1)
        assert.ok(curBlocks.length >= stableCount, `trial ${trial}: block count shrank below closed prefix`)
        for (let i = 0; i < stableCount; i += 1) {
          assert.equal(curBlocks[i], prevBlocks[i], `trial ${trial}: closed prefix block ${i} mutated during streaming`)
        }
        prevBlocks = curBlocks
      }
    }

    // Targeted regressions for fenced reference defs, 4-space indented $$ code, and $$$ math fences
    for (const [md, expectedBlocks] of [
      ['Intro\n\n```yaml\n[section]: value\n```\n\nPara A\n\nPara B', 4],
      ['Intro\n\n    $$a + b\n\nPara A\n\nPara B', 4],
      ['Intro\n\n$$$\na + b\n$$$\n\nPara A', 3],
    ]) {
      const blocks = splitMarkdownBlocks(md)
      assert.equal(blocks.length, expectedBlocks)
      assert.deepEqual(blocks.flatMap(parseTopLevel), parseTopLevel(md))
    }
  })
})
