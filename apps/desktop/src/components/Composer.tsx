import { memo, useEffect, useLayoutEffect, useRef, useState } from 'react'
import { ArrowUp, LoaderCircle, Plus } from 'lucide-react'
import { actionOrigin, appStore, useAppStore, pendingKey, type AppState } from '../appStore'
import { hasDraftContent } from '../drafts'
import { ModelPicker } from './ModelPicker'
import { ContextCapsules } from './ContextCapsules'
import { motion, useReducedMotion } from 'motion/react'
import { inputTrigger, useSkillCandidates } from '../inputCandidates'
import { isPlainEnter } from '../interactions'
import { smooth } from '../motion'
import { DraftImages, FileChips, useAttachmentInput } from './Images'
import { DraftAnnotationsTray } from './Annotations'
import { selectedSessionPhase } from '../sessionState'

export const Composer = memo(ComposerView)

const composerFields = ['drafts', 'pendingActions', 'bootstrap', 'bootstrapLoad', 'selectedSessionId', 'selectedWorkspaceRoot', 'session', 'liveSessions', 'sessionLoad', 'lastModelSelection', 'disabledModules'] as const
type ComposerState = Pick<AppState, typeof composerFields[number]>

function sameComposerState(a: ComposerState, b: ComposerState): boolean {
  return a.drafts === b.drafts
    && a.pendingActions === b.pendingActions
    && a.bootstrap === b.bootstrap
    && a.bootstrapLoad === b.bootstrapLoad
    && a.selectedSessionId === b.selectedSessionId
    && a.selectedWorkspaceRoot === b.selectedWorkspaceRoot
    && a.sessionLoad === b.sessionLoad
    && a.lastModelSelection === b.lastModelSelection
    && a.disabledModules === b.disabledModules
    && (a.session === null) === (b.session === null)
    && a.session?.runtime.phase === b.session?.runtime.phase
    && a.session?.runtime.pendingQuestion === b.session?.runtime.pendingQuestion
    && a.session?.runtime.selection === b.session?.runtime.selection
    && a.session?.context === b.session?.context
    && selectedSessionPhase(a) === selectedSessionPhase(b)
}

function ComposerView() {
  const reducedMotion = useReducedMotion()
  const state = useAppStore(composerFields, sameComposerState)
  const { text: draft, images: imageDraft, files: fileDraft, annotations: annotationDraft } = appStore.inputDraft()
  const sessionId = state.selectedSessionId
  const draftKey = appStore.draftKey()
  const pendingQuestion = state.session?.runtime.pendingQuestion
  const inputDisabled = draftKey === null || state.drafts === null
  const attachmentInput = useAttachmentInput(images => { if (draftKey !== null) appStore.setImages(draftKey, images, true) },
    paths => { if (draftKey !== null) appStore.setFiles(draftKey, paths, true) }, inputDisabled || !!pendingQuestion)
  const phase = selectedSessionPhase(state)
  const busy = phase === 'running' || phase === 'compacting' || phase === 'stopping'
  const [caret, setCaret] = useState(draft.length)
  const skillsModule = state.session?.context?.find(module => module.id === 'skills')
  const skillsEnabled = sessionId === null ? !state.disabledModules.includes('skills') : (skillsModule?.enabled ?? true)
  const trigger = pendingQuestion || !skillsEnabled ? null : inputTrigger(draft, caret)
  const skills = useSkillCandidates(trigger !== null, state)
  const suggestions = trigger !== null && skills.status === 'ready'
    ? skills.result.skills.filter(skill => skill.name.startsWith(trigger.query))
    : []
  const [suggestionIndex, setSuggestionIndex] = useState(0)
  const [suggestionsOpen, setSuggestionsOpen] = useState(true)
  const textarea = useRef<HTMLTextAreaElement>(null)
  const candidateAnchor = useRef<HTMLDivElement>(null)
  const candidateList = useRef<HTMLDivElement>(null)
  const candidateRetry = useRef<HTMLButtonElement>(null)
  const sessionOrigin = actionOrigin.session(sessionId)
  useEffect(() => {
    setCaret(textarea.current?.selectionStart ?? draft.length)
  }, [draft, state.selectedSessionId, state.selectedWorkspaceRoot])
  useEffect(() => setSuggestionIndex((index) => Math.min(index, Math.max(0, suggestions.length - 1))), [suggestions.length])
  const { canSubmit, blockedReason } = appStore.submissionState()

  const insertCandidate = (candidate: typeof suggestions[number]) => {
    if (trigger === null) return
    const insertion = `/${candidate.name} `
    const position = trigger.start + insertion.length
    appStore.setDraft(draft.slice(0, trigger.start) + insertion + draft.slice(trigger.end))
    setCaret(position)
    requestAnimationFrame(() => { textarea.current?.focus(); textarea.current?.setSelectionRange(position, position) })
    setSuggestionsOpen(false)
  }

  const chooseSuggestion = (index: number) => {
    const suggestion = suggestions[index]
    if (suggestion !== undefined) insertCandidate(suggestion)
  }

  const showCandidateSurface = suggestionsOpen && trigger !== null

  useLayoutEffect(() => {
    const anchor = candidateAnchor.current
    const list = candidateList.current
    if (!showCandidateSurface || !anchor || !list) return
    const measure = () => {
      const available = anchor.getBoundingClientRect().top - 52
      list.style.maxHeight = `${Math.max(0, Math.min(240, available))}px`
    }
    measure()
    const observer = new ResizeObserver(measure)
    observer.observe(anchor.parentElement!)
    window.addEventListener('resize', measure)
    return () => { observer.disconnect(); window.removeEventListener('resize', measure) }
  }, [showCandidateSurface])

  useLayoutEffect(() => {
    candidateList.current?.querySelector('[aria-selected="true"]')?.scrollIntoView({ block: 'nearest' })
  }, [suggestionIndex, suggestions.length, showCandidateSurface])

  const region = useRef<HTMLElement>(null)
  useEffect(() => {
    const node = region.current!
    const main = node.closest<HTMLElement>('.app-main')!
    const observer = new ResizeObserver(() => main.style.setProperty('--composer-height', `${node.offsetHeight}px`))
    observer.observe(node)
    return () => { observer.disconnect(); main.style.removeProperty('--composer-height') }
  }, [])
  const showsStop = busy && (pendingQuestion || !hasDraftContent({ text: draft, images: imageDraft, files: fileDraft, annotations: annotationDraft }))
  const stopping = phase === 'stopping' || state.pendingActions.has(pendingKey('session.abort', sessionOrigin))
  const compacting = phase === 'compacting'
  const actionEnabled = showsStop ? !stopping : canSubmit
  const actionLabel = showsStop ? phase === 'stopping' ? '正在停止当前回合' : '停止当前回合' : blockedReason ?? '发送消息'
  const sendMode = !showsStop && actionEnabled ? 'send' : compacting || stopping ? 'busy' : showsStop && actionEnabled ? 'stop' : 'idle'
  const sendButton = (
    <button
      type="button"
      className={`send-button is-${sendMode}`}
      aria-label={actionLabel}
      aria-disabled={!actionEnabled}
      title={actionLabel}
      onClick={() => { if (actionEnabled) { if (showsStop) void appStore.stopActive(); else void appStore.submitDraft() } }}
    >
      <span className="send-button-core" aria-hidden="true">
        {sendMode === 'busy'
          ? <LoaderCircle size={15} strokeWidth={2} className="spinner" />
          : sendMode === 'stop'
            ? <svg width="10" height="10" viewBox="0 0 10 10" aria-hidden="true"><rect width="10" height="10" rx="2.5" fill="currentColor" /></svg>
            : <ArrowUp size={16} strokeWidth={2.2} />}
      </span>
    </button>
  )
  return (
    <motion.section ref={region} className="composer-region" aria-label="任务输入区"
      layout={reducedMotion ? false : 'position'}
      transition={{ layout: reducedMotion ? { duration: 0 } : smooth }}>
      {sessionId === null && <ContextCapsules />}
      <div ref={candidateAnchor} className="composer-candidate-anchor">
        <div className={`picker-disclosure${showCandidateSurface ? ' is-open' : ''}`} inert={!showCandidateSurface} aria-hidden={!showCandidateSurface}><div>
          <div ref={candidateList} className="composer-candidates" onKeyDown={event => {
            if (event.key === 'Escape') {
              event.preventDefault()
              setSuggestionsOpen(false)
              textarea.current?.focus()
            }
          }}>
            <div id="composer-suggestions" role="listbox" aria-label="输入建议" aria-busy={skills.status === 'loading'}>
            {suggestions.map((candidate, index) => (
              <button
                type="button"
                role="option"
                aria-selected={suggestionIndex === index}
                id={`composer-suggestion-${index}`}
                key={candidate.name}
                onPointerMove={() => setSuggestionIndex(index)}
                onMouseDown={event => event.preventDefault()}
                onClick={() => insertCandidate(candidate)}
              >
                <strong><span className="candidate-slash">/</span>{candidate.name}</strong><span>{candidate.description}</span>
              </button>
            ))}
            </div>
            {skills.status === 'loading' && <p role="status">正在读取 Skills…</p>}
            {skills.status === 'ready' && suggestions.length === 0 && <p>{skills.result.skills.length === 0 ? '没有可用的 Skills' : '没有匹配的 Skills'}</p>}
            {skills.status === 'ready' && skills.result.diagnostics.map(message => <p role="alert" key={message}>{message}</p>)}
            {skills.status === 'error' && (
              <div role="alert">
                <strong>{skills.message}</strong>
                <button ref={candidateRetry} type="button" className="secondary-button" onClick={() => {
                  skills.retry()
                  textarea.current?.focus()
                }}>重试读取 Skills</button>
              </div>
            )}
          </div>
        </div></div>
      </div>
      <div ref={attachmentInput.card} onPaste={attachmentInput.onPaste} className="composer-card">
        <DraftAnnotationsTray
          annotations={annotationDraft}
          remove={id => appStore.removeAnnotation(id)}
          clear={() => appStore.clearAnnotations()}
        />
        <DraftImages images={imageDraft} remove={index => { if (draftKey !== null) appStore.setImages(draftKey, imageDraft.filter((_, at) => at !== index)) }} />
        <FileChips files={fileDraft} remove={index => { if (draftKey !== null) appStore.setFiles(draftKey, fileDraft.filter((_, at) => at !== index)) }} />
        <textarea
          ref={textarea}
          disabled={inputDisabled}
          value={draft}
          onSelect={event => { setCaret(event.currentTarget.selectionStart) }}
          onChange={(event) => {
            const value = event.target.value
            appStore.setDraft(value)
            setCaret(event.target.selectionStart)
            setSuggestionsOpen(true)
            setSuggestionIndex(0)
          }}
          onKeyDown={(event) => {
            if (event.nativeEvent.isComposing) return
            if (showCandidateSurface && suggestions.length > 0 && (event.key === 'ArrowDown' || event.key === 'ArrowUp')) {
              event.preventDefault()
              const direction = event.key === 'ArrowDown' ? 1 : -1
              setSuggestionIndex((index) => (index + direction + suggestions.length) % suggestions.length)
              return
            }
            if (showCandidateSurface && skills.status === 'error' && event.key === 'Tab' && !event.shiftKey) {
              event.preventDefault()
              candidateRetry.current?.focus()
              return
            }
            if (showCandidateSurface && suggestions.length > 0 && event.key === 'Tab') {
              event.preventDefault()
              chooseSuggestion(suggestionIndex)
              return
            }
            if (showCandidateSurface && event.key === 'Escape') {
              event.preventDefault()
              setSuggestionsOpen(false)
              return
            }
            if (isPlainEnter(event)) {
              event.preventDefault()
              if (event.repeat) return
              if (showCandidateSurface && suggestions.length > 0) chooseSuggestion(suggestionIndex)
              else {
                void appStore.submitDraft()
              }
            }
          }}
          rows={1}
          aria-label="任务说明"
          aria-controls={showCandidateSurface ? 'composer-suggestions' : undefined}
          aria-activedescendant={showCandidateSurface && suggestions.length > 0 ? `composer-suggestion-${suggestionIndex}` : undefined}
        />
        <div className="composer-toolbar">
          <div className="composer-context">
            <button type="button" className="attach-button" aria-label="添加附件" title="添加附件" disabled={attachmentInput.disabled} onClick={attachmentInput.open}>
              <Plus size={16} strokeWidth={1.8} aria-hidden="true" />
            </button>
          </div>
          <div className="composer-actions"><ModelPicker state={state} />{sendButton}</div>
        </div>
      </div>
    </motion.section>
  )
}
