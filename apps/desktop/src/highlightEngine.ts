export const LANGUAGE_LOADERS = {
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

export type LanguageId = keyof typeof LANGUAGE_LOADERS
export type Highlighter = Awaited<ReturnType<typeof import('@shikijs/core')['createHighlighterCore']>>

export interface HighlightToken {
  content: string
  htmlStyle?: Record<string, string>
  fontStyle?: number
  cachedStyle?: Record<string, string | number | undefined>
}

export type HighlightLine = readonly HighlightToken[]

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

export function languageIdFor(language: string): LanguageId | 'text' {
  const name = language.trim().split(/\s+/)[0].toLowerCase()
  if (Object.hasOwn(LANGUAGE_LOADERS, name)) return name as LanguageId
  return Object.hasOwn(LANGUAGE_ALIASES, name) ? LANGUAGE_ALIASES[name] : 'text'
}

let highlighterPromise: Promise<Highlighter> | null = null
const languagePromises = new Map<LanguageId, Promise<Highlighter>>()
export const loadedLanguages = new Map<LanguageId, Highlighter>()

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

export function tokenizeFull(highlighter: Highlighter, code: string, lang: LanguageId): HighlightLine[] {
  const result = highlighter.codeToTokens(code, {
    lang,
    themes: { light: 'github-light', dark: 'github-dark' },
    defaultColor: false,
  })
  return result.tokens.map(line => line.map(token => ({
    content: token.content,
    htmlStyle: token.htmlStyle,
    fontStyle: token.fontStyle,
  })))
}

export type PackedPalette = Array<Record<string, string | number | undefined>>
export type PackedToken = [string, number]
export type PackedHighlight = { p: PackedPalette; l: PackedToken[][] }

export function packTokens(lines: HighlightLine[]): PackedHighlight {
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

export function unpackTokens(packed: PackedHighlight): HighlightLine[] {
  const styles = packed.p
  return packed.l.map(line => line.map(([content, idx]) => ({
    content,
    cachedStyle: styles[idx],
  })))
}
