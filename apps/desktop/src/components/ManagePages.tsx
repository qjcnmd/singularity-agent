import { useEffect, useLayoutEffect, useRef, useState, type ReactNode } from 'react'
import { appStore, useAppStore } from '../appStore'
import type { SkillMetadata, TextDocument } from '../protocol'
import { workspaceName } from '../copy'
import { invalidateSkillCandidates } from '../inputCandidates'
import { useTimedFlag } from '../interactions'
import { errorMessage } from '../rpcClient'
import { workspaceKey } from '../workspace'
import { CodeView, MarkdownDocumentView } from './DocumentView'
import { ArrowLeft, CircleCheck, ChevronRight, RefreshCw, Search } from 'lucide-react'

export function PageFrame({ title, actions, children }: { title?: string; actions?: ReactNode; children: ReactNode }) {
  return <div className="manage-page">
    {title && <header className="manage-header">
      <div className="manage-heading">
        <h3>{title}</h3>
      </div>
      {actions && <div className="manage-actions">{actions}</div>}
    </header>}
    {children}
  </div>
}

export function InstructionsPage() {
  const state = useAppStore(['bootstrap'])
  const [target, setTarget] = useState<string | null>(null)
  const [documents, setDocuments] = useState<Record<string, TextDocument>>({})
  const [drafts, setDrafts] = useState<Record<string, string>>({})
  const [loading, setLoading] = useState(true)
  const [saving, setSaving] = useState(false)
  const [showSaved, setShowSaved] = useTimedFlag(2400)
  const [error, setError] = useState<string | null>(null)
  const [reload, setReload] = useState(0)
  const workspaces = state.bootstrap?.workspaces
  const targetExists = target === null
    || workspaces === undefined
    || workspaces.some(workspace => workspaceKey(workspace.root) === target)
  const effectiveTarget = targetExists ? target : null
  useEffect(() => {
    if (!targetExists) setTarget(null)
  }, [targetExists])
  const tabListRef = useRef<HTMLElement>(null)
  const saveEpochRef = useRef(0)
  const targets: ReadonlyArray<string | null> = [null, ...(workspaces?.map(workspace => workspaceKey(workspace.root)) ?? [])]
  const key = effectiveTarget ?? 'global'
  const saved = documents[key]
  const text = drafts[key] ?? saved?.content ?? ''
  const dirty = saved !== undefined && text !== saved.content
  useEffect(() => {
    saveEpochRef.current += 1
    setSaving(false)
    setShowSaved(false)
    return () => { saveEpochRef.current += 1 }
  }, [effectiveTarget, setShowSaved])
  useEffect(() => {
    let active = true
    setLoading(true)
    setError(null)
    void appStore.transport.rpc('instructions.read', { workspaceRoot: effectiveTarget }).then(document => {
      if (active) setDocuments(current => ({ ...current, [key]: document }))
    }).catch(error => { if (active) setError(errorMessage(error)) })
      .finally(() => { if (active) setLoading(false) })
    return () => { active = false }
  }, [effectiveTarget, key, reload])
  async function save() {
    const epoch = ++saveEpochRef.current
    const saveTarget = effectiveTarget
    const saveKey = key
    setSaving(true)
    setShowSaved(false)
    setError(null)
    try {
      const document = await appStore.transport.rpc('instructions.save', { workspaceRoot: saveTarget, content: text })
      if (epoch !== saveEpochRef.current) return
      setDocuments(current => ({ ...current, [saveKey]: document }))
      setDrafts(current => { const next = { ...current }; delete next[saveKey]; return next })
      setShowSaved(true)
    } catch (error) {
      if (epoch === saveEpochRef.current) setError(errorMessage(error))
    } finally {
      if (epoch === saveEpochRef.current) setSaving(false)
    }
  }
  return <PageFrame title="自定义指令">
    <div className="instructions-layout">
      <nav
        ref={tabListRef}
        className="instruction-targets"
        aria-label="指令范围"
        role="tablist"
        onKeyDown={event => {
          if (saving || targets.length === 0) return
          const current = targets.indexOf(effectiveTarget)
          let next = -1
          if (event.key === 'ArrowRight') next = (current + 1) % targets.length
          else if (event.key === 'ArrowLeft') next = (current - 1 + targets.length) % targets.length
          else if (event.key === 'Home') next = 0
          else if (event.key === 'End') next = targets.length - 1
          if (next < 0) return
          const nextTarget = targets[next]
          if (nextTarget === undefined) return
          event.preventDefault()
          setTarget(nextTarget)
          tabListRef.current?.querySelectorAll<HTMLButtonElement>('[role="tab"]')[next]?.focus({ preventScroll: true })
        }}
      >
        <button type="button" role="tab" tabIndex={effectiveTarget === null ? 0 : -1} disabled={saving} aria-selected={effectiveTarget === null} onClick={() => setTarget(null)}>全局</button>
        {state.bootstrap?.workspaces.map(workspace => {
          const root = workspaceKey(workspace.root)
          return <button key={root} type="button" role="tab" tabIndex={effectiveTarget === root ? 0 : -1} disabled={saving} aria-selected={effectiveTarget === root} onClick={() => setTarget(root)}>
            {workspaceName(workspace)}
          </button>
        })}
      </nav>
      <section key={key} className="instruction-editor" aria-busy={loading || saving}>
        <div className="editor-card-bar">
          <span className="editor-path">{saved?.path ?? (loading ? '读取中…' : '—')}</span>
        </div>
        {error && <div className="form-error" role="alert">{error}{!saved && <button type="button" className="quiet-button" onClick={() => setReload(value => value + 1)}>重新读取</button>}</div>}
        <textarea aria-label="自定义指令内容" className="input" value={text} spellCheck={false} disabled={loading || saving || !saved}
          onChange={event => setDrafts(current => ({ ...current, [key]: event.target.value }))} />
        <footer>
          <span className={`editor-status${showSaved ? ' is-saved' : ''}`} role={showSaved ? 'status' : undefined}>
            {showSaved ? <><CircleCheck size={14} aria-hidden="true" /><span>保存成功</span></> : loading ? '读取中…' : dirty ? '有未保存修改' : ''}
          </span>
          <button type="button" className="primary-button small" disabled={!dirty || saving || loading} onClick={() => void save()}>{saving ? '保存中…' : '保存'}</button>
        </footer>
      </section>
    </div>
  </PageFrame>
}

export function SkillsPage() {
  const state = useAppStore(['bootstrap', 'selectedWorkspaceRoot'])
  const firstWorkspace = state.bootstrap?.workspaces[0]
  const root = state.selectedWorkspaceRoot ?? (firstWorkspace ? workspaceKey(firstWorkspace.root) : null)
  return <SkillsList key={root ?? 'none'} root={root} />
}

function SkillsList({ root }: { root: string | null }) {
  const [skills, setSkills] = useState<SkillMetadata[] | null>(root === null ? [] : null)
  const [diagnostics, setDiagnostics] = useState<string[]>([])
  const [query, setQuery] = useState('')
  const [selected, setSelected] = useState<SkillMetadata | null>(null)
  const [loading, setLoading] = useState(root !== null)
  const [error, setError] = useState<string | null>(null)
  const [reload, setReload] = useState<{ seq: number; refresh: boolean }>({ seq: 0, refresh: false })
  const listRef = useRef<HTMLDivElement>(null)
  const lastOpenedPathRef = useRef<string | null>(null)
  const wasViewingDetailRef = useRef(false)
  useLayoutEffect(() => {
    if (selected !== null) {
      wasViewingDetailRef.current = true
      return
    }
    if (!wasViewingDetailRef.current) return
    wasViewingDetailRef.current = false
    const path = lastOpenedPathRef.current
    const target = path
      ? listRef.current?.querySelector<HTMLButtonElement>(`[data-skill-path="${CSS.escape(path)}"]`)
      : null
    const fallback = listRef.current?.querySelector<HTMLButtonElement>('.skill-card')
    ;(target ?? fallback)?.focus({ preventScroll: true })
  }, [selected])
  const refresh = () => {
    if (loading || root === null) return
    invalidateSkillCandidates(root)
    setLoading(true)
    setReload(value => ({ seq: value.seq + 1, refresh: true }))
  }
  useEffect(() => {
    let active = true
    setError(null)
    setLoading(root !== null)
    if (root !== null) void appStore.transport.rpc('skills.list', reload.refresh ? { workspaceRoot: root, refresh: true } : { workspaceRoot: root }).then(catalog => {
      if (active) {
        setSkills(catalog.skills)
        setDiagnostics(catalog.diagnostics)
      }
    }).catch(error => { if (active) setError(errorMessage(error)) })
      .finally(() => { if (active) setLoading(false) })
    return () => { active = false }
  }, [root, reload])
  if (root !== null && selected !== null) {
    return <SkillDetail key={selected.path} skill={selected} workspaceRoot={root} onBack={() => setSelected(null)} />
  }
  const trimmed = query.trim().toLowerCase()
  const filtered = skills?.filter(skill => !trimmed || skill.name.toLowerCase().includes(trimmed) || skill.description.toLowerCase().includes(trimmed)) ?? null
  return <PageFrame title="Skills" actions={
    <button type="button" className="skills-refresh" aria-label="刷新 Skills 列表" title="刷新 Skills 列表" aria-busy={loading} aria-disabled={loading || root === null} onClick={refresh}>
      <RefreshCw size={15} aria-hidden="true" />
    </button>
  }>
    {skills !== null && skills.length > 0 && (
      <label className="skills-search">
        <Search size={14} aria-hidden="true" />
        <input type="search" aria-label="搜索 Skills" placeholder={`搜索 ${skills.length} 个技能…`} value={query} onChange={event => setQuery(event.target.value)} />
      </label>
    )}
    {loading && skills === null && <p role="status">读取中…</p>}
    {error && <div className="form-error" role="alert">{error}</div>}
    {!loading && !error && diagnostics.length > 0 && (
      <div className="skills-diagnostics" role="alert">
        <strong>部分技能未能加载（{diagnostics.length}）</strong>
        <ul>{diagnostics.map(item => <li key={item}>{item}</li>)}</ul>
      </div>
    )}
    {!loading && !error && skills?.length === 0 && <p className="detail-empty">没有可用的 Skills</p>}
    {!loading && !error && filtered !== null && skills !== null && skills.length > 0 && filtered.length === 0 && <p className="detail-empty">没有匹配的 Skills</p>}
    {root && filtered && filtered.length > 0 && (
      <div ref={listRef} className="skill-list">{filtered.map(skill => <SkillCard key={`${root}:${skill.name}`} skill={skill} onOpen={() => { lastOpenedPathRef.current = skill.path; setSelected(skill) }} />)}</div>
    )}
  </PageFrame>
}

function SkillDetail({ skill, workspaceRoot, onBack }: { skill: SkillMetadata; workspaceRoot: string; onBack: () => void }) {
  const [document, setDocument] = useState<TextDocument | null>(null)
  const [loading, setLoading] = useState(true)
  const [error, setError] = useState<string | null>(null)
  const [showSource, setShowSource] = useState(false)
  const [attempt, setAttempt] = useState(0)
  const backButtonRef = useRef<HTMLButtonElement>(null)
  useLayoutEffect(() => {
    backButtonRef.current?.focus({ preventScroll: true })
  }, [])
  useEffect(() => {
    let active = true
    setLoading(true)
    setError(null)
    void appStore.transport.rpc('file.read', { cwd: workspaceRoot, path: skill.path }).then(
      loaded => { if (active) setDocument(loaded) },
      reason => { if (active) setError(errorMessage(reason)) },
    ).finally(() => { if (active) setLoading(false) })
    return () => { active = false }
  }, [workspaceRoot, skill.path, attempt])

  return (
    <div className="manage-page skill-detail">
      <div className="skill-detail-nav">
        <button ref={backButtonRef} type="button" className="quiet-button skill-detail-back" onClick={onBack}>
          <ArrowLeft size={14} strokeWidth={1.75} aria-hidden="true" />
          <span>返回 Skills</span>
        </button>
        {document && (
          <button type="button" className="quiet-button" onClick={() => setShowSource(value => !value)}>
            {showSource ? '预览' : '源码'}
          </button>
        )}
      </div>
      <header className="skill-detail-header">
        <h3>{skill.name}</h3>
        <span className="editor-path">{document?.path ?? skill.path}</span>
      </header>
      <div className="skill-detail-body">
        {loading && !document && <p className="detail-empty" role="status">读取中…</p>}
        {error && (
          <div className="form-error" role="alert">
            {error}{' '}
            <button type="button" className="quiet-button" onClick={() => setAttempt(value => value + 1)}>重试</button>
          </div>
        )}
        {document && (showSource
          ? <CodeView code={document.content} language="markdown" />
          : <MarkdownDocumentView path={document.path} content={document.content} hideFrontmatter />)}
      </div>
    </div>
  )
}

function skillScopeLabel(skill: SkillMetadata): string | null {
  if (!skill.userInvocable && skill.disableModelInvocation) return '不可调用'
  if (!skill.userInvocable) return '仅模型'
  if (skill.disableModelInvocation) return '仅手动'
  return null
}

function SkillCard({ skill, onOpen }: { skill: SkillMetadata; onOpen: () => void }) {
  const scope = skillScopeLabel(skill)
  return <button type="button" className="skill-card" data-skill-path={skill.path} onClick={onOpen}>
    <span className="skill-card-main">
      <span className="skill-card-head">
        <strong>{skill.name}</strong>
        {scope && <span className="skill-scope-tag">{scope}</span>}
      </span>
      <span className="skill-description">{skill.description}</span>
    </span>
    <ChevronRight size={14} className="skill-row-chev" aria-hidden="true" />
  </button>
}
