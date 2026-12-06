import { loadLanguage, packTokens, tokenizeFull, type LanguageId } from './highlightEngine'

export type WorkerRequest =
  | { type: 'warm'; lang: LanguageId }
  | { type: 'tokenize'; id: number; code: string; lang: LanguageId }

export type WorkerResponse =
  | { type: 'done'; id: number; json: string }
  | { type: 'error'; id: number }

const warmed = new Set<LanguageId>()

self.onmessage = async (event: MessageEvent<WorkerRequest>) => {
  const message = event.data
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
    const lines = tokenizeFull(highlighter, message.code, message.lang)
    const json = JSON.stringify(packTokens(lines))
    self.postMessage({ type: 'done', id: message.id, json } satisfies WorkerResponse)
  } catch {
    self.postMessage({ type: 'error', id: message.id } satisfies WorkerResponse)
  }
}
