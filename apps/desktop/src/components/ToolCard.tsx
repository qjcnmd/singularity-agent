import { useState, useSyncExternalStore, type ReactNode } from 'react'
import { FilePenLine, FileText, Globe, HelpCircle, ListChecks, Plug, Search, Sparkles, Terminal, Wrench } from 'lucide-react'
import { appStore } from '../appStore'
import { factStatusText } from '../copy'
import { useSelectionGuard } from '../interactions'
import { sessionBackgroundTasks } from '../sessionState'
import { formatTurnDuration, parseDiffSummary, toolDisplay } from '../timeline'
import { parseTodos } from '../todos'
import { getToolSpec, type ToolArgRecord, type ToolIconKind, type ToolSpec } from '../toolCatalog'
import { displayPath, workspaceRelativePath } from '../workspace'
import { routeWorkspaceFileOrDiff } from '../workspaceChanges'
import type { HistoryItem, ReadSource, ToolStatus, TurnStatus, UserQuestion, UserQuestionAnswer, VisibleBackgroundTask } from '../protocol'
import { CommandOutput } from './CommandOutput'
import { Disclosure } from './Disclosure'
import { EditDiff } from './EditDiff'
import { ExpandChevron } from './ExpandChevron'
import { AttachedImages } from './Images'
import { TodoList } from './TodoList'

type ToolItem = Extract<HistoryItem, { type: 'tool' }>

function ToolStepIcon({ icon }: { icon: ToolIconKind | undefined }) {
  const iconProps = { size: 13, strokeWidth: 1.65, className: 'step-icon', 'aria-hidden': true as const }
  switch (icon) {
    case 'terminal':
      return <Terminal {...iconProps} />
    case 'file':
      return <FileText {...iconProps} />
    case 'edit':
      return <FilePenLine {...iconProps} />
    case 'search':
      return <Search {...iconProps} />
    case 'web':
      return <Globe {...iconProps} />
    case 'skill':
      return <Sparkles {...iconProps} />
    case 'todo':
      return <ListChecks {...iconProps} />
    case 'mcp':
      return <Plug {...iconProps} />
    case 'question':
      return <HelpCircle {...iconProps} />
    case undefined:
      return <Wrench {...iconProps} />
  }
}

const noopSubscribe = () => () => {}

export function useBackgroundTasks(sessionId: string | undefined, enabled: boolean): VisibleBackgroundTask[] | undefined {
  const active = enabled && sessionId !== undefined
  return useSyncExternalStore(
    active ? appStore.subscribe : noopSubscribe,
    () => (active ? sessionBackgroundTasks(appStore.getSnapshot().liveSessions, sessionId) : undefined),
  )
}

interface ToolCardProps {
  item: ToolItem
  itemKey: string
  cwd: string
  userHome?: string | null
  sessionId?: string
  onDisclosureChange: (element: HTMLElement) => void
}

export function ToolCard({ item, itemKey, cwd, userHome, sessionId, onDisclosureChange }: ToolCardProps) {
  const [expanded, setExpanded] = useState(false)
  const selectionGuard = useSelectionGuard(onDisclosureChange)
  const spec = getToolSpec(item.name)
  const input = asRecord(item.args)
  const isTaskAction = spec?.tracksLiveTasks === true && Boolean(input.task_action)
  const tasks = useBackgroundTasks(sessionId, spec?.tracksLiveTasks === true && !isTaskAction)
  const { status, shown } = toolDisplay(item, tasks)
  const argument = spec?.argument?.(input) ?? null
  const filePath = spec?.fileArg && argument?.trim() ? argument : null
  const title = spec?.title ?? item.name
  const summary = filePath !== null
    ? displayPath(filePath, cwd, userHome)
    : (spec?.summary ? spec.summary(input) : firstLine(argument ?? '')) || firstLine(item.result?.output ?? '')

  const durationText = shown.result?.durationMs !== undefined && shown.result.durationMs >= 1000
    ? formatTurnDuration(shown.result.durationMs)
    : undefined
  const isBashCommand = spec?.specialOutput === 'command' && !isTaskAction && argument !== null
  const diffCounts = spec?.diffOutput && shown.status === 'completed' && !shown.result?.isError
    ? parseDiffSummary(firstLine(shown.result?.output ?? ''))
    : null

  return (
    <article className="timeline-item activity-step" data-item-id={itemKey} aria-label={`${title}，${factStatusText[status]}`}>
      <button type="button" className="activity-toggle" {...selectionGuard(() => setExpanded(value => !value))} aria-expanded={expanded}>
        <ToolStepIcon icon={spec?.icon} />
        <StepText
          title={title}
          summary={summary}
          status={status}
        />
        {diffCounts && (diffCounts.added > 0 || diffCounts.deleted > 0) && (
          <span className="tool-diff-inline">
            {diffCounts.added > 0 && <span className="rail-diff-added">+{diffCounts.added}</span>}
            {diffCounts.deleted > 0 && <span className="rail-diff-deleted">-{diffCounts.deleted}</span>}
          </span>
        )}
        <ExpandChevron expanded={expanded} />
      </button>
      <Disclosure open={expanded}><div className="activity-expanded">
        <div className="timeline-body activity-output">
          {durationText && !isBashCommand && <div className="tool-output-duration">耗时 {durationText}</div>}
          <ToolOutput item={shown} spec={spec} filePath={filePath} command={isBashCommand ? argument : null} duration={durationText} cwd={cwd} />
          {sessionId && item.result?.images && <AttachedImages sessionId={sessionId} images={item.result.images} />}
        </div>
      </div></Disclosure>
    </article>
  )
}

function QuestionAnswers({ questions, output }: { questions?: UserQuestion[]; output: string }) {
  let parsed: { answers?: unknown }
  try {
    parsed = JSON.parse(output) as { answers?: unknown }
  } catch {
    return <pre><code>{output}</code></pre>
  }
  const answers = Array.isArray(parsed?.answers) ? parsed.answers as UserQuestionAnswer[] : null
  if (!answers) return <pre><code>{output}</code></pre>
  return <div>
    {answers.map((answer, index) => {
      const question = questions?.find(value => value.id === answer.id)
      const text = answer.text.trim()
      const reply = answer.skipped ? '跳过' : [...answer.selected, ...(text ? [text] : [])].join('、')
      return <div key={index} className="question-answer-result">
        <p className="question-result-title">{question?.question ?? answer.id}</p>
        <p>{reply}</p>
      </div>
    })}
  </div>
}

function ToolOutput({ item: fact, spec, filePath, command, duration, cwd }: {
  item: ToolItem; spec: ToolSpec | undefined; filePath: string | null; command: string | null; duration?: string; cwd: string
}) {
  const input = fact.args
  const background = spec?.background === true
  const displayJson = (key: string, value: unknown) => background && (key === 'taskId' || key === 'task_id') ? undefined : value
  const parameters = JSON.stringify(input, displayJson, 2)
  if (spec?.specialOutput === 'question' && fact.status === 'completed' && fact.result) {
    return <QuestionAnswers questions={(input as { questions?: UserQuestion[] })?.questions} output={fact.result.output} />
  }
  if (spec?.specialOutput === 'todo' && fact.status !== 'failed') {
    const todos = parseTodos(input)
    if (todos !== null) return <TodoList todos={todos} />
  }
  const rawOutput = fact.result?.output ?? ''
  if (command !== null) return <CommandOutput command={command} output={rawOutput} duration={duration} />
  let output = rawOutput
  if (background && rawOutput !== '') {
    try {
      output = JSON.stringify(JSON.parse(rawOutput), displayJson, 2)
    } catch {
      output = rawOutput
    }
  }
  if (spec?.diffOutput && filePath !== null && fact.status === 'completed') {
    const relPath = workspaceRelativePath(filePath, cwd)
    return <EditDiff path={filePath} output={output} onOpenFile={() => {
      routeWorkspaceFileOrDiff(
        cwd,
        relPath,
        filePath,
        focusPath => appStore.openChangedFiles(cwd, focusPath),
        path => appStore.openFile(path, cwd),
      )
    }} />
  }
  const readSource = fact.result?.readSource
  if (filePath !== null && (output !== '' || (readSource !== undefined && readSource.lineCount > 0)) && fact.status !== 'failed') return <div>
    <div className="tool-output-header">
      {spec?.openableFile
        ? <button type="button" className="tool-file-button" data-keep-file-panel title={`在文件栏打开 ${filePath}`} onClick={() => appStore.openFile(filePath, cwd)}>{filePath}</button>
        : filePath}
    </div>
    {readSource
      ? <div className="tool-lines">{readOutputLines(output, readSource).map((line, index) => (
        <div key={index} className="tool-line">{line.number !== undefined && <span className="tool-line-number">{line.number}</span>}<span>{line.text}</span></div>
      ))}</div>
      : <pre><code>{output}</code></pre>}
  </div>
  return (
    <div>
      {parameters && parameters !== '{}' && <ToolSection label="参数"><pre><code>{parameters}</code></pre></ToolSection>}
      {output !== '' && (
        <ToolSection label={fact.status === 'failed' ? '错误' : '输出'}>
          <pre><code>{output}</code></pre>
        </ToolSection>
      )}
    </div>
  )
}

function ToolSection({ label, children }: { label: string; children: ReactNode }) {
  return <section className="timeline-section">
    <h4>{label}</h4>
    {children}
  </section>
}

export function stepToneClass(status: ToolStatus | TurnStatus): string {
  if (status === 'running') return 'is-running'
  if (status === 'completed') return 'is-completed'
  return 'is-faint'
}

export function StepText({ title, summary, status, role }: {
  title: string
  summary?: string
  status: ToolStatus | TurnStatus
  role?: 'status'
}) {
  return (
    <span className={`step-text ${stepToneClass(status)}`} role={role}>
      <span className="step-title">{title}</span>
      {summary ? <span className="step-summary">{summary}</span> : null}
    </span>
  )
}

function firstLine(text: string): string {
  return text.split(/\r?\n/, 1)[0]?.trim() ?? ''
}

function asRecord(value: unknown): ToolArgRecord {
  return typeof value === 'object' && value !== null ? value as ToolArgRecord : {}
}

function readOutputLines(text: string, source: ReadSource): Array<{ text: string; number?: number }> {
  const lines = text.replace(/\r\n/g, '\n').split('\n')
  return lines.map((line, index) => index < source.lineCount
    ? { text: line, number: source.startLine + index }
    : { text: line })
}
