import { StrictMode } from 'react'
import { createRoot } from 'react-dom/client'
import { App } from './app'
import { appStore } from './appStore'
import { desktopBridge } from './desktopBridge'
import { ErrorBoundary } from './components/ErrorBoundary'
import { applyCssSprings } from './motion'
import { APP_NAME } from './identity'
import './styles/tokens.css'
import './styles/app.css'

const root = document.getElementById('root')
if (root === null) {
  throw new Error(`${APP_NAME} app root is missing`)
}

document.documentElement.dataset.theme = appStore.getSnapshot().theme
applyCssSprings()
appStore.start()
window.addEventListener('keydown', event => {
  if (!event.ctrlKey || event.altKey || event.shiftKey || event.metaKey || event.key.toLowerCase() !== 'r') return
  event.preventDefault()
  if (!event.repeat) void desktopBridge.reload()
})
window.addEventListener('contextmenu', event => {
  const target = event.target instanceof Element ? event.target : null
  if (target?.closest('input, textarea, [contenteditable="true"]')) return
  const selection = window.getSelection()
  if (selection && !selection.isCollapsed && selection.toString().trim() !== '') return
  event.preventDefault()
})

createRoot(root).render(
  <StrictMode>
    <ErrorBoundary>
      <App />
    </ErrorBoundary>
  </StrictMode>,
)
