import assert from 'node:assert/strict'
import fs from 'node:fs'
import { registerHooks } from 'node:module'
import path from 'node:path'
import { describe, it } from 'node:test'
import { fileURLToPath, pathToFileURL } from 'node:url'
import fc from 'fast-check'
import remarkMath from 'remark-math'
import remarkParse from 'remark-parse'
import { unified } from 'unified'
import { loadLanguage, packTokens, tokenizeIncremental, type StreamGrammarState } from '../src/highlightEngine.ts'
import { splitMarkdownBlocks } from '../src/markdownBlocks.ts'
import type {
  AppBootstrap,
  RedactedModelCatalog,
  SessionPhase,
  SessionReadResult,
  SessionRuntime,
  SkillReference,
  StreamEnvelope,
  ThreadSummary,
  ThreadTurn,
} from '../src/protocol.ts'
import { sessionTitles } from '../src/sessionTitle.ts'
import { tokenizeSkillMessage } from '../src/skillTokens.ts'
import { latestTodos, parseTodos, todoSummary } from '../src/todos.ts'
import { classifyMarkdownHref, displayPath, resolveFileUrl, workspaceRelativePath } from '../src/workspace.ts'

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
  reduceUnread,
  resetBaseline,
} = await import('../src/sync.ts')
const { SessionStore } = await import('../src/sessionStore.ts')
const { buildHistoryRows } = await import('../src/timeline.ts')
const { parseQuestionAnswers, parseQuestionArgs } = await import('../src/toolCatalog.ts')
const { loadPersisted, persistedView, resolveModelPickerSky } = await import('../src/viewPersistence.ts')
const { clearWorkspaceCache, getLatestChangedFiles, loadChangedFiles, subscribeChangedFiles } = await import('../src/workspaceChanges.ts')
const { resolveSvgLinkHref } = await import('../src/interactions.ts')

type TextDeltaFrame = Parameters<typeof coalesceTextDelta>[2]
type NonReadyEnvelope = Exclude<StreamEnvelope, { type: 'ready' }>

void describe('sessionTitles', () => {
  void it('numbers multiple untitled sessions chronologically and preserves explicit titles', () => {
    const sB: ThreadSummary = { threadId: 'b', cwd: 'C:/repo', createdAt: '2026-01-02T00:00:00Z', updatedAt: '', title: null, status: null }
    const sA: ThreadSummary = { threadId: 'a', cwd: 'C:/repo', createdAt: '2026-01-01T00:00:00Z', updatedAt: '', title: '   ', status: null }
    const sC: ThreadSummary = { threadId: 'c', cwd: 'C:/repo', createdAt: '2026-01-03T00:00:00Z', updatedAt: '', title: 'Custom', status: null }
    const label = sessionTitles([sB, sA, sC])
    assert.equal(label(sA), '新任务 1')
    assert.equal(label(sB), '新任务 2')
    assert.equal(label(sC), 'Custom')
  })
})

void describe('todos', () => {
  void it('extracts the latest completed non-error todo snapshot and summarizes progress', () => {
    assert.equal(parseTodos({ todos: 'invalid' }), null)
    const turns: ThreadTurn[] = [
      {
        turnId: 't1',
        startedAt: '',
        status: 'completed',
        items: [
          {
            type: 'tool',
            id: '1',
            name: 'todo',
            status: 'completed',
            args: { todos: [{ content: 'Step 1', status: 'completed' }, { content: 'Step 2', status: 'in_progress' }] },
            result: { output: '', isError: false },
          },
          {
            type: 'tool',
            id: '2',
            name: 'todo',
            status: 'completed',
            args: { todos: [{ content: 'Broken', status: 'pending' }] },
            result: { output: 'failed', isError: true },
          },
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

void describe('workspace paths', () => {
  void it('normalizes Windows paths, rejects traversal, and encodes file URLs', () => {
    assert.equal(workspaceRelativePath('c:\\Repo\\src\\a.ts', 'C:/repo'), 'src/a.ts')
    assert.equal(workspaceRelativePath('../outside.ts', 'C:/repo'), null)
    assert.equal(workspaceRelativePath('D:/other/a.ts', 'C:/repo'), null)
    assert.equal(displayPath('C:\\Users\\Me\\file.txt', 'C:/repo', 'C:\\Users\\Me'), '~/file.txt')
    assert.equal(resolveFileUrl('docs/a#b?c.md', 'C:/repo')?.href, 'file:///C:/repo/docs/a%23b%3Fc.md')
  })
})

void describe('sync state machine property invariants', () => {
  const wsRoot = 'C:/repo'
  const wsKey = 'c:/repo'
  const makeSummary = (threadId: string, title: string | null, updatedAt = '2026-01-01T00:00:00Z'): ThreadSummary => ({
    threadId,
    cwd: wsRoot,
    createdAt: '2026-01-01T00:00:00Z',
    updatedAt,
    title,
    status: 'running',
  })
  const makeCatalog = (tag: string): RedactedModelCatalog => ({
    defaultSelection: null,
    providers: [{
      providerId: tag,
      displayName: tag,
      apiProtocol: 'messages',
      baseUrl: 'https://example.invalid',
      credentialConfigured: true,
      models: [],
    }],
    webSearch: { baseUrl: '', credentialConfigured: false },
    error: null,
  })
  const makeRuntime = (phase: SessionPhase = 'running'): SessionRuntime => ({
    phase,
    failure: null,
    selection: { provider: 'base', model: 'm1', reasoning: null },
    contextUsage: null,
    modelUsage: null,
    pendingQuestion: null,
    pendingMessages: [],
  })
  const makeBootstrap = (revision: number, sessions: ThreadSummary[], catalogTag = 'base'): AppBootstrap => ({
    revision,
    userHome: 'C:/Users/Test',
    workspaces: [{ root: wsRoot }],
    sessionsByWorkspace: { [wsKey]: sessions },
    sessionStates: Object.fromEntries(sessions.map(s => [s.threadId, { phase: 'running', failure: null }])),
    modelCatalog: makeCatalog(catalogTag),
  })
  const makeRead = (threadId: string, revision: number, text: string): SessionReadResult => ({
    revision,
    backgroundTasks: [],
    context: [],
    runtime: makeRuntime('running'),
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
  const makeDeltaFrame = (sessionId: string, revision: number, delta: string): TextDeltaFrame => ({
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

  void it('never duplicates text across session.read and preserves monotonic revisions under out-of-order streams', () => {
    const chunks = Array.from({ length: 12 }, (_, idx) => `[${idx}]`)
    const frames = chunks.map((delta, idx) => makeDeltaFrame('s1', 10 + idx, delta))

    fc.assert(fc.property(
      fc.integer({ min: 1, max: chunks.length - 2 }),
      fc.integer({ min: 0, max: chunks.length }),
      fc.array(fc.boolean(), { minLength: chunks.length, maxLength: chunks.length }),
      fc.array(fc.boolean(), { minLength: chunks.length, maxLength: chunks.length }),
      fc.array(fc.boolean(), { minLength: 48, maxLength: 48 }),
      (readAt, rawPreCount, staleKeep, dupFlags, scheduleBits) => {
        const sid = 's1'
        const preCount = rawPreCount % (readAt + 1)
        const snapshotRev = 10 + readAt - 1
        const snapshotText = chunks.slice(0, readAt).join('')

        let state = resetBaseline(makeBootstrap(5, [makeSummary(sid, 'init')]))
        let pending: TextDeltaFrame | null = null
        const commitPending = () => {
          if (pending === null) return
          const d = pending
          pending = null
          state = reduceStream(state, d)
        }

        state = acceptSessionRead(state, makeRead(sid, 5, ''))
        for (let i = 0; i < preCount; i += 1) {
          const frame = frames[i]
          if (!frame) continue
          const step = coalesceTextDelta(state, pending, frame)
          if (step.action === 'merge') pending = step.next
          else if (step.action === 'replace') { commitPending(); pending = step.next }
          else if (step.action === 'passthrough') { commitPending(); state = reduceStream(state, frame) }
        }
        pending = null
        state = acceptSessionRead(state, makeRead(sid, snapshotRev, snapshotText))
        let prevLiveRev = state.liveSessions[sid]?.revision ?? 0

        const stale: TextDeltaFrame[] = []
        for (let i = 0; i < readAt; i += 1) {
          const frame = frames[i]
          if (!frame) continue
          if (staleKeep[i]) stale.push(frame)
          if (dupFlags[i]) stale.push(frame)
        }
        const post: TextDeltaFrame[] = []
        for (let i = readAt; i < frames.length; i += 1) {
          const frame = frames[i]
          if (!frame) continue
          post.push(frame)
          if (dupFlags[i]) post.push(frame)
        }
        const stream: TextDeltaFrame[] = []
        let pi = 0
        let si = 0
        let bit = 0
        while (pi < post.length || si < stale.length) {
          const nextFrame = si < stale.length && (pi >= post.length || scheduleBits[bit++ % scheduleBits.length])
            ? stale[si++]
            : post[pi++]
          if (nextFrame) stream.push(nextFrame)
        }

        for (const frame of stream) {
          const step = coalesceTextDelta(state, pending, frame)
          if (step.action === 'merge') pending = step.next
          else if (step.action === 'replace') { commitPending(); pending = step.next }
          else if (step.action === 'passthrough') { commitPending(); state = reduceStream(state, frame) }
          if (scheduleBits[bit++ % scheduleBits.length]) commitPending()
          const liveRev = state.liveSessions[sid]?.revision ?? -1
          assert.ok(liveRev >= prevLiveRev, 'liveSession revision must be monotonic')
          prevLiveRev = liveRev
        }
        commitPending()

        const finalMsg = state.session?.facts[0]?.items[0]
        assert.equal(finalMsg?.type, 'message')
        assert.equal(finalMsg.text, chunks.join(''))
      },
    ), { numRuns: 120 })
  })

  void it('never reverts newer modelCatalog or evicts newly started sessions on stale app_changed, and prunes deleted sessions immediately after session_settled', () => {
    fc.assert(fc.property(
      fc.integer({ min: 11, max: 14 }),
      fc.integer({ min: 11, max: 14 }),
      (startRev, catalogRev) => {
        let state = resetBaseline(makeBootstrap(10, [makeSummary('s0', 'old')], 'v0'))
        const staleBootstrapRev = Math.min(startRev, catalogRev) - 1

        state = acceptSessionStart(state, {
          revision: startRev,
          summary: makeSummary('s-new', 'new-session', '2026-01-02T00:00:00Z'),
          status: { phase: 'running', failure: null },
        })
        state = acceptModelCatalog(state, { revision: catalogRev, catalog: makeCatalog('v-saved') })

        const envelopeRev = Math.max(startRev, catalogRev) + 1
        const afterBootstrap = reduceStream(state, {
          type: 'app_changed',
          revision: envelopeRev,
          payload: makeBootstrap(staleBootstrapRev, [makeSummary('s0', 'old')], 'v-stale'),
        })

        assert.equal(afterBootstrap.bootstrap?.modelCatalog.providers[0]?.providerId, 'v-saved')
        const pruned = pruneStaleSelection(afterBootstrap.bootstrap, {
          liveSessions: afterBootstrap.liveSessions,
          session: afterBootstrap.session,
          selectedWorkspaceRoot: wsKey,
          selectedSessionId: 's-new',
        })
        assert.equal(pruned.selectionDropped, false)
        assert.equal(pruned.selectedSessionId, 's-new')

        const settledRev = envelopeRev + 1
        const settled = reduceStream(afterBootstrap, {
          type: 'session_settled',
          revision: settledRev,
          sessionId: 's-new',
          payload: makeRuntime('idle'),
          summary: makeSummary('s-new', 'settled-session', '2026-01-02T00:01:00Z'),
        })
        const afterDelete = reduceStream(settled, {
          type: 'app_changed',
          revision: settledRev + 1,
          payload: makeBootstrap(settledRev, [makeSummary('s0', 'old')], 'v-newer'),
        })
        assert.equal(afterDelete.bootstrap?.modelCatalog.providers[0]?.providerId, 'v-newer')
        const prunedAfterDelete = pruneStaleSelection(afterDelete.bootstrap, {
          liveSessions: afterDelete.liveSessions,
          session: afterDelete.session,
          selectedWorkspaceRoot: wsKey,
          selectedSessionId: 's-new',
        })
        assert.equal(prunedAfterDelete.selectionDropped, true)
      },
    ), { numRuns: 100 })
  })

  void it('clears loaded session context on context/invalidated without altering turn facts', () => {
    let state = resetBaseline(makeBootstrap(5, [makeSummary('s1', 'one')]))
    state = acceptSessionRead(state, makeRead('s1', 6, 'hello'))
    state = reduceStream(state, {
      type: 'turn_event',
      revision: 7,
      sessionId: 's1',
      payload: {
        turnId: null,
        phase: 'idle',
        method: 'context/loaded',
        params: {
          context: [{ id: 'tools', group: 'tools', label: 'Tools', detail: 'built-in', tokens: 100, enabled: true, locked: false }],
        },
      },
    })
    assert.equal(state.session?.context?.length, 1)
    const factsBefore = state.session?.facts
    state = reduceStream(state, {
      type: 'turn_event',
      revision: 8,
      sessionId: 's1',
      payload: { turnId: null, phase: 'idle', method: 'context/invalidated' },
    })
    assert.equal(state.session?.context, null)
    assert.equal(state.session?.facts, factsBefore)
  })

  void it('converges monotonically under arbitrary out-of-order stream revisions and keeps unread set consistent', () => {
    const phaseArb = fc.constantFrom<SessionPhase>('idle', 'running', 'compacting', 'stopping')
    const eventArb = fc.record({
      revision: fc.integer({ min: 1, max: 40 }),
      sessionId: fc.constantFrom('s1', 's2'),
      phase: phaseArb,
      kind: fc.constantFrom<'session_changed' | 'session_settled' | 'session_summary_changed'>('session_changed', 'session_settled', 'session_summary_changed'),
    })

    fc.assert(fc.property(
      fc.array(eventArb, { minLength: 1, maxLength: 30 }),
      fc.constantFrom<string | null>(null, 's1', 's2'),
      (events, selected) => {
        let state = resetBaseline(makeBootstrap(5, [makeSummary('s1', 'one'), makeSummary('s2', 'two')]))
        let unread: ReadonlySet<string> = new Set()

        for (const ev of events) {
          const prev = state
          const frame: NonReadyEnvelope = ev.kind === 'session_changed'
            ? { type: 'session_changed', revision: ev.revision, sessionId: ev.sessionId, payload: makeRuntime(ev.phase) }
            : ev.kind === 'session_settled'
              ? {
                type: 'session_settled',
                revision: ev.revision,
                sessionId: ev.sessionId,
                payload: makeRuntime(ev.phase),
                summary: makeSummary(ev.sessionId, `rev-${ev.revision}`),
              }
              : {
                type: 'session_summary_changed',
                revision: ev.revision,
                summary: makeSummary(ev.sessionId, `rev-${ev.revision}`),
              }

          state = reduceStream(state, frame)
          assert.ok(state.revision >= prev.revision, 'stream revision must be monotonic')
          if (ev.revision <= prev.revision) {
            assert.equal(state, prev, 'stale revision frame must be a strict no-op')
          } else {
            assert.equal(state.revision, ev.revision)
          }
          for (const sid of ['s1', 's2']) {
            assert.ok(
              (state.liveSessions[sid]?.revision ?? 0) >= (prev.liveSessions[sid]?.revision ?? 0),
              'per-session revision must be monotonic',
            )
          }
          unread = reduceUnread(unread, prev.liveSessions, state.liveSessions, selected)
          if (selected !== null) assert.equal(unread.has(selected), false, 'selected session must never be unread')
          for (const id of unread) {
            assert.equal(state.liveSessions[id]?.phase, 'idle', 'every unread session must be idle')
          }
        }
      },
    ), { numRuns: 100 })
  })
})

void describe('splitMarkdownBlocks property invariants', () => {
  const atoms = [
    'Paragraph with **bold**, `inline.ts`, and [link](https://example.com).',
    '## Section Heading\nFollowed by a second line.',
    '```ts\nconst a = 1;\n\n// blank line inside fence\n# not a heading\n```',
    '```yaml\n[section]: value\n\nkey: 1\n```',
    '~~~rust\nfn main() {\n\n    println!("hi");\n}\n~~~',
    '$$\n\\sum_{i=1}^n i\n\n= \\frac{n(n+1)}{2}\n$$',
    '$$$\na + b\n\n= c\n$$$',
    '    const x = 1;\n    const y = 2;',
    '| Col A | Col B |\n| --- | --- |\n| 1 | 2 |\n| 3 | 4 |',
    '- item one\n\n  continuation paragraph\n\n- item two',
    '> quote line 1\n>\n> quote line 2',
  ] as const

  const mdParser = unified().use(remarkParse).use(remarkMath)

  function stripPositions(node: unknown): unknown {
    if (Array.isArray(node)) return node.map(stripPositions)
    if (!node || typeof node !== 'object') return node
    const out: Record<string, unknown> = {}
    for (const [key, value] of Object.entries(node)) {
      if (key === 'position') continue
      out[key] = stripPositions(value)
    }
    return out
  }

  function parseTopLevel(text: string): unknown[] {
    return stripPositions(mdParser.parse(text).children) as unknown[]
  }

  function nonBlankLines(text: string): string[] {
    return text.replace(/\r\n/g, '\n').split('\n').filter(line => line.trim() !== '')
  }

  void it('preserves all non-blank content, matches remark-math top-level AST equivalence, and keeps closed prefixes stable while streaming', () => {
    fc.assert(fc.property(
      fc.array(fc.constantFrom(...atoms), { minLength: 2, maxLength: 8 }),
      parts => {
        const full = parts.join('\n\n')
        const fullBlocks = splitMarkdownBlocks(full)

        assert.deepEqual(fullBlocks.flatMap(nonBlankLines), nonBlankLines(full))
        assert.deepEqual(fullBlocks.flatMap(parseTopLevel), parseTopLevel(full))

        let prevBlocks: string[] = []
        const steps = 12
        for (let s = 1; s <= steps; s += 1) {
          const prefix = full.slice(0, Math.ceil((full.length * s) / steps))
          const curBlocks = splitMarkdownBlocks(prefix)
          assert.deepEqual(curBlocks.flatMap(nonBlankLines), nonBlankLines(prefix))
          const stableCount = Math.max(0, prevBlocks.length - 1)
          assert.ok(curBlocks.length >= stableCount)
          for (let i = 0; i < stableCount; i += 1) {
            assert.equal(curBlocks[i], prevBlocks[i])
          }
          prevBlocks = curBlocks
        }
      },
    ), { numRuns: 100 })

    for (const [md, expectedBlocks] of [
      ['Intro\n\n```yaml\n[section]: value\n```\n\nPara A\n\nPara B', 4],
      ['Intro\n\n    $$a + b\n\nPara A\n\nPara B', 4],
      ['Intro\n\n$$$\na + b\n$$$\n\nPara A', 3],
    ] as const) {
      const blocks = splitMarkdownBlocks(md)
      assert.equal(blocks.length, expectedBlocks)
      assert.deepEqual(blocks.flatMap(parseTopLevel), parseTopLevel(md))
    }
  })
})

void describe('highlightEngine tokenizeIncremental property invariants', () => {
  void it('matches full-string Shiki highlighting across arbitrary chunk splits including CRLF boundaries', async () => {
    const highlighter = await loadLanguage('typescript')
    const lineAtoms = [
      'const count: number = 42;',
      '/* multi-line',
      '   comment line */',
      'const msg = `hello ${count}`;',
      'export function add(a: number, b: number) {',
      '  return a + b;',
      '}',
      '// trailing comment',
      '',
    ] as const

    fc.assert(fc.property(
      fc.array(fc.constantFrom(...lineAtoms), { minLength: 1, maxLength: 8 }),
      fc.array(fc.constantFrom('\n', '\r\n'), { minLength: 8, maxLength: 8 }),
      fc.array(fc.integer({ min: 0, max: 256 }), { minLength: 1, maxLength: 16 }),
      (lines, seps, rawCuts) => {
        let full = lines[0] ?? ''
        for (let i = 1; i < lines.length; i += 1) {
          full += (seps[(i - 1) % seps.length] ?? '\n') + (lines[i] ?? '')
        }
        if (full.length === 0) return

        // Include explicit cuts right between \r and \n whenever CRLF occurs.
        const cutSet = new Set<number>([full.length])
        for (const raw of rawCuts) {
          const idx = 1 + (raw % full.length)
          cutSet.add(idx)
        }
        for (let i = 0; i < full.length - 1; i += 1) {
          if (full.charCodeAt(i) === 13 && full.charCodeAt(i + 1) === 10) cutSet.add(i + 1)
        }
        const cuts = [...cutSet].sort((a, b) => a - b)

        let base: StreamGrammarState | null = null
        let merged: ReturnType<typeof tokenizeIncremental>['lines'] = []
        for (const end of cuts) {
          const prefix = full.slice(0, end)
          const delta = prefix.slice(base ? base.committedEnd : 0)
          const step = tokenizeIncremental(highlighter, delta, 'typescript', base)
          merged = step.replaceFromLine > 0 ? merged.slice(0, step.replaceFromLine).concat(step.lines) : step.lines
          base = step.nextState
        }

        const expected = highlighter.codeToTokens(full, {
          lang: 'typescript',
          themes: { light: 'github-light', dark: 'github-dark' },
          defaultColor: false,
        }).tokens

        assert.deepEqual(packTokens(merged), packTokens(expected))
      },
    ), { numRuns: 60 })
  })
})

void describe('skillTokens property invariants', () => {
  const skills: SkillReference[] = [
    { name: 'review', path: '.agents/skills/review/SKILL.md' },
    { name: 'qa-check', path: '.agents/skills/qa-check/SKILL.md' },
  ]
  const skillByName = new Map(skills.map(skill => [skill.name, skill]))

  void it('preserves exact lossless offsets and ignores /skill inside fences, inline backticks, or attached tokens', () => {
    const linePartArb = fc.constantFrom(
      'plain',
      '/review',
      '/qa-check',
      '/unknown',
      '`/review`',
      '`` /qa-check ``',
      'foo/review',
      '/review`code`',
      '`code`/review',
      '/review/sub',
      ' ',
      '  ',
      '\t',
    )
    const blockArb = fc.oneof(
      fc.array(linePartArb, { minLength: 1, maxLength: 6 }).map(parts => parts.join('')),
      fc.constantFrom('```', '````', '~~~').chain(fence =>
        fc.constantFrom('', 'ts', 'md').map(info => `${fence}${info}\n/review /qa-check\n${fence}`)),
    )

    fc.assert(fc.property(
      fc.array(blockArb, { minLength: 0, maxLength: 6 }),
      fc.constantFrom('\n', '\r\n'),
      (blocks, sep) => {
        const text = blocks.join(sep)
        const segments = tokenizeSkillMessage(text, skills)

        assert.equal(segments.map(seg => seg.text).join(''), text)
        let cursor = 0
        for (const seg of segments) {
          assert.equal(seg.start, cursor)
          assert.equal(text.slice(seg.start, seg.end), seg.text)
          assert.ok(seg.end > seg.start)
          if (seg.type === 'skill') {
            assert.equal(seg.text, `/${seg.skill.name}`)
            assert.equal(skillByName.get(seg.skill.name), seg.skill)
          }
          cursor = seg.end
        }
        assert.equal(cursor, text.length)
      },
    ), { numRuns: 150 })

    // Explicit invariants: fenced blocks, inline code, and attached tokens never emit skill tokens,
    // while standalone /skill outside code does.
    const fencedAndInline = [
      '```md',
      '/review /qa-check',
      '```',
      '~~~',
      '/review',
      '~~~',
      'use `/review` and `` /qa-check `` and foo/review and /review`x` and `x`/qa-check',
    ].join('\n')
    assert.deepEqual(
      tokenizeSkillMessage(fencedAndInline, skills).filter(seg => seg.type === 'skill'),
      [],
    )

    const mixed = 'Run /review then `/qa-check` then\n```\n/review\n```\nfinally /qa-check'
    const hits = tokenizeSkillMessage(mixed, skills).filter(seg => seg.type === 'skill')
    assert.deepEqual(
      hits.map(seg => [seg.skill.name, seg.start, seg.end]),
      [
        ['review', 4, 11],
        ['qa-check', mixed.lastIndexOf('/qa-check'), mixed.length],
      ],
    )
  })
})

void describe('SessionStore resync & load-state transitions', () => {
  const emptyBootstrap = (revision: number): AppBootstrap => ({
    revision,
    userHome: null,
    workspaces: [{ root: 'C:/repo' }],
    sessionsByWorkspace: { 'c:/repo': [] },
    sessionStates: {},
    modelCatalog: { providers: [], defaultSelection: null, error: null, webSearch: { baseUrl: '', credentialConfigured: false } },
    drafts: {},
    uiPrefs: {},
  })

  void it('keeps bootstrapLoad error when connect fails and avoids duplicate resync on stale ready', async () => {
    const calls: string[] = []
    let failConnect = true
    const stream: { emit: ((frame: StreamEnvelope) => void) | null } = { emit: null }
    const store = new SessionStore({
      connect: async onFrame => {
        calls.push('connect')
        stream.emit = onFrame
        if (failConnect) throw new Error('bridge offline')
        return { type: 'ready', revision: 10 }
      },
      rpc: (async (method: string) => {
        calls.push(`rpc:${method}`)
        if (method === 'app.bootstrap') return { type: 'success', result: emptyBootstrap(10) }
        return { type: 'success', result: null }
      }) as never,
    })

    await store.resync({ reconnect: true })
    assert.equal(store.getSnapshot().bootstrapLoad.status, 'error')
    assert.deepEqual(calls, ['connect'])

    failConnect = false
    await store.resync()
    assert.equal(store.getSnapshot().bootstrapLoad.status, 'idle')
    assert.deepEqual(calls.slice(0, 3), ['connect', 'connect', 'rpc:app.bootstrap'])

    const bootstrapCount = () => calls.filter(call => call === 'rpc:app.bootstrap').length

    // Stale ready frame (revision <= baseline) must not trigger a second resync.
    const countBefore = calls.length
    const bootstrapsBefore = bootstrapCount()
    stream.emit?.({ type: 'ready', revision: 10 })
    await Promise.resolve()
    assert.equal(calls.length, countBefore)
    assert.equal(bootstrapCount(), bootstrapsBefore)

    // Newer ready frame (revision > baseline) triggers exactly one automatic resync.
    stream.emit?.({ type: 'ready', revision: 11 })
    const deadline = Date.now() + 1000
    while ((bootstrapCount() === bootstrapsBefore || store.getSnapshot().bootstrapLoad.status !== 'idle')
      && Date.now() < deadline) {
      await new Promise(resolve => setTimeout(resolve, 5))
    }
    await new Promise(resolve => setTimeout(resolve, 10))
    assert.equal(bootstrapCount(), bootstrapsBefore + 1)
    assert.equal(calls.slice(countBefore).filter(call => call === 'rpc:app.bootstrap').length, 1)
    assert.equal(calls.slice(countBefore).includes('connect'), false)
    assert.equal(store.getSnapshot().bootstrapLoad.status, 'idle')
  })
})

void describe('tool payloads & structured DiffStats', () => {
  void it('validates ask_user_question args/output and rejects malformed entries without throwing', () => {
    assert.deepEqual(parseQuestionArgs(null), [])
    assert.deepEqual(parseQuestionArgs({ questions: [{ id: 1, question: 'bad' }, { id: 'q1', question: 'Pick one?' }] }), [
      { id: 'q1', question: 'Pick one?' },
    ])
    assert.equal(parseQuestionAnswers('not-json'), null)
    assert.equal(parseQuestionAnswers(JSON.stringify({ answers: [{ id: 'q1', selected: [123], text: '', skipped: false }] })), null)
    assert.equal(parseQuestionAnswers(JSON.stringify({ answers: [{ id: 'q1', selected: [], text: null, skipped: false }] })), null)
    assert.deepEqual(
      parseQuestionAnswers(JSON.stringify({ answers: [{ id: 'q1', selected: ['A'], text: 'note', skipped: false }] })),
      [{ id: 'q1', selected: ['A'], text: 'note', skipped: false }],
    )
  })

  void it('derives turn edits solely from structured diffStats rather than output regex scraping', () => {
    const spoofedTurn: ThreadTurn = {
      turnId: 't1',
      startedAt: '',
      status: 'completed',
      items: [{
        type: 'tool',
        id: 'tool-1',
        name: 'edit',
        status: 'completed',
        args: { path: 'src/a.ts' },
        result: { output: '+99 -88\n@@ -1 +1 @@\n', isError: false },
      }],
    }
    assert.equal(buildHistoryRows([spoofedTurn], false).some(row => row.item.type === 'turn_changes'), false)

    const structuredTurn: ThreadTurn = {
      turnId: 't2',
      startedAt: '',
      status: 'completed',
      items: [{
        type: 'tool',
        id: 'tool-2',
        name: 'edit',
        status: 'completed',
        args: { path: 'src/a.ts' },
        result: { output: 'ignored header', diffStats: { added: 3, deleted: 1, truncated: false }, isError: false },
      }],
    }
    const changes = buildHistoryRows([structuredTurn], false).find(row => row.item.type === 'turn_changes')
    assert.deepEqual(changes?.item, {
      type: 'turn_changes',
      edits: [{ path: 'src/a.ts', added: 3, deleted: 1, created: false }],
    })
  })
})

void describe('loadPersisted viewportAnchors validation', () => {
  void it('keeps valid anchors and strips malformed or non-finite entries', () => {
    const view = loadPersisted({
      viewportAnchors: {
        okAnchored: { mode: 'anchored', anchorItemId: 'item-1', offset: 12.5 },
        okFollowing: { mode: 'following', anchorItemId: null, offset: 0 },
        badNull: null,
        badEmptyId: { mode: 'anchored', anchorItemId: '', offset: 4 },
        badIdType: { mode: 'anchored', anchorItemId: 42, offset: 4 },
        badOffset: { mode: 'anchored', anchorItemId: 'item-2', offset: Number.NaN },
        badMode: { mode: 'unknown', anchorItemId: 'item-3', offset: 0 },
      },
    })
    assert.deepEqual(view.viewportAnchors, {
      okAnchored: { mode: 'anchored', anchorItemId: 'item-1', offset: 12.5 },
      okFollowing: { mode: 'following', anchorItemId: null, offset: 0 },
    })
    assert.equal(view.modelPickerStyle, 'auto')
    assert.equal(loadPersisted({ modelPickerStyle: 'day' }).modelPickerStyle, 'day')
    assert.equal(loadPersisted({ modelPickerStyle: 'night' }).modelPickerStyle, 'night')
    assert.equal(persistedView(loadPersisted({ modelPickerStyle: 'night' })).modelPickerStyle, 'night')
    assert.equal(loadPersisted({ modelPickerStyle: 'invalid' }).modelPickerStyle, 'auto')
    assert.equal(resolveModelPickerSky('auto', 'light'), 'day')
    assert.equal(resolveModelPickerSky('auto', 'dark'), 'night')
    assert.equal(resolveModelPickerSky('day', 'dark'), 'day')
    assert.equal(resolveModelPickerSky('night', 'light'), 'night')
  })
})

void describe('workspaceChanges out-of-order & cache invalidation', () => {
  void it('prevents stale responses from overwriting newer completions or cleared workspaces', async () => {
    clearWorkspaceCache()
    let notifications = 0
    const unsub = subscribeChangedFiles(() => { notifications += 1 })
    try {
      let resolveSlow!: (files: Array<{ path: string; added: number; deleted: number; status: 'modified' }>) => void
      const slow = loadChangedFiles('C:/repo-race', false, 'v1', () => new Promise(resolve => { resolveSlow = resolve }))
      const fast = loadChangedFiles('C:/repo-race', false, 'v2', () => Promise.resolve([
        { path: 'new.ts', added: 2, deleted: 0, status: 'modified' },
      ]))
      await fast
      const countAfterFast = notifications
      assert.deepEqual(getLatestChangedFiles('C:/repo-race')?.map(f => f.path), ['new.ts'])

      resolveSlow([{ path: 'stale.ts', added: 1, deleted: 0, status: 'modified' }])
      await slow
      assert.deepEqual(getLatestChangedFiles('C:/repo-race')?.map(f => f.path), ['new.ts'])
      assert.equal(notifications, countAfterFast)

      let resolveAfterClear!: (files: Array<{ path: string; added: number; deleted: number; status: 'modified' }>) => void
      const inflight = loadChangedFiles('C:/repo-race', true, 'v3', () => new Promise(resolve => { resolveAfterClear = resolve }))
      clearWorkspaceCache('C:/repo-race')
      assert.equal(getLatestChangedFiles('C:/repo-race'), undefined)
      resolveAfterClear([{ path: 'zombie.ts', added: 1, deleted: 0, status: 'modified' }])
      await inflight
      assert.equal(getLatestChangedFiles('C:/repo-race'), undefined)
    } finally {
      unsub()
      clearWorkspaceCache()
    }
  })
})

void describe('SVG link security parity with classifyMarkdownHref', () => {
  void it('blocks tauri.localhost, control chars, and non-http schemes while allowing case-insensitive http(s)', () => {
    assert.equal(resolveSvgLinkHref('https://tauri.localhost/secret'), null)
    assert.equal(resolveSvgLinkHref('HTTP://TAURI.LOCALHOST/x'), null)
    assert.equal(resolveSvgLinkHref('https://example.com/\nfoo'), null)
    assert.equal(resolveSvgLinkHref('javascript:alert(1)'), null)
    assert.equal(resolveSvgLinkHref('file:///C:/Windows/win.ini'), null)
    assert.equal(resolveSvgLinkHref('mailto:test@example.com'), null)
    assert.equal(resolveSvgLinkHref('HTTPS://EXAMPLE.COM/docs'), 'HTTPS://EXAMPLE.COM/docs')
    assert.deepEqual(classifyMarkdownHref('HTTPS://EXAMPLE.COM/docs'), { kind: 'external', href: 'HTTPS://EXAMPLE.COM/docs' })
    assert.deepEqual(classifyMarkdownHref('https://tauri.localhost/secret'), { kind: 'none' })
  })
})
