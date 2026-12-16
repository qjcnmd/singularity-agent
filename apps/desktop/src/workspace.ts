export function normalizePath(path: string): string {
  return path.replaceAll('\\', '/')
}

export function workspaceKey(root: string): string {
  return normalizePath(root).toLowerCase()
}

export function workspaceRelativePath(path: string, cwd: string): string | null {
  const root = normalizePath(cwd).replace(/\/+$/, '')
  let normalized = normalizePath(path).trim()
  while (normalized.startsWith('./')) normalized = normalized.slice(2)
  if (normalized === '' || normalized === '~' || normalized.startsWith('~/')) return null
  const isAbsolute = /^[a-z]:\//i.test(normalized) || normalized.startsWith('/')
  if (isAbsolute) {
    if (!normalized.toLowerCase().startsWith(`${root.toLowerCase()}/`)) return null
    normalized = normalized.slice(root.length + 1)
  }
  if (normalized === '' || normalized === '..' || normalized.startsWith('../') || normalized.includes('/../') || normalized.endsWith('/..')) {
    return null
  }
  return normalized
}

export function pathBaseName(path: string): string {
  const trimmed = normalizePath(path).replace(/\/+$/, '')
  const slash = trimmed.lastIndexOf('/')
  return (slash >= 0 ? trimmed.slice(slash + 1) : trimmed) || path
}

export function splitPathNameDir(path: string): { name: string; dir: string } {
  const normalized = normalizePath(path)
  const slash = normalized.lastIndexOf('/')
  return slash >= 0
    ? { name: normalized.slice(slash + 1), dir: normalized.slice(0, slash) }
    : { name: normalized, dir: '' }
}

export function pathExtension(path: string): string {
  return /\.([\w-]+)$/.exec(path)?.[1]?.toLowerCase() ?? ''
}

export function directoryOf(path: string): string {
  return path.replace(/[\\/][^\\/]*$/, '') || path
}

export function displayPath(path: string, cwd: string, userHome?: string | null): string {
  const normalized = normalizePath(path)
  const root = normalizePath(cwd).replace(/\/+$/, '')
  if (normalized.toLowerCase().startsWith(`${root.toLowerCase()}/`)) return normalized.slice(root.length + 1)
  const home = userHome ? normalizePath(userHome).replace(/\/+$/, '') : undefined
  if (home && normalized.toLowerCase() === home.toLowerCase()) return '~'
  if (home && normalized.toLowerCase().startsWith(`${home.toLowerCase()}/`)) return `~${normalized.slice(home.length)}`
  return path
}

export function resolveFileUrl(path: string, cwd: string, userHome?: string | null): URL | null {
  let target = normalizePath(path.trim())
  if (target === '') return null
  if (target.startsWith('~/') && userHome) {
    target = `${normalizePath(userHome).replace(/\/+$/, '')}/${target.slice(2)}`
  }
  const directory = normalizePath(cwd).replace(/\/+$/, '')
  const encodePath = (value: string) => encodeURI(value).replace(/[?#]/g, encodeURIComponent)
  try {
    const base = new URL(encodePath(directory.startsWith('//') ? `file:${directory}/` : `file:///${directory}/`))
    const targetHref = /^[a-z]:\//i.test(target) ? `file:///${target}`
      : target.startsWith('//') ? `file:${target}` : target
    return new URL(encodePath(targetHref), base)
  } catch {
    return null
  }
}

export type MarkdownLinkTarget =
  | { kind: 'external'; href: string }
  | { kind: 'file'; path: string }
  | { kind: 'none' }

const externalHrefScheme = /^(?:https?|mailto|ircs?|xmpp)$/i
const bareFileWithLine = /^[^\\/:?#]+\.[A-Za-z0-9]{1,10}(?::\d+){1,2}$/

function hasControlChar(value: string): boolean {
  for (let i = 0; i < value.length; i += 1) {
    const code = value.charCodeAt(i)
    if (code < 0x20 || code === 0x7f) return true
  }
  return false
}

function decodePathPart(value: string): string {
  try {
    return decodeURIComponent(value)
  } catch {
    return value
  }
}

function extractLocalFilePath(value: string): string {
  const withoutHashOrQuery = value.split(/[?#]/, 1)[0] ?? ''
  return normalizePath(decodePathPart(withoutHashOrQuery)).replace(/(?::\d+){1,2}$/, '')
}

function fileUrlToPath(url: URL): string | null {
  if (url.hostname && url.hostname.toLowerCase() !== 'localhost') {
    return null
  }
  let pathname = normalizePath(decodePathPart(url.pathname))
  if (pathname.startsWith('//')) return null
  if (/^\/[A-Za-z]:\//.test(pathname)) {
    pathname = pathname.slice(1)
  }
  return pathname
}

function localFileTarget(path: string | null): MarkdownLinkTarget {
  return path && !path.startsWith('//') ? { kind: 'file', path } : { kind: 'none' }
}

export function resolvedFilePath(path: string, cwd: string, userHome?: string | null): string {
  const url = resolveFileUrl(path, cwd, userHome)
  return (url ? fileUrlToPath(url) : null) ?? path
}

export function classifyMarkdownHref(rawHref: string): MarkdownLinkTarget {
  const trimmed = rawHref.trim()
  if (trimmed === '' || trimmed.startsWith('#') || hasControlChar(trimmed)) {
    return { kind: 'none' }
  }
  const slashNormalized = normalizePath(trimmed).replace(/%5c/gi, '/')
  if (slashNormalized.startsWith('//')) {
    return { kind: 'none' }
  }
  if (/^[A-Za-z]:\//.test(slashNormalized)) {
    return localFileTarget(extractLocalFilePath(slashNormalized))
  }
  const withoutHashOrQuery = slashNormalized.split(/[?#]/, 1)[0] ?? ''
  if (bareFileWithLine.test(withoutHashOrQuery)) {
    return localFileTarget(extractLocalFilePath(trimmed))
  }
  const colon = slashNormalized.indexOf(':')
  const firstBoundary = slashNormalized.search(/[/?#]/)
  if (colon !== -1 && (firstBoundary === -1 || colon < firstBoundary)) {
    const scheme = slashNormalized.slice(0, colon)
    if (/^file$/i.test(scheme)) {
      try {
        const rawPath = fileUrlToPath(new URL(slashNormalized))
        return localFileTarget(rawPath ? rawPath.replace(/(?::\d+){1,2}$/, '') : null)
      } catch {
        return { kind: 'none' }
      }
    }
    if (externalHrefScheme.test(scheme)) {
      if (/^https?$/i.test(scheme)) {
        if (!/^https?:\/\//i.test(trimmed)) return { kind: 'none' }
        try {
          const url = new URL(trimmed)
          if (url.hostname.toLowerCase() === 'tauri.localhost') return { kind: 'none' }
        } catch {
          return { kind: 'none' }
        }
      }
      return { kind: 'external', href: trimmed }
    }
    return { kind: 'none' }
  }
  return localFileTarget(extractLocalFilePath(slashNormalized))
}
