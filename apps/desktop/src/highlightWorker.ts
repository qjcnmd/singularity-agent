import { currentGrammarEpoch, loadLanguage, packTokens, tokenizeIncremental, type StreamGrammarState } from './highlightEngine'
import type { LanguageId, WorkerRequest, WorkerResponse } from './highlightTypes'

const MAX_STREAM_STATES = 32
const warmed = new Set<LanguageId>()
const streamStates = new Map<number, StreamGrammarState>()

function setStreamState(streamId: number, state: StreamGrammarState): void {
  if (streamStates.has(streamId)) {
    streamStates.delete(streamId)
  } else if (streamStates.size >= MAX_STREAM_STATES) {
    const oldest = streamStates.keys().next().value
    if (oldest !== undefined) streamStates.delete(oldest)
  }
  streamStates.set(streamId, state)
}

self.onmessage = async (event: MessageEvent<WorkerRequest>) => {
  const message = event.data
  if (message.type === 'release') {
    streamStates.delete(message.streamId)
    return
  }
  if (message.type === 'warm') {
    if (warmed.has(message.lang)) return
    warmed.add(message.lang)
    try {
      const highlighter = await loadLanguage(message.lang)
      highlighter.codeToTokens(' ', {
        lang: message.lang,
        themes: { light: 'github-light', dark: 'github-dark' },
        defaultColor: false,
      })
    } catch {
      warmed.delete(message.lang)
    }
    return
  }

  try {
    const highlighter = await loadLanguage(message.lang)
    warmed.add(message.lang)
    let base: StreamGrammarState | null = null
    if (message.streamId > 0 && message.expectedCommittedEnd > 0) {
      const cached = streamStates.get(message.streamId)
      if (
        !cached
        || cached.lang !== message.lang
        || cached.epoch !== currentGrammarEpoch()
        || cached.committedEnd !== message.expectedCommittedEnd
      ) {
        streamStates.delete(message.streamId)
        self.postMessage({ type: 'miss', id: message.id } satisfies WorkerResponse)
        return
      }
      base = cached
    }
    const { lines, replaceFromLine, nextState } = tokenizeIncremental(highlighter, message.delta, message.lang, base)
    if (message.streamId > 0) setStreamState(message.streamId, nextState)
    const json = JSON.stringify(packTokens(lines))
    self.postMessage({
      type: 'done',
      id: message.id,
      replaceFromLine,
      committedEnd: nextState.committedEnd,
      json,
    } satisfies WorkerResponse)
  } catch {
    if (message.streamId > 0) streamStates.delete(message.streamId)
    self.postMessage({
      type: message.streamId > 0 && message.expectedCommittedEnd > 0 ? 'miss' : 'error',
      id: message.id,
    } satisfies WorkerResponse)
  }
}
