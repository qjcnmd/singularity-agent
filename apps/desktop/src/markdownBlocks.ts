function isSpaceOrTab(code: number): boolean {
  return code === 32 || code === 9
}

function isBlankLine(text: string, start: number, end: number): boolean {
  for (let i = start; i < end; i += 1) {
    if (!isSpaceOrTab(text.charCodeAt(i))) return false
  }
  return true
}

function isListItemLine(text: string, pos: number, end: number): boolean {
  if (pos >= end) return false
  const ch = text.charCodeAt(pos)
  let next = pos
  if (ch === 45 || ch === 42 || ch === 43) {
    next = pos + 1
  } else if (ch >= 48 && ch <= 57) {
    let digits = 0
    while (next < end && digits < 9) {
      const code = text.charCodeAt(next)
      if (code < 48 || code > 57) break
      next += 1
      digits += 1
    }
    if (digits === 0 || next >= end) return false
    const marker = text.charCodeAt(next)
    if (marker !== 46 && marker !== 41) return false
    next += 1
  } else {
    return false
  }
  return next === end || isSpaceOrTab(text.charCodeAt(next))
}

function isReferenceDef(text: string, pos: number, end: number): boolean {
  if (pos >= end || text.charCodeAt(pos) !== 91) return false
  const close = text.indexOf(']', pos + 1)
  return close > pos + 1 && close + 1 < end && text.charCodeAt(close + 1) === 58
}

function countRun(text: string, pos: number, end: number, charCode: number): number {
  let count = 0
  while (pos + count < end && text.charCodeAt(pos + count) === charCode) count += 1
  return count
}

function hasChar(text: string, start: number, end: number, charCode: number): boolean {
  for (let i = start; i < end; i += 1) {
    if (text.charCodeAt(i) === charCode) return true
  }
  return false
}

export function splitMarkdownBlocks(text: string): string[] {
  if (!text.includes('\n\n') && !text.includes('\r\n\r\n')) return [text]

  const blocks: string[] = []
  let blockStart = 0
  let fenceCode = 0
  let fenceLen = 0
  let mathFenceLen = 0
  let inList = false
  let inBlockquote = false
  let inIndentedCode = false
  let sawBlank = false
  let lastNonBlankEnd = 0

  let pos = 0
  const len = text.length
  while (pos < len) {
    let lineEnd = text.indexOf('\n', pos)
    const nextPos = lineEnd === -1 ? len : lineEnd + 1
    if (lineEnd === -1) lineEnd = len
    const contentEnd = lineEnd > pos && text.charCodeAt(lineEnd - 1) === 13 ? lineEnd - 1 : lineEnd

    let spaces = 0
    while (spaces < 3 && pos + spaces < contentEnd && text.charCodeAt(pos + spaces) === 32) spaces += 1
    const firstPos = pos + spaces
    const firstCode = firstPos < contentEnd ? text.charCodeAt(firstPos) : -1

    if (fenceCode !== 0) {
      if (firstCode === fenceCode) {
        const count = countRun(text, firstPos, contentEnd, fenceCode)
        if (count >= fenceLen && isBlankLine(text, firstPos + count, contentEnd)) {
          fenceCode = 0
          fenceLen = 0
        }
      }
      lastNonBlankEnd = lineEnd
      pos = nextPos
      continue
    }

    if (mathFenceLen > 0) {
      if (firstCode === 36) {
        const count = countRun(text, firstPos, contentEnd, 36)
        if (count >= mathFenceLen && isBlankLine(text, firstPos + count, contentEnd)) {
          mathFenceLen = 0
        }
      }
      lastNonBlankEnd = lineEnd
      pos = nextPos
      continue
    }

    if (firstPos === contentEnd || isBlankLine(text, firstPos, contentEnd)) {
      if (lastNonBlankEnd > blockStart) sawBlank = true
      pos = nextPos
      continue
    }

    if (firstCode === 91 && isReferenceDef(text, firstPos, contentEnd)) return [text]

    const c0 = text.charCodeAt(pos)
    const indented = c0 === 9 || (c0 === 32 && pos + 1 < contentEnd && text.charCodeAt(pos + 1) === 32)
    const indentedCode = c0 === 9 || (
      c0 === 32
      && pos + 3 < contentEnd
      && text.charCodeAt(pos + 1) === 32
      && text.charCodeAt(pos + 2) === 32
      && text.charCodeAt(pos + 3) === 32
    )
    const isList = isListItemLine(text, firstPos, contentEnd)
    const isQuote = firstCode === 62

    if (sawBlank) {
      const continuesList = inList && (indented || isList)
      const continuesQuote = inBlockquote && isQuote
      const continuesIndentedCode = inIndentedCode && indentedCode
      if (!continuesList && !continuesQuote && !continuesIndentedCode) {
        if (lastNonBlankEnd > blockStart) blocks.push(text.slice(blockStart, lastNonBlankEnd))
        blockStart = pos
        inList = false
        inBlockquote = false
        inIndentedCode = false
      }
      sawBlank = false
    }

    if (firstCode === 96 || firstCode === 126) {
      const count = countRun(text, firstPos, contentEnd, firstCode)
      if (count >= 3 && (firstCode === 126 || !hasChar(text, firstPos + count, contentEnd, 96))) {
        fenceCode = firstCode
        fenceLen = count
        inList = false
        inBlockquote = false
        inIndentedCode = false
        lastNonBlankEnd = lineEnd
        pos = nextPos
        continue
      }
    }

    if (firstCode === 36) {
      const count = countRun(text, firstPos, contentEnd, 36)
      if (count >= 2 && !hasChar(text, firstPos + count, contentEnd, 36)) {
        mathFenceLen = count
        inList = false
        inBlockquote = false
        inIndentedCode = false
        lastNonBlankEnd = lineEnd
        pos = nextPos
        continue
      }
    }

    if (isList) {
      inList = true
      inBlockquote = false
      inIndentedCode = false
    } else if (isQuote) {
      inBlockquote = true
      inList = false
      inIndentedCode = false
    } else if (!inList && !inBlockquote && indentedCode) {
      inIndentedCode = true
    } else if (!indented) {
      inList = false
      inBlockquote = false
      inIndentedCode = false
    }

    lastNonBlankEnd = lineEnd
    pos = nextPos
  }

  const tail = text.slice(blockStart)
  if (tail.length > 0 || blocks.length === 0) blocks.push(tail)
  return blocks
}
