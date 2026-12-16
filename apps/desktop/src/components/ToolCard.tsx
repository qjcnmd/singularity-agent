import { useState, useSyncExternalStore, type ReactNode } from 'react'
import { FilePenLine, FileText, Globe, HelpCircle, ListChecks, Plug, Search, Sparkles, Terminal, Wrench } from 'lucide-react'
import { appStore } from '../appStore'
import { factStatusText } from '../copy'
import { useSelectionGuard } from '../interactions'
import { sessionBackgroundTasks } from '../sessionState'
import { formatTurnDuration, parseDiffSummary, toolDisplay } from '../timeline'
import { parseTodos, todoSummary } from '../todos'
import { displayPath, workspaceRelativePath } from '../workspace'
import { routeWorkspaceFileOrDiff } from '../workspaceChanges'
import type { HistoryItem, ReadSource, ToolStatus, UserQuestion, UserQuestionAnswer, VisibleBackgroundTask } from '../protocol'
import { CommandOutput } from './CommandOutput'
import { Disclosure } from './Disclosure'
import { EditDiff } from './EditDiff'
import { ExpandChevron } from './ExpandChevron'
import { AttachedImages } from './Images'
import { TodoList } from './TodoList'

type ToolItem = Extract<HistoryItem, { type: 'tool' }>
type ArgRecord = Record<string, unknown>

interface ToolPresentation {
  title?: string
  fileArg?: boolean
  diffOutput?: boolean
  background?: boolean
  tracksLiveTasks?: boolean
  argument?: (input: ArgRecord) => string | null
  summary?: (input: ArgRecord) => string
}

const textField = (field: string) => (input: ArgRecord): string | null =>
  typeof input[field] === 'string' ? input[field] : null

const fileToolSpec = (extra?: Partial<ToolPresentation>): ToolPresentation => ({
  fileArg: true,
  argument: textField('path'),
  ...extra,
})

const toolPresentations: Record<string, ToolPresentation> = {
  bash: {
    title: '运行命令',
    background: true,
    tracksLiveTasks: true,
    argument: textField('command'),
    summary: input => {
      const description = typeof input.description === 'string' ? input.description.trim() : ''
      const command = typeof input.command === 'string' ? input.command : ''
      const taskAction = typeof input.task_action === 'string' ? input.task_action.trim() : ''
      return firstLine(description || command || taskAction)
    },
  },
  read: fileToolSpec({ title: '读取文件' }),
  grep: {
    title: '搜索内容',
    argument: input => {
      const pattern = typeof input.pattern === 'string' ? input.pattern.trim() : ''
      const scope = [input.path, input.glob]
        .filter((value): value is string => typeof value === 'string' && value.trim() !== '')
        .map(value => value.trim())
        .join(' · ')
      if (pattern && scope) return `${pattern} (${scope})`
      return pattern || scope || null
    },
  },
  glob: {
    title: '查找文件',
    argument: input => {
      const pattern = typeof input.pattern === 'string' ? input.pattern.trim() : ''
      const path = typeof input.path === 'string' ? input.path.trim() : ''
      if (pattern && path) return `${pattern} (${path})`
      return pattern || path || null
    },
  },
  edit: fileToolSpec({ title: '编辑文件', diffOutput: true }),
  write: fileToolSpec({ title: '写入文件', diffOutput: true }),
  web_search: { title: '联网搜索', argument: textField('query') },
  web_fetch: { title: '读取网页', argument: textField('url') },
  skill: { title: '读取技能', argument: textField('name') },
  todo: {
    title: '待办',
    summary: input => {
      const todos = parseTodos(input)
      return todos !== null ? todoSummary(todos) : ''
    },
  },
  ask_user_question: {
    title: '询问用户',
    summary: input => {
      const questions = input.questions
      const question = Array.isArray(questions) ? asRecord(questions[0]).question : undefined
      return typeof question === 'string' ? firstLine(question) : ''
    },
  },
  mcp_schema: {
    argument: input => {
      const server = typeof input.server === 'string' ? input.server.trim() : ''
      const tools = Array.isArray(input.tools)
        ? input.tools.filter((item): item is string => typeof item === 'string' && item.trim() !== '').map(item => item.trim())
        : []
      if (server && tools.length > 0) return `${server} / ${tools.join(', ')}`
      return tools.join(', ') || server || null
    },
  },
  mcp_call: {
    argument: input => {
      const server = typeof input.server === 'string' ? input.server.trim() : ''
      const tool = typeof input.tool === 'string' ? input.tool.trim() : ''
      if (server && tool) return `${server} / ${tool}`
      return tool || server || null
    },
  },
}

function ToolStepIcon({ name }: { name: string }) {
  const iconProps = { size: 13, strokeWidth: 1.65, className: 'step-icon', 'aria-hidden': true as const }
  switch (name) {
    case 'bash':
      return <Terminal {...iconProps} />
    case 'read':
      return <FileText {...iconProps} />
    case 'edit':
    case 'write':
      return <FilePenLine {...iconProps} />
    case 'grep':
    case 'glob':
      return <Search {...iconProps} />
    case 'web_search':
    case 'web_fetch':
      return <Globe {...iconProps} />
    case 'skill':
      return <Sparkles {...iconProps} />
    case 'todo':
      return <ListChecks {...iconProps} />
    case 'mcp_schema':
    case 'mcp_call':
      return <Plug {...iconProps} />
    case 'ask_user_question':
      return <HelpCircle {...iconProps} />
    default:
      return <Wrench {...iconProps} />
  }
}

export function toolTracksLiveTasks(name: string): boolean {
  return toolPresentations[name]?.tracksLiveTasks === true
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
  const spec = toolPresentations[item.name]
  const input = asRecord(item.args)
  const isTaskAction = item.name === 'bash' && Boolean(input.task_action)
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
  const isBashCommand = item.name === 'bash' && !isTaskAction && argument !== null
  const diffCounts = spec?.diffOutput && shown.status === 'completed' && !shown.result?.isError
    ? parseDiffSummary(firstLine(shown.result?.output ?? ''))
    : null

  return (
    <article className="timeline-item activity-step" data-item-id={itemKey} aria-label={`${title}，${factStatusText[status]}`}>
      <button type="button" className="activity-toggle" {...selectionGuard(() => setExpanded(value => !value))} aria-expanded={expanded}>
        <ToolStepIcon name={item.name} />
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
  item: ToolItem; spec: ToolPresentation | undefined; filePath: string | null; command: string | null; duration?: string; cwd: string
}) {
  const input = fact.args
  const background = spec?.background === true
  const displayJson = (key: string, value: unknown) => background && (key === 'taskId' || key === 'task_id') ? undefined : value
  const parameters = JSON.stringify(input, displayJson, 2)
  if (fact.name === 'ask_user_question' && fact.status === 'completed' && fact.result) {
    return <QuestionAnswers questions={(input as { questions?: UserQuestion[] })?.questions} output={fact.result.output} />
  }
  if (fact.name === 'todo' && fact.status !== 'failed') {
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
      {fact.name === 'read'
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

export function stepToneClass(status: ToolStatus): string {
  if (status === 'running') return 'is-running'
  if (status === 'completed') return 'is-completed'
  return 'is-faint'
}

export function StepText({ title, summary, status, role }: {
  title: string
  summary?: string
  status: ToolStatus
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

function asRecord(value: unknown): ArgRecord {
  return typeof value === 'object' && value !== null ? value as ArgRecord : {}
}

function readOutputLines(text: string, source: ReadSource): Array<{ text: string; number?: number }> {
  const lines = text.replace(/\r\n/g, '\n').split('\n')
  return lines.map((line, index) => index < source.lineCount
    ? { text: line, number: source.startLine + index }
    : { text: line })
}
