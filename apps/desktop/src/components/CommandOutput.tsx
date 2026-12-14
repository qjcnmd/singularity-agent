import { CopyButton } from './CopyButton'

export function CommandOutput({ command, output, duration }: { command: string; output: string; duration?: string }) {
  return <div className="command-output">
    <div className="command-output-header">
      <span>{duration ? `Bash · ${duration}` : 'Bash'}</span>
      <CopyButton text={output ? `${command}\n\n${output}` : command} label="复制命令与输出" />
    </div>
    <div className="terminal-command"><span aria-hidden="true">$</span><code>{command}</code></div>
    {output !== '' && <pre>{output}</pre>}
  </div>
}
