import { useLayoutEffect, useState } from 'react'
import { appStore, type AppState } from './appStore'
import type { SkillCatalog } from './protocol'
import { errorMessage } from './rpcClient'
import { workspaceKey } from './workspace'

export function inputTrigger(text: string, caret: number): { start: number; end: number; query: string } | null {
  for (let start = caret - 1; start >= 0; start--) {
    const marker = text[start]
    if (marker === undefined || /\s/u.test(marker)) break
    if (marker !== '/') continue
    const previous = text[start - 1]
    if (previous && !/\s/u.test(previous) || /[/\\]/u.test(text.slice(start + 1, caret))) continue
    return { start, end: caret, query: text.slice(start + 1, caret) }
  }
  return null
}

type SkillQuery =
  | { status: 'idle' }
  | { status: 'loading' }
  | { status: 'ready'; result: SkillCatalog }
  | { status: 'error'; message: string }

type QueryScope = Pick<AppState, 'selectedWorkspaceRoot' | 'selectedSessionId' | 'bootstrap'>

const SKILL_CACHE_TTL_MS = 30_000
const skillCache = new Map<string, { result: SkillCatalog; at: number }>()

export function invalidateSkillCandidates(workspaceRoot?: string): void {
  if (workspaceRoot === undefined) {
    skillCache.clear()
  } else {
    skillCache.delete(workspaceRoot)
    skillCache.delete(workspaceKey(workspaceRoot))
  }
}

appStore.onCacheInvalidate(invalidateSkillCandidates)

export function useSkillCandidates(enabled: boolean, scope: QueryScope) {
  const { selectedWorkspaceRoot, selectedSessionId, bootstrap } = scope
  const ready = bootstrap !== null
  const [skills, setSkills] = useState<SkillQuery>({ status: 'idle' })
  const [reload, setReload] = useState(0)
  useLayoutEffect(() => {
    if (!enabled || !ready || selectedWorkspaceRoot === null) {
      setSkills({ status: 'idle' })
      return
    }
    const cached = skillCache.get(selectedWorkspaceRoot)
    if (cached && performance.now() - cached.at < SKILL_CACHE_TTL_MS) {
      setSkills({ status: 'ready', result: cached.result })
      return
    }
    setSkills({ status: 'loading' })
    let active = true
    void appStore.transport.rpc('skills.list', { workspaceRoot: selectedWorkspaceRoot }).then(
      result => {
        skillCache.set(selectedWorkspaceRoot, { result, at: performance.now() })
        if (active) setSkills({ status: 'ready', result })
      },
      error => { if (active) setSkills({ status: 'error', message: errorMessage(error) }) },
    )
    return () => { active = false }
  }, [enabled, selectedSessionId, selectedWorkspaceRoot, ready, reload])
  return {
    ...skills,
    retry: () => {
      if (selectedWorkspaceRoot !== null) skillCache.delete(selectedWorkspaceRoot)
      setReload(value => value + 1)
    },
  }
}
