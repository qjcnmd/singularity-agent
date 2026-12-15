import type { GrammarState, ThemedToken } from '@shikijs/core'
import type {
  LanguageId,
  PackedHighlight,
  PackedPalette,
  PackedToken,
} from './highlightTypes'

type LanguageLoader = () => Promise<{ default: Parameters<Highlighter['loadLanguage']> }>

const LANGUAGE_LOADERS: Record<LanguageId, LanguageLoader> = {
  javascript: () => import('@shikijs/langs/javascript'),
  jsx: () => import('@shikijs/langs/jsx'),
  typescript: () => import('@shikijs/langs/typescript'),
  tsx: () => import('@shikijs/langs/tsx'),
  rust: () => import('@shikijs/langs/rust'),
  python: () => import('@shikijs/langs/python'),
  json: () => import('@shikijs/langs/json'),
  yaml: () => import('@shikijs/langs/yaml'),
  toml: () => import('@shikijs/langs/toml'),
  markdown: () => import('@shikijs/langs/markdown'),
  css: () => import('@shikijs/langs/css'),
  html: () => import('@shikijs/langs/html'),
  bash: () => import('@shikijs/langs/bash'),
  powershell: () => import('@shikijs/langs/powershell'),
  go: () => import('@shikijs/langs/go'),
  sql: () => import('@shikijs/langs/sql'),
  c: () => import('@shikijs/langs/c'),
  cpp: () => import('@shikijs/langs/cpp'),
  java: () => import('@shikijs/langs/java'),
  diff: () => import('@shikijs/langs/diff'),
}

export type Highlighter = Awaited<ReturnType<typeof import('@shikijs/core')['createHighlighterCore']>>

export interface StreamGrammarState {
  lang: LanguageId
  epoch: number
  committedEnd: number
  committedLineCount: number
  grammarState: GrammarState | undefined
}

let highlighterPromise: Promise<Highlighter> | null = null
const languagePromises = new Map<LanguageId, Promise<Highlighter>>()
let grammarEpoch = 0

export function currentGrammarEpoch(): number {
  return grammarEpoch
}

function loadHighlighter(): Promise<Highlighter> {
  highlighterPromise ??= Promise.all([
    import('@shikijs/core'),
    import('@shikijs/engine-javascript'),
    import('@shikijs/themes/github-light'),
    import('@shikijs/themes/github-dark'),
  ]).then(([core, engine, theme, darkTheme]) => core.createHighlighterCore({
    themes: [theme.default, darkTheme.default],
    langs: [],
    engine: engine.createJavaScriptRegexEngine(),
  })).catch(error => {
    highlighterPromise = null
    throw error
  })
  return highlighterPromise
}

export function loadLanguage(language: LanguageId): Promise<Highlighter> {
  let pending = languagePromises.get(language)
  if (!pending) {
    pending = Promise.all([loadHighlighter(), LANGUAGE_LOADERS[language]()]).then(async ([highlighter, grammar]) => {
      await highlighter.loadLanguage(...grammar.default)
      grammarEpoch += 1
      return highlighter
    }).catch(error => {
      languagePromises.delete(language)
      throw error
    })
    languagePromises.set(language, pending)
  }
  return pending
}

function tokenizeSegment(
  highlighter: Highlighter,
  code: string,
  lang: LanguageId,
  grammarState: GrammarState | undefined,
): { lines: ThemedToken[][]; grammarState: GrammarState | undefined } {
  const result = highlighter.codeToTokens(code, {
    lang,
    themes: { light: 'github-light', dark: 'github-dark' },
    defaultColor: false,
    grammarState,
  })
  return { lines: result.tokens, grammarState: result.grammarState }
}

export function tokenizeIncremental(
  highlighter: Highlighter,
  delta: string,
  lang: LanguageId,
  base: StreamGrammarState | null,
): { lines: ThemedToken[][]; replaceFromLine: number; nextState: StreamGrammarState } {
  const replaceFromLine = base ? base.committedLineCount : 0
  let committedEnd = base ? base.committedEnd : 0
  let committedLineCount = replaceFromLine
  let grammarState = base?.grammarState

  const deltaLastNl = delta.lastIndexOf('\n')
  let lines: ThemedToken[][]

  if (deltaLastNl >= 0) {
    // Strip trailing CR before LF so CRLF segments tokenize identically to full-file Shiki output.
    const sliceEnd = deltaLastNl > 0 && delta.charCodeAt(deltaLastNl - 1) === 13 ? deltaLastNl - 1 : deltaLastNl
    const committed = tokenizeSegment(highlighter, delta.slice(0, sliceEnd), lang, grammarState)
    grammarState = committed.grammarState
    committedEnd += deltaLastNl + 1
    committedLineCount += committed.lines.length
    const tail = delta.slice(deltaLastNl + 1)
    if (tail.length > 0) {
      const tailTokens = tokenizeSegment(highlighter, tail, lang, grammarState)
      lines = committed.lines.concat(tailTokens.lines)
    } else {
      lines = [...committed.lines, []]
    }
  } else {
    lines = tokenizeSegment(highlighter, delta, lang, grammarState).lines
  }

  return {
    lines,
    replaceFromLine,
    nextState: { lang, epoch: grammarEpoch, committedEnd, committedLineCount, grammarState },
  }
}

export function packTokens(lines: readonly (readonly ThemedToken[])[]): PackedHighlight {
  const palette: PackedPalette = []
  const indexByKey = new Map<string, number>()
  const packedLines: PackedToken[][] = lines.map(line => line.map(token => {
    const italic = (token.fontStyle ?? 0) & 1 ? 'italic' : undefined
    const bold = (token.fontStyle ?? 0) & 2 ? 'bold' : undefined
    const light = token.htmlStyle?.['--shiki-light'] ?? ''
    const dark = token.htmlStyle?.['--shiki-dark'] ?? ''
    const key = `${light}\0${dark}\0${italic ?? ''}\0${bold ?? ''}`
    let idx = indexByKey.get(key)
    if (idx === undefined) {
      idx = palette.length
      indexByKey.set(key, idx)
      const style: Record<string, string | number | undefined> = {}
      if (light) style['--shiki-light'] = light
      if (dark) style['--shiki-dark'] = dark
      if (italic) style.fontStyle = italic
      if (bold) style.fontWeight = bold
      palette.push(style)
    }
    return [token.content, idx]
  }))
  return { p: palette, l: packedLines }
}
