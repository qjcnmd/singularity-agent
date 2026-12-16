import type { BuiltinToolName } from './protocol'
import { parseTodos, todoSummary } from './todos'

export type ToolArgRecord = Record<string, unknown>

export type ToolIconKind =
  | 'terminal'
  | 'file'
  | 'edit'
  | 'search'
  | 'web'
  | 'skill'
  | 'todo'
  | 'mcp'
  | 'question'

export type ToolActivityCategory = 'ask' | 'edit' | 'read' | 'bash' | 'web' | 'other'

export interface ToolSpec {
  title?: string
  icon: ToolIconKind
  activityCategory: ToolActivityCategory
  mutatesWorkspace: boolean
  fileArg?: boolean
  openableFile?: boolean
  diffOutput?: boolean
  background?: boolean
  tracksLiveTasks?: boolean
  specialOutput?: 'command' | 'question' | 'todo'
  argument?: (input: ToolArgRecord) => string | null
  summary?: (input: ToolArgRecord) => string
}

const textField = (field: string) => (input: ToolArgRecord): string | null =>
  typeof input[field] === 'string' ? input[field] : null

function firstLine(text: string): string {
  return text.split(/\r?\n/, 1)[0]?.trim() ?? ''
}

function asRecord(value: unknown): ToolArgRecord {
  return typeof value === 'object' && value !== null ? value as ToolArgRecord : {}
}

export const TOOL_CATALOG: Record<BuiltinToolName, ToolSpec> = {
  bash: {
    title: '运行命令',
    icon: 'terminal',
    activityCategory: 'bash',
    mutatesWorkspace: true,
    background: true,
    tracksLiveTasks: true,
    specialOutput: 'command',
    argument: textField('command'),
    summary: input => {
      const description = typeof input.description === 'string' ? input.description.trim() : ''
      const command = typeof input.command === 'string' ? input.command : ''
      const taskAction = typeof input.task_action === 'string' ? input.task_action.trim() : ''
      return firstLine(description || command || taskAction)
    },
  },
  read: {
    title: '读取文件',
    icon: 'file',
    activityCategory: 'read',
    mutatesWorkspace: false,
    fileArg: true,
    openableFile: true,
    argument: textField('path'),
  },
  grep: {
    title: '搜索内容',
    icon: 'search',
    activityCategory: 'read',
    mutatesWorkspace: false,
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
    icon: 'search',
    activityCategory: 'read',
    mutatesWorkspace: false,
    argument: input => {
      const pattern = typeof input.pattern === 'string' ? input.pattern.trim() : ''
      const path = typeof input.path === 'string' ? input.path.trim() : ''
      if (pattern && path) return `${pattern} (${path})`
      return pattern || path || null
    },
  },
  edit: {
    title: '编辑文件',
    icon: 'edit',
    activityCategory: 'edit',
    mutatesWorkspace: true,
    fileArg: true,
    diffOutput: true,
    argument: textField('path'),
  },
  write: {
    title: '写入文件',
    icon: 'edit',
    activityCategory: 'edit',
    mutatesWorkspace: true,
    fileArg: true,
    diffOutput: true,
    argument: textField('path'),
  },
  web_search: {
    title: '联网搜索',
    icon: 'web',
    activityCategory: 'web',
    mutatesWorkspace: false,
    argument: textField('query'),
  },
  web_fetch: {
    title: '读取网页',
    icon: 'web',
    activityCategory: 'web',
    mutatesWorkspace: false,
    argument: textField('url'),
  },
  skill: {
    title: '读取技能',
    icon: 'skill',
    activityCategory: 'other',
    mutatesWorkspace: false,
    argument: textField('name'),
  },
  todo: {
    title: '待办',
    icon: 'todo',
    activityCategory: 'other',
    mutatesWorkspace: false,
    specialOutput: 'todo',
    summary: input => {
      const todos = parseTodos(input)
      return todos !== null ? todoSummary(todos) : ''
    },
  },
  ask_user_question: {
    title: '询问用户',
    icon: 'question',
    activityCategory: 'ask',
    mutatesWorkspace: false,
    specialOutput: 'question',
    summary: input => {
      const questions = input.questions
      const question = Array.isArray(questions) ? asRecord(questions[0]).question : undefined
      return typeof question === 'string' ? firstLine(question) : ''
    },
  },
  mcp_schema: {
    icon: 'mcp',
    activityCategory: 'other',
    mutatesWorkspace: false,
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
    icon: 'mcp',
    activityCategory: 'other',
    mutatesWorkspace: true,
    argument: input => {
      const server = typeof input.server === 'string' ? input.server.trim() : ''
      const tool = typeof input.tool === 'string' ? input.tool.trim() : ''
      if (server && tool) return `${server} / ${tool}`
      return tool || server || null
    },
  },
}

export function isBuiltinToolName(name: string): name is BuiltinToolName {
  return Object.prototype.hasOwnProperty.call(TOOL_CATALOG, name)
}

export function getToolSpec(name: string): ToolSpec | undefined {
  return isBuiltinToolName(name) ? TOOL_CATALOG[name] : undefined
}

export function toolTracksLiveTasks(name: string): boolean {
  return getToolSpec(name)?.tracksLiveTasks === true
}

export const MUTATING_TOOLS: ReadonlySet<string> = new Set(
  (Object.keys(TOOL_CATALOG) as BuiltinToolName[]).filter(name => TOOL_CATALOG[name].mutatesWorkspace),
)
