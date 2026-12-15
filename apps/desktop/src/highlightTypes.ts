const LANGUAGE_IDS = [
  'javascript',
  'jsx',
  'typescript',
  'tsx',
  'rust',
  'python',
  'json',
  'yaml',
  'toml',
  'markdown',
  'css',
  'html',
  'bash',
  'powershell',
  'go',
  'sql',
  'c',
  'cpp',
  'java',
  'diff',
] as const

export type LanguageId = (typeof LANGUAGE_IDS)[number]

interface HighlightToken {
  content: string
  cachedStyle?: Record<string, string | number | undefined>
}

export type HighlightLine = readonly HighlightToken[]

export type PackedPalette = Array<Record<string, string | number | undefined>>
export type PackedToken = [string, number]
export type PackedHighlight = { p: PackedPalette; l: PackedToken[][] }

export type WorkerRequest =
  | { type: 'warm'; lang: LanguageId }
  | { type: 'release'; streamId: number }
  | {
    type: 'tokenize'
    id: number
    lang: LanguageId
    streamId: number
    expectedCommittedEnd: number
    delta: string
  }

export type WorkerResponse =
  | { type: 'done'; id: number; replaceFromLine: number; committedEnd: number; json: string }
  | { type: 'miss'; id: number }
  | { type: 'error'; id: number }

const LANGUAGE_ID_SET: ReadonlySet<string> = new Set(LANGUAGE_IDS)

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
  const name = (language.trim().split(/\s+/)[0] ?? '').toLowerCase()
  if (LANGUAGE_ID_SET.has(name)) return name as LanguageId
  return Object.hasOwn(LANGUAGE_ALIASES, name) ? (LANGUAGE_ALIASES[name] ?? 'text') : 'text'
}

export function unpackTokens(packed: PackedHighlight): HighlightLine[] {
  const styles = packed.p
  return packed.l.map(line => line.map(([content, idx]) => ({
    content,
    cachedStyle: styles[idx],
  })))
}
