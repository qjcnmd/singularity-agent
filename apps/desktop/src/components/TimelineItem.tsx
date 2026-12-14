import { ExpandChevron } from './ExpandChevron'
import { APP_NAME } from '../identity'
import { AttachedImages, FileChips } from './Images'
import { SentAnnotations } from './Annotations'
import { CopyButton } from './CopyButton'
import { Disclosure } from './Disclosure'
import { TurnChangesCard } from './EditDiff'
import { StepText, stepToneClass, ToolCard, toolTracksLiveTasks, useBackgroundTasks } from './ToolCard'
import { lazy, memo, Suspense, useEffect, useLayoutEffect, useRef, useState, type ReactNode } from 'react'
import { Brain, ChevronLeft, ChevronRight, CircleAlert, FilePenLine, FileText, FoldVertical, Globe, HelpCircle, Layers, MessageSquarePlus, Pencil, Terminal } from 'lucide-react'
import { useReducedMotion } from '../motion'

const QuestionPanel = lazy(() => import('./QuestionPanel').then(module => ({ default: module.QuestionPanel })))
import { requestMessageAnnotation } from '../annotations'
import { actionOrigin, appStore, pendingKey, useAppStore } from '../appStore'
import { hasMessageAttachments } from '../drafts'
import { isPlainEnter, useBodyCollapse, useSelectionGuard } from '../interactions'
import { MarkdownBody, useStreamedText } from './MarkdownBody'
import { compactionText, factStatusText } from '../copy'
import { formatClock, compactionResultText, summarizeActivity, type ActivityGroup, type ActivityIconKind, type ActivityRowItem, type TimelineRow } from '../timeline'
import type { BranchInfo, HistoryItem, SkillReference } from '../protocol'

const previewLineCount = 8

type EditableUserMessage = Extract<HistoryItem, { type: 'message' }>

interface Props {
  item: TimelineRow['item']
  itemKey: string
  cwd: string
  userHome?: string | null
  sessionId?: string
  canEdit?: boolean
  editing?: boolean
  animateEnter?: boolean
  onEditStart?: (messageId: string) => void
  onEditCancel?: () => void
  onDisclosureChange: (element: HTMLElement) => void
}

export const TimelineItem = memo(function TimelineItem({ item, itemKey, cwd, userHome, sessionId, canEdit = false, editing = false, animateEnter = true, onEditStart, onEditCancel, onDisclosureChange }: Props) {
  const userLines = item.type === 'message' && item.role === 'user' ? item.text.trimEnd().split('\n') : []
  const hiddenLines = Math.max(0, userLines.length - previewLineCount)
  const canCollapse = hiddenLines > 0
  const [expanded, setExpanded] = useState(false)
  const selectionGuard = useSelectionGuard(onDisclosureChange)
  const reduced = useReducedMotion()
  const [shouldAnimate] = useState(() => animateEnter && !reduced)
  const userArticleRef = useRef<HTMLElement>(null)
  const editButtonRef = useRef<HTMLButtonElement>(null)
  const wasEditingRef = useRef(false)
  const isUserMessage = item.type === 'message' && item.role === 'user'

  useLayoutEffect(() => {
    const isCurrentlyEditing = Boolean(editing && sessionId && isUserMessage && onEditCancel)
    if (wasEditingRef.current && !isCurrentlyEditing) {
      editButtonRef.current?.focus({ preventScroll: true })
    }
    wasEditingRef.current = isCurrentlyEditing
  }, [editing, sessionId, isUserMessage, onEditCancel])

  useLayoutEffect(() => {
    if (!shouldAnimate || !isUserMessage) return
    const node = userArticleRef.current
    if (!node) return
    const bubble = node.querySelector<HTMLElement>('.message-bubble') ?? node
    bubble.style.transformOrigin = 'bottom right'
    const animation = bubble.animate(
      [
        { transform: 'translate3d(0, 22px, 0) scale(0.95)', opacity: 0 },
        { transform: 'translate3d(0, 6px, 0) scale(0.99)', opacity: 1, offset: 0.32 },
        { transform: 'translate3d(0, 0, 0) scale(1)', opacity: 1 },
      ],
      {
        duration: 340,
        easing: 'cubic-bezier(0.2, 0.9, 0.28, 1.02)',
        fill: 'none',
      },
    )
    return () => animation.cancel()
  }, [shouldAnimate, isUserMessage])

  if (item.type === 'activity_group') {
    return <ActivityCard group={item} itemKey={itemKey} cwd={cwd} userHome={userHome} sessionId={sessionId} animateEnter={animateEnter} onDisclosureChange={onDisclosureChange} />
  }
  if (item.type === 'turn_changes') {
    return (
      <TurnChangesCard
        edits={item.edits}
        cwd={cwd}
        itemKey={itemKey}
        onOpenChanges={focusPath => appStore.openChangedFiles(cwd, focusPath)}
        onOpenFile={path => appStore.openFile(path, cwd)}
        onDisclosureChange={onDisclosureChange}
      />
    )
  }
  if (item.type === 'stats') return <TurnEndTime itemKey={itemKey} at={item.at} />
  if (item.type === 'question') {
    return (
      <section className={`timeline-item activity-card question-card${shouldAnimate ? ' is-entering' : ''}`} data-item-id={itemKey} aria-label="询问用户">
        <Suspense fallback={null}>
          <QuestionPanel key={item.request.itemId} request={item.request} />
        </Suspense>
      </section>
    )
  }

  const body = canCollapse && !expanded ? userLines.slice(0, previewLineCount).join('\n') : item.text
  const annotatableId = item.role === 'assistant' && item.status !== 'running' && item.status !== 'failed' ? item.id : undefined
  const editable = Boolean(canEdit && sessionId && item.role === 'user' && onEditStart)
  const isEditing = Boolean(editing && sessionId && item.role === 'user' && onEditCancel)
  const showUserMeta = !isEditing && item.role === 'user' && (Boolean(item.at) || item.text !== '' || editable)
  const hasBubbleContent = item.role === 'assistant'
    || item.text.trim() !== ''
    || (item.images?.length ?? 0) > 0
    || (item.files?.length ?? 0) > 0
    || item.status === 'failed'
  const attachments = <>
    {sessionId && item.images && <AttachedImages sessionId={sessionId} images={item.images} />}
    {item.files && <FileChips files={item.files} />}
  </>
  const isUser = item.role === 'user'
  const articleClass = `timeline-item message-item timeline-${item.role}${isEditing ? ' is-editing' : ''}`
  const articleLabel = `${item.role === 'user' ? '你' : APP_NAME}，${factStatusText[item.status]}`
  const articleBody = (
    <>
      {item.role === 'user' && item.annotations && <SentAnnotations annotations={item.annotations} defaultExpanded={!hasBubbleContent} />}
      {isEditing && sessionId && onEditCancel ? (
        <InlineMessageEditor
          sessionId={sessionId}
          message={item}
          attachments={attachments}
          onCancel={onEditCancel}
        />
      ) : hasBubbleContent && (
        <div className={`message-bubble${item.status === 'failed' ? ' error-bubble' : ''}`}>
        {item.status === 'failed' && <CircleAlert size={15} className="error-icon" aria-hidden="true" />}
        {item.role === 'user' && attachments}
        <div className="timeline-body message-body" data-annotatable-message-id={annotatableId}>{item.role === 'user' ? <div className="user-text"><UserMessageText text={body} skills={item.skills} cwd={cwd} /></div> : <MarkdownBody text={body} streaming={item.status === 'running'} />}</div>
        {item.role === 'assistant' && attachments}
        {canCollapse && (
          <button type="button" className="expand-button" aria-expanded={expanded} {...selectionGuard(() => setExpanded((value) => !value))}>
            {expanded ? '收起' : `展开全文 · 还有 ${hiddenLines} 行`}
          </button>
        )}
        </div>
      )}
      {showUserMeta && (
        <div className="user-meta">
          {item.at && <time className="msg-time" dateTime={item.at}>{formatClock(item.at, true)}</time>}
          {item.text !== '' && <CopyButton text={item.text} label="复制" iconOnly />}
          {editable && sessionId && item.branch && item.branch.total > 1 && (
            <BranchSwitcher branch={item.branch} sessionId={sessionId} />
          )}
          {editable && (
            <button
              ref={editButtonRef}
              type="button"
              className="user-meta-button"
              aria-label="编辑消息"
              title="编辑消息"
              onClick={() => onEditStart!(item.id)}
            >
              <Pencil size={13} strokeWidth={1.8} aria-hidden="true" />
            </button>
          )}
        </div>
      )}
      {item.role === 'assistant' && (annotatableId || item.at) && (
        <div className="assistant-meta">
          <TurnEndTime at={item.at} />
          {annotatableId && (
            <button
              type="button"
              className="user-meta-button"
              aria-label="批注回复"
              title="批注回复"
              onClick={event => requestMessageAnnotation(annotatableId, event.currentTarget)}
            >
              <MessageSquarePlus size={13} strokeWidth={1.8} aria-hidden="true" />
            </button>
          )}
        </div>
      )}
    </>
  )
  return (
    <article
      ref={isUser ? userArticleRef : undefined}
      className={`${articleClass}${shouldAnimate && !isUser ? ' is-entering' : ''}`}
      data-item-id={itemKey}
      aria-label={articleLabel}
    >
      {articleBody}
    </article>
  )
})

function BranchSwitcher({ branch, sessionId }: { branch: BranchInfo; sessionId: string }) {
  const { pendingActions } = useAppStore(['pendingActions'])
  const busy = pendingActions.has(pendingKey('session.switchBranch', actionOrigin.session(sessionId)))
  const previous = branch.siblingEntryIds[branch.index - 2]
  const next = branch.siblingEntryIds[branch.index]
  return (
    <span className="user-branches" role="group" aria-label="消息分支">
      <button type="button" className="user-meta-button" aria-label="上一个分支" disabled={busy || !previous}
        onClick={() => void appStore.switchBranch(sessionId, previous)}>
        <ChevronLeft size={13} aria-hidden="true" />
      </button>
      <span>{branch.index} / {branch.total}</span>
      <button type="button" className="user-meta-button" aria-label="下一个分支" disabled={busy || !next}
        onClick={() => void appStore.switchBranch(sessionId, next)}>
        <ChevronRight size={13} aria-hidden="true" />
      </button>
    </span>
  )
}

function InlineMessageEditor({ sessionId, message, attachments, onCancel }: {
  sessionId: string
  message: EditableUserMessage
  attachments: React.ReactNode
  onCancel: () => void
}) {
  const [draft, setDraft] = useState(message.text)
  const inputRef = useRef<HTMLTextAreaElement>(null)
  const origin = actionOrigin.inline('session.rewind', sessionId)
  const { actionErrors, pendingActions } = useAppStore(['actionErrors', 'pendingActions'])
  const busy = pendingActions.has(pendingKey('session.rewind', origin))
  const failure = actionErrors[origin]
  const canSend = !busy && (draft.trim() !== '' || hasMessageAttachments(message))

  useEffect(() => {
    appStore.clearError(origin)
    return () => appStore.clearError(origin)
  }, [origin])

  useLayoutEffect(() => {
    const node = inputRef.current
    if (!node) return
    node.focus()
    const end = node.value.length
    node.setSelectionRange(end, end)
  }, [])

  useLayoutEffect(() => {
    const node = inputRef.current
    if (!node) return
    node.style.height = 'auto'
    node.style.height = `${Math.min(320, node.scrollHeight)}px`
  }, [draft])

  const submit = async () => {
    if (!canSend) return
    const ok = await appStore.editMessage(sessionId, message, draft)
    if (ok) onCancel()
  }

  return (
    <div className="inline-edit-bubble">
      {attachments}
      <textarea
        ref={inputRef}
        className="inline-edit-input"
        aria-label="编辑消息内容"
        disabled={busy}
        rows={1}
        value={draft}
        onChange={event => setDraft(event.target.value)}
        onKeyDown={event => {
          if (event.nativeEvent.isComposing) return
          if (event.key === 'Escape') {
            event.preventDefault()
            if (!busy) onCancel()
            return
          }
          if (isPlainEnter(event)) {
            event.preventDefault()
            if (!event.repeat) void submit()
          }
        }}
      />
      {failure && <p className="form-error inline-edit-error" role="alert">{failure.message}</p>}
      <div className="inline-edit-actions">
        <button type="button" className="secondary-button small" disabled={busy} onClick={onCancel}>取消</button>
        <button type="button" className="primary-button small" disabled={!canSend} onClick={() => void submit()}>
          {busy ? '发送中…' : '发送'}
        </button>
      </div>
    </div>
  )
}

function ActivityCard({ group, itemKey, cwd, userHome, sessionId, animateEnter = true, onDisclosureChange }: Omit<Props, 'item'> & { group: ActivityGroup }) {
  const reduced = useReducedMotion()
  const [shouldAnimate] = useState(() => animateEnter && !reduced)
  const { stepsDefaultExpanded } = useAppStore(['stepsDefaultExpanded'])
  const [collapsed, setCollapsed] = useState(!stepsDefaultExpanded)
  useEffect(() => {
    setCollapsed(!stepsDefaultExpanded)
  }, [stepsDefaultExpanded])
  const guard = useSelectionGuard(onDisclosureChange)
  const tracksLiveTasks = group.rows.some(({ item }) =>
    item.type === 'tool' && toolTracksLiveTasks(item.name),
  )
  const tasks = useBackgroundTasks(sessionId, tracksLiveTasks)
  const { status, label, stepCount, icon } = summarizeActivity(group.rows, tasks)
  const soloRow = group.rows.length === 1 ? group.rows[0] : null
  const collapsible = stepCount > 0

  const cardInner = soloRow !== null ? (
    <ActivityStepRow item={soloRow.item} itemKey={soloRow.key} cwd={cwd} userHome={userHome} sessionId={sessionId} onDisclosureChange={onDisclosureChange} />
  ) : (
    <>
      <div className="activity-card-head">
        {collapsible ? (
          <button type="button" className="activity-card-header" aria-expanded={!collapsed} {...guard(() => setCollapsed(value => !value))}>
            <ActivityGroupIcon kind={icon} />
            <span className={`activity-card-title step-text ${stepToneClass(status)}`}>{label}</span>
            <ExpandChevron expanded={!collapsed} size={13} />
          </button>
        ) : (
          <div className="activity-card-header is-static">
            {stepCount > 0 && <ActivityGroupIcon kind={icon} />}
            <span className={`activity-card-title step-text ${stepToneClass(status)}`}>{label}</span>
          </div>
        )}
      </div>
      <div className={`content-disclosure${!collapsed || !collapsible ? ' is-open' : ''}`} inert={collapsible && collapsed} aria-hidden={collapsible && collapsed}>
        <div className="activity-card-body">
          {group.rows.map(row => (
            <div key={row.key} className="activity-card-row">
              <ActivityStepRow item={row.item} itemKey={row.key} cwd={cwd} userHome={userHome} sessionId={sessionId} onDisclosureChange={onDisclosureChange} />
            </div>
          ))}
        </div>
      </div>
    </>
  )

  return (
    <section
      className={`timeline-item activity-card${shouldAnimate ? ' is-entering' : ''}`}
      data-item-id={itemKey}
      aria-label={label}
    >
      {cardInner}
    </section>
  )
}

function ActivityGroupIcon({ kind }: { kind: ActivityIconKind }) {
  const props = { size: 14, strokeWidth: 1.65, className: 'step-icon', 'aria-hidden': true as const }
  switch (kind) {
    case 'terminal': return <Terminal {...props} />
    case 'file': return <FileText {...props} />
    case 'edit': return <FilePenLine {...props} />
    case 'search': return <Globe {...props} />
    case 'question': return <HelpCircle {...props} />
    case 'thinking': return <Brain {...props} />
    default: return <Layers {...props} />
  }
}

function TypingIndicator() {
  return (
    <div className="typing-indicator" role="status" aria-label="正在等待回复">
      <span className="typing-dot" />
      <span className="typing-dot" />
      <span className="typing-dot" />
    </div>
  )
}

const ActivityStepRow = memo(function ActivityStepRow({ item, itemKey, cwd, userHome, sessionId, onDisclosureChange }: Omit<Props, 'item'> & { item: ActivityRowItem }) {
  if (item.type === 'typing') {
    return (
      <div className="activity-status-row" data-item-id={itemKey} aria-label="正在等待回复">
        <TypingIndicator />
      </div>
    )
  }
  if (item.type === 'terminal') {
    if (item.status === 'failed') {
      return (
        <div className="activity-status-row is-error" data-item-id={itemKey} role="alert">
          <CircleAlert size={14} className="bad" aria-hidden="true" />
          <span className="activity-error-text">{item.text}</span>
          {item.at && <time className="activity-row-time" dateTime={item.at} title="结束时间">{formatClock(item.at, true)}</time>}
        </div>
      )
    }
    return (
      <div className="activity-status-row" data-item-id={itemKey}>
        <StepText title={item.text} status="interrupted" />
        {item.at && <time className="activity-row-time" dateTime={item.at} title="结束时间">{formatClock(item.at, true)}</time>}
      </div>
    )
  }
  if (item.type === 'thinking') return <ReasoningRow item={item} itemKey={itemKey} onDisclosureChange={onDisclosureChange} />
  if (item.type === 'compaction' || item.type === 'compaction_result') return <CompactionRow item={item} itemKey={itemKey} onDisclosureChange={onDisclosureChange} />
  return <ToolCard item={item} itemKey={itemKey} cwd={cwd} userHome={userHome} sessionId={sessionId} onDisclosureChange={onDisclosureChange} />
})

function ReasoningRow({ item, itemKey, onDisclosureChange }: Pick<Props, 'itemKey' | 'onDisclosureChange'> & { item: Extract<HistoryItem, { type: 'thinking' }> }) {
  const [expanded, setExpanded] = useState(false)
  const guard = useSelectionGuard(onDisclosureChange)
  const collapseBody = useBodyCollapse(expanded ? () => setExpanded(false) : undefined, onDisclosureChange)
  const running = item.status === 'running'
  const rawText = item.text.trim()
  const text = useStreamedText(rawText, running)
  const ticker = running && !expanded
  return <article className="timeline-item activity-step reasoning-row" data-item-id={itemKey}>
    <button type="button" className="activity-toggle" aria-expanded={expanded} {...guard(() => setExpanded(value => !value))}>
      <Brain size={13} strokeWidth={1.6} className="step-icon" aria-hidden="true" />
      <span className={`step-title step-text is-inline ${stepToneClass(item.status)}`}>{running ? '思考中' : '思考'}</span>
      {!expanded && (
        <span className={`step-summary reasoning-summary${ticker ? ' is-ticker' : ''}${item.status === 'completed' ? ' is-completed' : ''}`}>
          {ticker ? <span>{text.replace(/\s+/g, ' ').slice(-400)}</span> : text.split('\n')[0]}
        </span>
      )}
      <ExpandChevron expanded={expanded} size={13} />
    </button>
    <Disclosure open={expanded}><div className="activity-expanded reasoning-body" {...collapseBody}>{text}</div></Disclosure>
  </article>
}

function CompactionRow({ item, itemKey, onDisclosureChange }: Pick<Props, 'itemKey' | 'onDisclosureChange'> & { item: Extract<HistoryItem, { type: 'compaction' | 'compaction_result' }> }) {
  const [expanded, setExpanded] = useState(false)
  const content = item.type === 'compaction' ? item.summary : compactionResultText(item)
  const title = item.type === 'compaction' ? compactionText.completed : item.status === 'failed' ? compactionText.failed : content
  const canExpand = content !== '' && content !== title
  const guard = useSelectionGuard(onDisclosureChange)
  const collapseBody = useBodyCollapse(expanded ? () => setExpanded(false) : undefined, onDisclosureChange)
  const status = item.type === 'compaction' ? 'completed' : item.status
  return <article className="timeline-item activity-step" data-item-id={itemKey}>
    <button type="button" className="activity-toggle" aria-expanded={canExpand ? expanded : undefined} aria-disabled={!canExpand}
      {...guard(canExpand ? () => setExpanded(value => !value) : undefined)}>
      <FoldVertical size={13} strokeWidth={1.65} className="step-icon" aria-hidden="true" />
      <StepText title={title} status={status} role="status" />
      {canExpand && <ExpandChevron expanded={expanded} size={14} />}
    </button>
    <Disclosure open={expanded}><div className="activity-expanded compaction-summary" {...collapseBody}><MarkdownBody text={content} /></div></Disclosure>
  </article>
}

function TurnEndTime({ itemKey, at }: { itemKey?: string; at?: string }) {
  if (!at) return null
  return (
    <p className={itemKey ? 'timeline-item turn-stats' : 'turn-stats'} data-item-id={itemKey} title="结束时间">
      <time dateTime={at}>{formatClock(at, true)}</time>
    </p>
  )
}

function UserMessageText({ text, skills, cwd }: { text: string; skills?: SkillReference[]; cwd: string }) {
  const selectionGuard = useSelectionGuard()
  if (!skills || skills.length === 0 || text === '') return text
  const byName = new Map(skills.map(skill => [skill.name, skill]))
  const nodes: ReactNode[] = []
  let key = 0
  let fence: { marker: string; count: number } | null = null
  const lines = text.split('\n')
  for (let i = 0; i < lines.length; i++) {
    const line = lines[i]
    const suffix = i < lines.length - 1 ? '\n' : ''
    if (fence !== null) {
      const trimmed = line.replace(/^[ \t]+/, '')
      const count = countLeadingChar(trimmed, fence.marker)
      if (count >= fence.count && trimmed.slice(count).trim() === '') fence = null
      nodes.push(line + suffix)
      continue
    }
    const opened = parseOpeningFence(line)
    if (opened !== null) {
      fence = opened
      nodes.push(line + suffix)
      continue
    }
    pushLineWithSkills(line, byName, cwd, selectionGuard, nodes, () => key++)
    if (suffix !== '') nodes.push(suffix)
  }
  return <>{nodes}</>
}

function countLeadingChar(text: string, ch: string): number {
  let count = 0
  while (count < text.length && text[count] === ch) count++
  return count
}

function parseOpeningFence(line: string): { marker: string; count: number } | null {
  const trimmed = line.replace(/^[ \t]+/, '')
  const marker = trimmed[0]
  if (marker !== '`' && marker !== '~') return null
  const count = countLeadingChar(trimmed, marker)
  if (count < 3) return null
  if (marker === '`' && trimmed.slice(count).includes('`')) return null
  return { marker, count }
}

function findClosingBackticks(line: string, start: number, ticks: number): number {
  let pos = start
  while (pos < line.length) {
    if (line[pos] !== '`') {
      pos++
      continue
    }
    const run = countLeadingChar(line.slice(pos), '`')
    if (run === ticks) return pos + run
    pos += run
  }
  return -1
}

function pushLineWithSkills(
  line: string,
  byName: Map<string, SkillReference>,
  cwd: string,
  selectionGuard: ReturnType<typeof useSelectionGuard>,
  out: ReactNode[],
  nextKey: () => number,
) {
  let pos = 0
  let segStart = 0
  while (pos < line.length) {
    if (line[pos] !== '`') {
      pos++
      continue
    }
    const ticks = countLeadingChar(line.slice(pos), '`')
    const closeEnd = findClosingBackticks(line, pos + ticks, ticks)
    if (closeEnd !== -1) {
      pushSegmentWithSkills(line.slice(segStart, pos), segStart > 0, true, byName, cwd, selectionGuard, out, nextKey)
      out.push(line.slice(pos, closeEnd))
      pos = closeEnd
      segStart = pos
    } else {
      pos += ticks
    }
  }
  pushSegmentWithSkills(line.slice(segStart), segStart > 0, false, byName, cwd, selectionGuard, out, nextKey)
}

function pushSegmentWithSkills(
  segment: string,
  attachedLeft: boolean,
  attachedRight: boolean,
  byName: Map<string, SkillReference>,
  cwd: string,
  selectionGuard: ReturnType<typeof useSelectionGuard>,
  out: ReactNode[],
  nextKey: () => number,
) {
  if (segment === '') return
  const parts = segment.split(/(\s+)/u)
  const firstNonEmpty = parts.findIndex(part => part !== '')
  let lastNonEmpty = -1
  for (let i = parts.length - 1; i >= 0; i--) {
    if (parts[i] !== '') {
      lastNonEmpty = i
      break
    }
  }
  const skipFirst = attachedLeft && firstNonEmpty >= 0 && !/^\s/u.test(parts[firstNonEmpty])
  const skipLast = attachedRight && lastNonEmpty >= 0 && !/^\s/u.test(parts[lastNonEmpty])
  for (let i = 0; i < parts.length; i++) {
    const part = parts[i]
    if (part === '') continue
    const attached = (skipFirst && i === firstNonEmpty) || (skipLast && i === lastNonEmpty)
    if (!attached && part.startsWith('/') && !/[/\\]/u.test(part.slice(1))) {
      const skill = byName.get(part.slice(1))
      if (skill !== undefined) {
        out.push(
          <button
            key={nextKey()}
            type="button"
            className="skill-link"
            title={`在文件栏打开 ${skill.path}`}
            {...selectionGuard(() => appStore.openFile(skill.path, cwd))}
          >
            {part}
          </button>,
        )
        continue
      }
    }
    out.push(part)
  }
}
