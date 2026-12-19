import { Square } from 'lucide-react'
import { memo, useId, useState } from 'react'
import { actionOrigin, appStore, pendingKey, useAppStore, type ActionError } from '../appStore'
import type { VisibleBackgroundTask } from '../protocol'
import { sessionBackgroundTasks } from '../sessionState'
import { CommandOutput } from './CommandOutput'
import { Disclosure } from './Disclosure'
import { ExpandChevron } from './ExpandChevron'

const fields = ['selectedSessionId', 'liveSessions', 'pendingActions', 'actionErrors'] as const

export const BackgroundTasks = memo(function BackgroundTasks() {
  const state = useAppStore(fields, (previous, next) => previous.selectedSessionId === next.selectedSessionId
    && sessionBackgroundTasks(previous.liveSessions, previous.selectedSessionId) === sessionBackgroundTasks(next.liveSessions, next.selectedSessionId)
    && previous.pendingActions === next.pendingActions
    && previous.actionErrors === next.actionErrors)
  const tasks = sessionBackgroundTasks(state.liveSessions, state.selectedSessionId).filter(task => task.state.status === 'running')
  const sessionId = state.selectedSessionId
  if (sessionId === null || tasks.length === 0) return null

  return (
    <section className="bg-sec" aria-label="后台命令">
      <div className="bg-head">
        <span className="inspector-title">后台任务</span>
        <span className="bg-count">{tasks.length}</span>
      </div>
      <div className="bg-sky-rail" aria-hidden="true">
        <span className="bg-sky-flow" />
        <span className="bg-sky-glint" />
      </div>
      <div className="bg-list">
        {tasks.map(task => {
          const origin = actionOrigin.control(sessionId, task.taskId)
          return (
            <BackgroundTaskRow
              key={`${sessionId}:${task.taskId}`}
              task={task}
              sessionId={sessionId}
              pending={state.pendingActions.has(pendingKey('session.stopBackgroundTask', origin))}
              error={state.actionErrors[origin]}
            />
          )
        })}
      </div>
    </section>
  )
})

const BackgroundTaskRow = memo(function BackgroundTaskRow({ task, sessionId, pending, error }: {
  task: VisibleBackgroundTask
  sessionId: string
  pending: boolean
  error: ActionError | undefined
}) {
  const [expanded, setExpanded] = useState(false)
  const outputId = useId()
  const title = task.description || task.command
  const stop = () => void appStore.stopBackgroundTask(sessionId, task.taskId)

  return (
    <article className={`bg-item${expanded ? ' is-open' : ''}${error ? ' has-error' : ''}${pending ? ' is-pending' : ''}`}>
      <div className="bg-row">
        <button
          type="button"
          className="bg-main"
          aria-expanded={expanded}
          aria-controls={outputId}
          title={task.command}
          onClick={() => setExpanded(value => !value)}
        >
          <span className="bg-name">{title}</span>
          <ExpandChevron expanded={expanded} size={11.5} />
        </button>

        <button
          type="button"
          className={`bg-stop-icon${error ? ' is-retry' : ''}`}
          disabled={pending}
          aria-busy={pending}
          aria-label={`${error ? '重试停止' : '停止'}后台命令：${title}`}
          title={pending ? '正在停止…' : error ? '重试停止' : '停止命令'}
          onClick={stop}
        >
          {pending
            ? <span className="bg-busy-dash" aria-hidden="true" />
            : <Square size={9.5} fill="currentColor" strokeWidth={0} aria-hidden="true" />}
        </button>
      </div>

      {error && (
        <div className="bg-error" role="alert">
          <span className="bg-error-msg">{error.message}</span>
          <button type="button" className="bg-error-retry" disabled={pending} onClick={stop}>重试停止</button>
        </div>
      )}

      <div id={outputId}>
        <Disclosure open={expanded}>
          <div className="bg-output">
            <CommandOutput command={task.command} output={task.output} />
          </div>
        </Disclosure>
      </div>
    </article>
  )
})
