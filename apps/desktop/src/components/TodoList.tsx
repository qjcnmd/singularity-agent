import { useState, type FocusEvent, type KeyboardEvent, type MouseEvent } from 'react'
import { createPortal } from 'react-dom'
import { Circle, LoaderCircle } from 'lucide-react'
import type { TodoItem } from '../todos'
import { StepCheckIcon } from './StepCheckIcon'

const statusLabels: Record<TodoItem['status'], string> = {
  completed: '已完成',
  in_progress: '进行中',
  pending: '待办',
}

interface HoverPreview {
  text: string
  top: number
  right: number
}

export function TodoList({ todos }: { todos: TodoItem[] }) {
  const [preview, setPreview] = useState<HoverPreview | null>(null)
  if (todos.length === 0) return <p className="detail-empty todo-empty">暂无待办</p>

  const showPreview = (target: HTMLLIElement, text: string) => {
    const panelRect = target.closest('.inspector-panel')?.getBoundingClientRect()
    if (!panelRect) {
      setPreview(null)
      return
    }
    const label = target.querySelector<HTMLElement>('.todo-text')
    if (!label || label.scrollWidth <= label.clientWidth + 1) {
      setPreview(null)
      return
    }
    const rowRect = target.getBoundingClientRect()
    setPreview({
      text,
      top: Math.max(12, Math.min(window.innerHeight - 96, rowRect.top - 4)),
      right: Math.max(16, window.innerWidth - panelRect.left + 10),
    })
  }

  const onEnter = (event: MouseEvent<HTMLLIElement>, text: string) => showPreview(event.currentTarget, text)
  const onFocus = (event: FocusEvent<HTMLLIElement>, text: string) => showPreview(event.currentTarget, text)
  const onKeyDown = (event: KeyboardEvent<HTMLLIElement>) => {
    if (event.key === 'Escape' && preview !== null) {
      event.preventDefault()
      event.stopPropagation()
      setPreview(null)
    }
  }

  return (
    <>
      <ul className="todo-list" aria-label="待办清单" onMouseLeave={() => setPreview(null)}>
        {todos.map((item, index) => (
          <li
            key={index}
            className={`todo-item is-${item.status}`}
            tabIndex={0}
            title={item.content}
            onMouseEnter={event => onEnter(event, item.content)}
            onMouseLeave={() => setPreview(null)}
            onFocus={event => onFocus(event, item.content)}
            onBlur={() => setPreview(null)}
            onKeyDown={onKeyDown}
          >
            <span className="todo-icon" aria-hidden="true">
              {item.status === 'completed' ? (
                <StepCheckIcon />
              ) : item.status === 'in_progress'
                ? <LoaderCircle size={14} className="spinner step-spinner" aria-hidden="true" />
                : <Circle size={13} strokeWidth={1.75} aria-hidden="true" />}
            </span>
            <span className="sr-only">{statusLabels[item.status]}：</span>
            <span className="todo-text">{item.content}</span>
          </li>
        ))}
      </ul>
      {preview && createPortal(
        <div
          className="todo-hover-card"
          role="tooltip"
          style={{ top: `${preview.top}px`, right: `${preview.right}px` }}
        >
          {preview.text}
        </div>,
        document.body,
      )}
    </>
  )
}
