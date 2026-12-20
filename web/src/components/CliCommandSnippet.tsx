import { useState } from 'react';
import { Check, Copy, Terminal } from 'lucide-react';
import { Button } from './ui/button.tsx';
import { CodeBlock } from './design.tsx';
import { cn } from '../lib/utils.ts';

export function CliCommandSnippet({
  command,
  title = 'Equivalent CLI command',
  description = 'Reproduce this exact configuration locally with the native Moonwater CLI and emit a SHA-256 provenance receipt.',
  className,
}: {
  command: string;
  title?: string;
  description?: string;
  className?: string;
}) {
  const [copyState, setCopyState] = useState<'idle' | 'copied' | 'failed'>('idle');
  const [lastCommand, setLastCommand] = useState(command);
  if (lastCommand !== command) {
    setLastCommand(command);
    if (copyState !== 'idle') setCopyState('idle');
  }

  async function handleCopy() {
    try {
      await navigator.clipboard.writeText(command);
      setCopyState('copied');
    } catch {
      setCopyState('failed');
    }
  }

  return (
    <section
      data-testid="cli-command-snippet"
      className={cn('space-y-2 rounded-lg border bg-muted/20 p-4 print:hidden', className)}
    >
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="space-y-0.5">
          <h3 className="flex items-center gap-2 text-sm font-medium text-foreground">
            <Terminal className="size-4 text-muted-foreground" />
            {title}
          </h3>
          <p className="text-xs text-muted-foreground">{description}</p>
        </div>
        <Button
          type="button"
          variant="outline"
          size="sm"
          className="bg-background"
          onClick={() => void handleCopy()}
        >
          {copyState === 'copied' ? <Check /> : <Copy />}
          {copyState === 'copied' ? 'Copied CLI command' : 'Copy CLI command'}
        </Button>
      </div>
      {copyState === 'failed' ? (
        <p className="text-xs text-muted-foreground">
          Clipboard access was unavailable. Select and copy the command below manually.
        </p>
      ) : null}
      <CodeBlock
        aria-label="Equivalent CLI command"
        className="overflow-x-auto bg-background p-3 text-xs whitespace-pre-wrap break-all"
      >
        {command}
      </CodeBlock>
    </section>
  );
}
