function isBlank(text: string, start: number, end: number): boolean {
  for (let i = start; i < end; i += 1) {
    const ch = text[i]
    if (ch !== ' ' && ch !== '\t') return false
  }
  return true
}

function isListItemLine(text: string, pos: number, end: number): boolean {
  const ch = text[pos]
  if (ch === undefined) return false
  let next = pos
  if (ch === '-' || ch === '*' || ch === '+') {
    next = pos + 1
  } else if (ch >= '0' && ch <= '9') {
    let digits = 0
    while (next < end && digits < 9) {
      const code = text[next]
      if (code === undefined || code < '0' || code > '9') break
      next += 1
      digits += 1
    }
    if (digits === 0 || (text[next] !== '.' && text[next] !== ')')) return false
    next += 1
  } else {
    return false
  }
  return next === end || text[next] === ' ' || text[next] === '\t'
}

function isReferenceDef(text: string, pos: number, end: number): boolean {
  for (let i = pos + 1; i + 1 < end; i += 1) {
    if (text[i] === ']') return i > pos + 1 && text[i + 1] === ':'
  }
  return false
}

function countRun(text: string, pos: number, end: number, ch: string): number {
  let count = 0
  while (pos + count < end && text[pos + count] === ch) count += 1
  return count
}

function hasCharInRange(text: string, start: number, end: number, ch: string): boolean {
  const idx = text.indexOf(ch, start)
  return idx !== -1 && idx < end
}

export function splitMarkdownBlocks(text: string): string[] {
  if (!text.includes('\n\n') && !text.includes('\r\n\r\n')) return [text]

  const blocks: string[] = []
  let blockStart = 0
  let fenceChar = ''
  let fenceLen = 0
  let inList = false
  let inBlockquote = false
  let inIndentedCode = false
  let sawBlank = false
  let lastNonBlankEnd = 0
  const len = text.length

  for (let pos = 0; pos < len;) {
    const nl = text.indexOf('\n', pos)
    const lineEnd = nl === -1 ? len : nl
    const nextPos = nl === -1 ? len : nl + 1
    const contentEnd = lineEnd > pos && text[lineEnd - 1] === '\r' ? lineEnd - 1 : lineEnd

    let spaces = 0
    while (spaces < 3 && pos + spaces < contentEnd && text[pos + spaces] === ' ') spaces += 1
    const firstPos = pos + spaces
    const first = firstPos < contentEnd ? text[firstPos] : ''

    if (fenceChar !== '') {
      if (first === fenceChar) {
        const count = countRun(text, firstPos, contentEnd, fenceChar)
        if (count >= fenceLen && isBlank(text, firstPos + count, contentEnd)) {
          fenceChar = ''
          fenceLen = 0
        }
      }
      lastNonBlankEnd = lineEnd
      pos = nextPos
      continue
    }

    if (firstPos === contentEnd || isBlank(text, firstPos, contentEnd)) {
      if (lastNonBlankEnd > blockStart) sawBlank = true
      pos = nextPos
      continue
    }

    if (first === '[' && isReferenceDef(text, firstPos, contentEnd)) return [text]

    const indented = text[pos] === '\t' || (text[pos] === ' ' && text[pos + 1] === ' ')
    const indentedCode = text[pos] === '\t' || text.startsWith('    ', pos)
    const isList = isListItemLine(text, firstPos, contentEnd)
    const isQuote = first === '>'

    if (sawBlank) {
      if (!(inList && (indented || isList)) && !(inBlockquote && isQuote) && !(inIndentedCode && indentedCode)) {
        if (lastNonBlankEnd > blockStart) blocks.push(text.slice(blockStart, lastNonBlankEnd))
        blockStart = pos
        inList = inBlockquote = inIndentedCode = false
      }
      sawBlank = false
    }

    if (first === '`' || first === '~' || first === '$') {
      const count = countRun(text, firstPos, contentEnd, first)
      const minLen = first === '$' ? 2 : 3
      const infoValid = first === '~' || !hasCharInRange(text, firstPos + count, contentEnd, first)
      if (count >= minLen && infoValid) {
        fenceChar = first
        fenceLen = count
        inList = inBlockquote = inIndentedCode = false
        lastNonBlankEnd = lineEnd
        pos = nextPos
        continue
      }
    }

    if (isList) { inList = true; inBlockquote = inIndentedCode = false }
    else if (isQuote) { inBlockquote = true; inList = inIndentedCode = false }
    else if (!inList && !inBlockquote && indentedCode) inIndentedCode = true
    else if (!indented) inList = inBlockquote = inIndentedCode = false

    lastNonBlankEnd = lineEnd
    pos = nextPos
  }

  const tail = text.slice(blockStart)
  if (tail.length > 0 || blocks.length === 0) blocks.push(tail)
  return blocks
}
