const REFERENCE_DEF_RE = /^ {0,3}\[[^\]]+\]:/m
const OPEN_FENCE_RE = /^ {0,3}(`{3,}|~{3,})(.*)$/
const LIST_ITEM_RE = /^ {0,3}(?:[-*+]|\d{1,9}[.)])(?:[ \t]|$)/
const INDENTED_RE = /^(?: {2,}|\t)/
const BLOCKQUOTE_RE = /^ {0,3}>/
const BLANK_RE = /^[ \t]*$/

export function splitMarkdownBlocks(text: string): string[] {
  if (!text.includes('\n\n') && !text.includes('\r\n\r\n')) return [text]
  if (REFERENCE_DEF_RE.test(text)) return [text]

  const blocks: string[] = []
  let blockStart = 0
  let fenceChar: '`' | '~' | null = null
  let fenceLen = 0
  let inMath = false
  let inList = false
  let inBlockquote = false
  let sawBlank = false
  let lastNonBlankEnd = 0

  let pos = 0
  const len = text.length
  while (pos < len) {
    let lineEnd = text.indexOf('\n', pos)
    const nextPos = lineEnd === -1 ? len : lineEnd + 1
    if (lineEnd === -1) lineEnd = len
    const rawLine = lineEnd > pos && text.charCodeAt(lineEnd - 1) === 13
      ? text.slice(pos, lineEnd - 1)
      : text.slice(pos, lineEnd)

    if (fenceChar !== null) {
      const trimmed = rawLine.trimEnd()
      let spaces = 0
      while (spaces < 3 && spaces < trimmed.length && trimmed.charCodeAt(spaces) === 32) spaces += 1
      let count = 0
      while (spaces + count < trimmed.length && trimmed[spaces + count] === fenceChar) count += 1
      if (count >= fenceLen && spaces + count === trimmed.length) {
        fenceChar = null
        fenceLen = 0
      }
      lastNonBlankEnd = lineEnd
      pos = nextPos
      continue
    }

    if (inMath) {
      if (rawLine.trim() === '$$') inMath = false
      lastNonBlankEnd = lineEnd
      pos = nextPos
      continue
    }

    if (BLANK_RE.test(rawLine)) {
      if (lastNonBlankEnd > blockStart) sawBlank = true
      pos = nextPos
      continue
    }

    if (sawBlank) {
      const continuesList = inList && (INDENTED_RE.test(rawLine) || LIST_ITEM_RE.test(rawLine))
      const continuesQuote = inBlockquote && BLOCKQUOTE_RE.test(rawLine)
      if (!continuesList && !continuesQuote) {
        const chunk = text.slice(blockStart, lastNonBlankEnd)
        if (chunk.length > 0) blocks.push(chunk)
        blockStart = pos
        inList = false
        inBlockquote = false
      }
      sawBlank = false
    }

    const fenceMatch = OPEN_FENCE_RE.exec(rawLine)
    if (fenceMatch) {
      const marker = fenceMatch[1]
      const info = fenceMatch[2]
      if (marker[0] === '~' || !info.includes('`')) {
        fenceChar = marker[0] as '`' | '~'
        fenceLen = marker.length
        inList = false
        inBlockquote = false
        lastNonBlankEnd = lineEnd
        pos = nextPos
        continue
      }
    }

    const trimmed = rawLine.trim()
    if (trimmed === '$$' || (trimmed.startsWith('$$') && !trimmed.slice(2).includes('$$'))) {
      inMath = true
      inList = false
      inBlockquote = false
      lastNonBlankEnd = lineEnd
      pos = nextPos
      continue
    }

    if (LIST_ITEM_RE.test(rawLine)) {
      inList = true
      inBlockquote = false
    } else if (BLOCKQUOTE_RE.test(rawLine)) {
      inBlockquote = true
      inList = false
    } else if (!INDENTED_RE.test(rawLine)) {
      inList = false
      inBlockquote = false
    }

    lastNonBlankEnd = lineEnd
    pos = nextPos
  }

  const tail = text.slice(blockStart)
  if (tail.length > 0 || blocks.length === 0) blocks.push(tail)
  return blocks
}
