import { createElement, useEffect, useLayoutEffect, useMemo, useRef, useState, type CSSProperties } from 'react'

const LANGUAGE_LOADERS = {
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
} as const

type LanguageId = keyof typeof LANGUAGE_LOADERS
const LANGUAGE_ALIASES: Record<string, LanguageId> = {
  js: 'javascript',
  mjs: 'javascript',
  cjs: 'javascript',
  ts: 'typescript',
  mts: 'typescript',
  cts: 'typescript',
  rs: 'rust',
  py: 'python',
  yml: 'yaml',
  md: 'markdown',
  htm: 'html',
  sh: 'bash',
  zsh: 'bash',
  shell: 'bash',
  ps1: 'powershell',
  pwsh: 'powershell',
  h: 'c',
  hpp: 'cpp',
  cc: 'cpp',
  cxx: 'cpp',
  'c++': 'cpp',
}

function languageIdFor(language: string): LanguageId | 'text' {
  const name = language.trim().split(/\s+/)[0].toLowerCase()
  if (Object.hasOwn(LANGUAGE_LOADERS, name)) return name as LanguageId
  return Object.hasOwn(LANGUAGE_ALIASES, name) ? LANGUAGE_ALIASES[name] : 'text'
}

type Highlighter = Awaited<ReturnType<typeof import('@shikijs/core')['createHighlighterCore']>>

type HighlightedLines = ReturnType<Highlighter['codeToTokens']>['tokens']

let highlighterPromise: Promise<Highlighter> | null = null
let grammarEpoch = 0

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

const languagePromises = new Map<LanguageId, Promise<Highlighter>>()
const loadedLanguages = new Map<LanguageId, Highlighter>()
function loadLanguage(language: LanguageId): Promise<Highlighter> {
  let pending = languagePromises.get(language)
  if (!pending) {
    pending = Promise.all([loadHighlighter(), LANGUAGE_LOADERS[language]()]).then(async ([highlighter, grammar]) => {
      await highlighter.loadLanguage(...grammar.default)
      grammarEpoch += 1
      loadedLanguages.set(language, highlighter)
      return highlighter
    }).catch(error => {
      languagePromises.delete(language)
      throw error
    })
    languagePromises.set(language, pending)
  }
  return pending
}

type CodeLine = HighlightedLines[number]
type GrammarState = ReturnType<Highlighter['codeToTokens']>['grammarState']
type TokenizedCode = {
  highlighter: Highlighter
  lang: LanguageId
  code: string
  lines: HighlightedLines
  completeEnd: number
  grammarState: GrammarState
  grammarEpoch: number
}

function tokenize(highlighter: Highlighter, code: string, lang: LanguageId, previous: TokenizedCode | null): TokenizedCode {
  const append = previous?.highlighter === highlighter && previous.lang === lang
    && previous.grammarEpoch === grammarEpoch && code.startsWith(previous.code)
  let grammarState = append ? previous.grammarState : undefined
  const start = append ? previous.completeEnd : 0
  const completeEnd = code.lastIndexOf('\n') + 1
  const lines = append ? previous.lines.slice(0, -1) : []
  const tokenizePart = (from: number, to: number) => {
    const result = highlighter.codeToTokens(code.slice(from, to), {
      lang,
      themes: { light: 'github-light', dark: 'github-dark' },
      defaultColor: false,
      grammarState,
    })
    if (from > 0) for (const line of result.tokens) {
      for (const token of line) token.offset += from
    }
    return result
  }
  if (completeEnd > start) {
    const result = tokenizePart(start, completeEnd)
    result.tokens.pop()
    for (const line of result.tokens) lines.push(line)
    grammarState = result.grammarState
  }
  lines.push(tokenizePart(completeEnd, code.length).tokens[0])
  return { highlighter, lang, code, lines, completeEnd, grammarState, grammarEpoch }
}

export function useCodeTokens(code: string, language: string) {
  const lang = languageIdFor(language)
  const [loaded, setLoaded] = useState<{ highlighter: Highlighter; language: LanguageId } | null>(() => {
    if (lang === 'text') return null
    const cached = loadedLanguages.get(lang)
    return cached ? { highlighter: cached, language: lang } : null
  })
  const previous = useRef<TokenizedCode | null>(null)
  useEffect(() => {
    if (lang === 'text') return
    const cached = loadedLanguages.get(lang)
    if (cached) {
      setLoaded(current => (current?.highlighter === cached && current.language === lang ? current : { highlighter: cached, language: lang }))
      return
    }
    let current = true
    void loadLanguage(lang).then(
      highlighter => { if (current) setLoaded({ highlighter, language: lang }) },
      () => {},
    )
    return () => { current = false }
  }, [lang])
  const tokenized = useMemo(() => {
    if (loaded === null || loaded.language !== lang) return null
    try { return tokenize(loaded.highlighter, code, lang, previous.current) }
    catch {
      if (previous.current === null) return null
      try { return tokenize(loaded.highlighter, code, lang, null) }
      catch { return null }
    }
  }, [loaded, code, lang])
  useLayoutEffect(() => { previous.current = tokenized }, [tokenized])
  return tokenized?.lines ?? null
}

export function CodeTokens({ tokens }: { tokens: CodeLine }) {
  return tokens.map((token, column) => createElement('span', {
    key: column,
    className: 'code-token',
    style: {
      ...token.htmlStyle,
      fontStyle: (token.fontStyle ?? 0) & 1 ? 'italic' : undefined,
      fontWeight: (token.fontStyle ?? 0) & 2 ? 'bold' : undefined,
    } as CSSProperties,
  }, token.content))
}
