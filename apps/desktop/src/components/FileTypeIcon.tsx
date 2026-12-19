import { FileText } from 'lucide-react'
import type { ChangedFileStatus } from '../protocol'
import { pathExtension } from '../workspace'

export function FileTypeIcon({ path, status = 'modified' }: { path: string; status?: ChangedFileStatus }) {
  const ext = pathExtension(path).toLowerCase()
  const deleted = status === 'deleted'
  if (ext === 'tsx' || ext === 'jsx') {
    return (
      <span className={`changes-file-icon${deleted ? ' is-deleted' : ' is-react'}`} aria-hidden="true">
        <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7">
          <circle cx="12" cy="12" r="2.1" fill="currentColor" stroke="none" />
          <ellipse cx="12" cy="12" rx="9.5" ry="3.8" />
          <ellipse cx="12" cy="12" rx="9.5" ry="3.8" transform="rotate(60 12 12)" />
          <ellipse cx="12" cy="12" rx="9.5" ry="3.8" transform="rotate(120 12 12)" />
        </svg>
      </span>
    )
  }
  if (ext === 'ts' || ext === 'mts' || ext === 'cts') {
    return (
      <span className={`changes-file-icon changes-file-badge${deleted ? ' is-deleted' : ' is-ts'}`} aria-hidden="true">
        TS
      </span>
    )
  }
  if (ext === 'js' || ext === 'mjs' || ext === 'cjs') {
    return (
      <span className={`changes-file-icon changes-file-badge${deleted ? ' is-deleted' : ' is-js'}`} aria-hidden="true">
        JS
      </span>
    )
  }
  if (ext === 'css' || ext === 'scss') {
    return (
      <span className={`changes-file-icon${deleted ? ' is-deleted' : ' is-css'}`} aria-hidden="true">
        <svg width="13" height="13" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round">
          <path d="M5.5 2.5L4 13.5M11.5 2.5L10 13.5M2.5 6h11M2 10h11" />
        </svg>
      </span>
    )
  }
  if (ext === 'rs') {
    return (
      <span className={`changes-file-icon changes-file-badge${deleted ? ' is-deleted' : ' is-rs'}`} aria-hidden="true">
        RS
      </span>
    )
  }
  if (ext === 'json' || ext === 'toml' || ext === 'yaml' || ext === 'yml') {
    return (
      <span className={`changes-file-icon changes-file-badge${deleted ? ' is-deleted' : ' is-json'}`} aria-hidden="true">
        {'{}'}
      </span>
    )
  }
  return (
    <span className={`changes-file-icon${deleted ? ' is-deleted' : ' is-default'}`} aria-hidden="true">
      <FileText size={13} strokeWidth={1.65} />
    </span>
  )
}
