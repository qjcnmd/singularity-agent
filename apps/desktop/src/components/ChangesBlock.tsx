import { memo, useState, type MouseEvent } from 'react'
import type { FileTab } from '../appStore'
import { useOverflowFade } from '../interactions'
import type { ChangedFile, ChangedFileStatus } from '../protocol'
import { splitPathNameDir } from '../workspace'
import { Disclosure } from './Disclosure'
import { sumDiffCounts } from './EditDiff'
import { ExpandChevron } from './ExpandChevron'
import { FileTypeIcon } from './FileTypeIcon'

function formatCompactDiff(count: number): string {
  if (count < 10_000) return String(count)
  const k = count / 1000
  return k >= 100 ? `${Math.round(k)}k` : `${k.toFixed(1).replace(/\.0$/, '')}k`
}

function statusTitle(status: ChangedFileStatus): string {
  if (status === 'added') return '新增'
  if (status === 'deleted') return '删除'
  return '修改'
}

function RowStats({ file }: { file: Pick<ChangedFile, 'added' | 'deleted' | 'status'> }) {
  if (file.added > 0 || file.deleted > 0) {
    return (
      <span className="chg-row-diff">
        {file.added > 0 && <span className="rail-diff-added">+{formatCompactDiff(file.added)}</span>}
        {file.deleted > 0 && <span className="rail-diff-deleted">-{formatCompactDiff(file.deleted)}</span>}
      </span>
    )
  }
  return <span className={`changed-file-badge is-${file.status}`}>{statusTitle(file.status)}</span>
}

function FileRowList({
  changedFiles,
  fileTabs,
  onOpenFile,
  onOpenTab,
}: {
  changedFiles: ChangedFile[]
  fileTabs: FileTab[]
  onOpenFile: (path: string) => void
  onOpenTab: (tab: FileTab) => void
}) {
  const isChanges = changedFiles.length > 0
  const scroll = useOverflowFade<HTMLUListElement>(isChanges ? changedFiles.length : fileTabs.length)

  return (
    <ul
      ref={scroll.ref}
      className={`chg-list${scroll.fade ? ' has-bottom-fade' : ''}`}
      onScroll={scroll.onScroll}
    >
      {isChanges
        ? changedFiles.map(file => (
          <li key={file.path}>
            <button
              type="button"
              className="chg-file-row"
              title={`${statusTitle(file.status)} · ${file.path}`}
              onClick={() => onOpenFile(file.path)}
            >
              <FileTypeIcon path={file.path} status={file.status} />
              <span className="chg-file-name">{splitPathNameDir(file.path).name}</span>
              <RowStats file={file} />
            </button>
          </li>
        ))
        : fileTabs.map(tab => (
          <li key={tab.id}>
            <button
              type="button"
              className="chg-file-row"
              title={tab.mode === 'file' ? tab.path : tab.title}
              onClick={() => onOpenTab(tab)}
            >
              <FileTypeIcon path={tab.mode === 'file' ? tab.path : tab.title} />
              <span className="chg-file-name">{tab.title}</span>
            </button>
          </li>
        ))}
    </ul>
  )
}

export const ChangesBlock = memo(function ChangesBlock({
  changedFiles,
  fileTabs,
  onOpenAll,
  onOpenFile,
  onOpenTab,
}: {
  changedFiles: ChangedFile[]
  fileTabs: FileTab[]
  onOpenAll: () => void
  onOpenFile: (path: string) => void
  onOpenTab: (tab: FileTab) => void
}) {
  const [open, setOpen] = useState(false)
  const changedCount = changedFiles.length
  const isChanges = changedCount > 0
  const count = isChanges ? changedCount : fileTabs.length
  if (count === 0) return null

  const { added: totalAdded, deleted: totalDeleted } = sumDiffCounts(changedFiles)
  const titleText = isChanges ? '未提交改动' : '已打开文件'
  const onSurfaceClick = (event: MouseEvent<HTMLElement>) => {
    const target = event.target instanceof Element ? event.target : null
    if (!target || target.closest('button')) return
    setOpen(value => !value)
  }

  return (
    <div className="chg-sec">
      <div className="chg-surface" data-open={open ? 'true' : 'false'} onClick={onSurfaceClick}>
        <header className="chg-head">
          <button
            type="button"
            className="inspector-heading-toggle"
            aria-expanded={open}
            onClick={() => setOpen(value => !value)}
          >
            <span className="inspector-title">{titleText}</span>
            <ExpandChevron expanded={open} size={11.5} />
          </button>
          <button type="button" className="inspector-capsule-btn" onClick={onOpenAll}>打开</button>
        </header>
        <div className="chg-split">
          <div className="chg-stat">
            <span>{isChanges ? '文件' : '标签'}</span>
            <strong>{count}</strong>
          </div>
          {isChanges && (
            <div className="chg-stat">
              <span>增删</span>
              <div className="chg-diff-totals">
                {totalAdded > 0 && <strong className="rail-diff-added">+{formatCompactDiff(totalAdded)}</strong>}
                {totalDeleted > 0 && <strong className="rail-diff-deleted">-{formatCompactDiff(totalDeleted)}</strong>}
                {totalAdded <= 0 && totalDeleted <= 0 && <strong className="is-muted">—</strong>}
              </div>
            </div>
          )}
        </div>
      </div>
      <Disclosure open={open}>
        <div className="chg-drawer">
          <FileRowList
            changedFiles={changedFiles}
            fileTabs={fileTabs}
            onOpenFile={onOpenFile}
            onOpenTab={onOpenTab}
          />
        </div>
      </Disclosure>
    </div>
  )
})
