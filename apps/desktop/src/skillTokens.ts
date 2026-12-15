import type { SkillReference } from './protocol'

export type SkillTextSegment =
  | { type: 'text'; text: string; start: number; end: number }
  | { type: 'skill'; text: string; skill: SkillReference; start: number; end: number }

export function tokenizeSkillMessage(text: string, skills: readonly SkillReference[]): SkillTextSegment[] {
  if (text === '') return []
  if (skills.length === 0) return [{ type: 'text', text, start: 0, end: text.length }]

  const byName = new Map(skills.map(skill => [skill.name, skill]))
  const out: SkillTextSegment[] = []
  const pushText = (start: number, end: number) => {
    if (end <= start) return
    const prev = out.at(-1)
    if (prev?.type === 'text' && prev.end === start) {
      prev.end = end
      prev.text = text.slice(prev.start, end)
    } else {
      out.push({ type: 'text', text: text.slice(start, end), start, end })
    }
  }
  const pushSkill = (start: number, end: number, skill: SkillReference) => {
    out.push({ type: 'skill', text: text.slice(start, end), skill, start, end })
  }

  let fence: { marker: string; count: number } | null = null
  let lineStart = 0
  while (lineStart < text.length) {
    const nl = text.indexOf('\n', lineStart)
    const lineEnd = nl === -1 ? text.length : nl
    const nextLineStart = nl === -1 ? text.length : nl + 1
    const line = text.slice(lineStart, lineEnd)

    if (fence !== null) {
      const trimmed = line.replace(/^[ \t]+/, '')
      const count = countLeadingChar(trimmed, fence.marker)
      if (count >= fence.count && trimmed.slice(count).trim() === '') fence = null
      pushText(lineStart, nextLineStart)
      lineStart = nextLineStart
      continue
    }

    const opened = parseOpeningFence(line)
    if (opened !== null) {
      fence = opened
      pushText(lineStart, nextLineStart)
      lineStart = nextLineStart
      continue
    }

    scanLineWithSkills(line, lineStart, byName, pushText, pushSkill)
    if (nextLineStart > lineEnd) pushText(lineEnd, nextLineStart)
    lineStart = nextLineStart
  }

  return out
}

function countLeadingChar(text: string, ch: string, start = 0): number {
  let count = 0
  while (start + count < text.length && text[start + count] === ch) count++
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
    const run = countLeadingChar(line, '`', pos)
    if (run === ticks) return pos + run
    pos += run
  }
  return -1
}

function scanLineWithSkills(
  line: string,
  lineStart: number,
  byName: ReadonlyMap<string, SkillReference>,
  pushText: (start: number, end: number) => void,
  pushSkill: (start: number, end: number, skill: SkillReference) => void,
): void {
  let pos = 0
  let segStart = 0
  while (pos < line.length) {
    if (line[pos] !== '`') {
      pos++
      continue
    }
    const ticks = countLeadingChar(line, '`', pos)
    const closeEnd = findClosingBackticks(line, pos + ticks, ticks)
    if (closeEnd !== -1) {
      scanSegmentWithSkills(line.slice(segStart, pos), lineStart + segStart, segStart > 0, true, byName, pushText, pushSkill)
      pushText(lineStart + pos, lineStart + closeEnd)
      pos = closeEnd
      segStart = pos
    } else {
      pos += ticks
    }
  }
  scanSegmentWithSkills(line.slice(segStart), lineStart + segStart, segStart > 0, false, byName, pushText, pushSkill)
}

function scanSegmentWithSkills(
  segment: string,
  segmentOffset: number,
  attachedLeft: boolean,
  attachedRight: boolean,
  byName: ReadonlyMap<string, SkillReference>,
  pushText: (start: number, end: number) => void,
  pushSkill: (start: number, end: number, skill: SkillReference) => void,
): void {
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
  const firstPart = firstNonEmpty >= 0 ? parts[firstNonEmpty] : undefined
  const lastPart = lastNonEmpty >= 0 ? parts[lastNonEmpty] : undefined
  const skipFirst = attachedLeft && firstPart !== undefined && !/^\s/u.test(firstPart)
  const skipLast = attachedRight && lastPart !== undefined && !/^\s/u.test(lastPart)
  let offset = segmentOffset
  for (let i = 0; i < parts.length; i++) {
    const part = parts[i]
    if (part === undefined || part === '') continue
    const start = offset
    const end = start + part.length
    offset = end
    const attached = (skipFirst && i === firstNonEmpty) || (skipLast && i === lastNonEmpty)
    if (!attached && part.startsWith('/') && !/[/\\]/u.test(part.slice(1))) {
      const skill = byName.get(part.slice(1))
      if (skill !== undefined) {
        pushSkill(start, end, skill)
        continue
      }
    }
    pushText(start, end)
  }
}
