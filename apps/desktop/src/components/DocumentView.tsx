import { useMemo, useRef } from 'react'
import { CodeTokens, useCodeTokens } from '../highlight'
import { useFixedVirtualRange } from '../virtualList'
import { directoryOf } from '../workspace'
import { MarkdownBody, PathBase } from './MarkdownBody'

const maxHighlightedLength = 200_000
const codeRowHeight = 20

export function MarkdownDocumentView({ path, content, hideFrontmatter = false }: { path: string; content: string; hideFrontmatter?: boolean }) {
  return <PathBase.Provider value={directoryOf(path)}>
    <div className="file-markdown timeline-body message-body"><MarkdownBody text={hideFrontmatter ? stripFrontmatter(content) : frontmatterAsCode(content)} /></div>
  </PathBase.Provider>
}

export function CodeView({ code, language }: { code: string; language: string }) {
  const containerRef = useRef<HTMLDivElement>(null)
  const normalized = useMemo(() => code.replace(/\r\n/g, '\n'), [code])
  const lines = useMemo(() => normalized.split('\n'), [normalized])
  const tokens = useCodeTokens(normalized, normalized.length > maxHighlightedLength ? 'text' : language)
  const { start, end } = useFixedVirtualRange(containerRef, lines.length, codeRowHeight)
  const topPad = start * codeRowHeight
  const bottomPad = (lines.length - end) * codeRowHeight
  return <div ref={containerRef} className="file-code">
    {topPad > 0 && <div style={{ height: topPad }} aria-hidden="true" />}
    {lines.slice(start, end).map((line, offset) => {
      const row = start + offset
      return <div key={row} className="tool-line">
        <span className="tool-line-number">{row + 1}</span>
        <span>{tokens?.[row] ? <CodeTokens tokens={tokens[row]} /> : line}</span>
      </div>
    })}
    {bottomPad > 0 && <div style={{ height: bottomPad }} aria-hidden="true" />}
  </div>
}

function frontmatterAsCode(content: string): string {
  return content.replace(/^---\r?\n([\s\S]*?)\r?\n---\r?\n/, (_, yaml: string) => '```yaml\n' + yaml + '\n```\n\n')
}

function stripFrontmatter(content: string): string {
  return content.replace(/^---\r?\n[\s\S]*?\r?\n---\r?\n*/, '')
}
