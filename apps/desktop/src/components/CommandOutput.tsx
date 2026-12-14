import { CopyButton } from './CopyButton'

export function CommandOutput({ command, output, duration }: { command: string; output: string; duration?: string }) {
  return <div className="command-output">
    <div className="terminal-command">
      <span aria-hidden="true">$</span>
      <code>{command}</code>
      <span className="command-output-actions">
        {duration && <span className="command-output-duration">{duration}</span>}
        <CopyButton text={output ? `${command}\n\n${output}` : command} label="复制命令与输出" iconOnly />
      </span>
    </div>
    {output !== '' && <pre>{output}</pre>}
  </div>
}
