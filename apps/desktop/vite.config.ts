import fs from 'node:fs'
import path from 'node:path'
import { defineConfig, type Plugin } from 'vite'
import react from '@vitejs/plugin-react'

function stripLegacyKatexFonts(): Plugin {
  return {
    name: 'strip-legacy-katex-fonts',
    generateBundle(_options, bundle) {
      for (const [fileName, output] of Object.entries(bundle)) {
        if (output.type !== 'asset') continue
        if (/\.(?:ttf|woff)$/i.test(fileName)) {
          delete bundle[fileName]
          continue
        }
        if (fileName.endsWith('.css') && typeof output.source === 'string') {
          output.source = output.source
            .replace(/,\s*url\([^)]+\.(?:woff|ttf)\)\s*format\((?:"|')?(?:woff|truetype)(?:"|')?\)/gi, '')
            .replace(/url\([^)]+\.(?:woff|ttf)\)\s*format\((?:"|')?(?:woff|truetype)(?:"|')?\)\s*,?/gi, '')
        }
      }
    },
  }
}

function stubElkjs(): Plugin {
  const virtualId = '\0virtual:elkjs-stub'
  return {
    name: 'stub-elkjs',
    enforce: 'pre',
    resolveId(source, importer) {
      if (importer && /^\.\/elk-[^/]+\.mjs$/.test(source) && /[\\/]mermaid[\\/]dist[\\/]chunks[\\/]mermaid\.core[\\/]/.test(importer)) {
        const dir = path.dirname(importer)
        const dagreChunk = fs.readdirSync(dir).find(name => /^dagre-[^/]+\.mjs$/.test(name))
        if (dagreChunk) return path.join(dir, dagreChunk)
      }
      if (source === 'elkjs' || source.startsWith('elkjs/')) return virtualId
      return null
    },
    load(id) {
      if (id === virtualId) {
        return 'export default class ELK { async layout() { throw new Error("ELK layout is not bundled") } }\n'
      }
      return null
    },
  }
}

export default defineConfig({
  base: './',
  plugins: [react(), stubElkjs(), stripLegacyKatexFonts()],
  worker: {
    format: 'es',
  },
  build: {
    target: 'es2023',
  },
})
