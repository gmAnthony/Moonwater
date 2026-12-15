import type { ComponentProps, ReactNode } from 'react';
import { Link } from 'react-router';
import type { Complexity } from '../catalog/types.ts';
import { Badge } from './ui/badge.tsx';
import { Tooltip, TooltipContent, TooltipTrigger } from './ui/tooltip.tsx';
import { cn } from '../lib/utils.ts';

const BADGE = {
  pass: 'success',
  fail: 'destructive',
  warn: 'warning',
  skip: 'muted',
  quiet: 'outline',
} as const;

export type BadgeKind = keyof typeof BADGE;

export function StatusBadge({ kind, children }: { kind: BadgeKind; children: string }) {
  return <Badge variant={BADGE[kind]}>{children}</Badge>;
}

export function Highlight({ text, query }: { text: string; query: string }) {
  const needle = query.trim();
  const index = needle ? text.toLowerCase().indexOf(needle.toLowerCase()) : -1;
  if (index < 0) return text;
  return (
    <>
      {text.slice(0, index)}
      <mark>{text.slice(index, index + needle.length)}</mark>
      {text.slice(index + needle.length)}
    </>
  );
}

export function PageHeader({ eyebrow, title, description, children }: { eyebrow?: ReactNode; title: ReactNode; description?: ReactNode; children?: ReactNode }) {
  return (
    <div className="space-y-2">
      {eyebrow ? <p className="font-mono text-xs text-muted-foreground">{eyebrow}</p> : null}
      <h1 className="text-3xl font-semibold tracking-tight">{title}</h1>
      {description ? <p className="max-w-2xl text-base text-muted-foreground">{description}</p> : null}
      {children}
    </div>
  );
}

export function SectionHeading({ id, children, className }: { id?: string; children: ReactNode; className?: string }) {
  return <h2 id={id} className={cn('text-base font-semibold tracking-tight', className)}>{children}</h2>;
}

export function Mono({ children, className }: { children: ReactNode; className?: string }) {
  return <span className={cn('font-mono text-[0.92em]', className)}>{children}</span>;
}

export function Hash({ value, className }: { value: string; className?: string }) {
  return <span className={cn('break-all font-mono text-xs text-muted-foreground', className)}>{value}</span>;
}

export function CodeBlock({ children, className, ...props }: ComponentProps<'pre'>) {
  return (
    <pre
      className={cn('overflow-auto rounded-lg border bg-muted/40 p-4 font-mono text-[0.8125rem] leading-relaxed text-foreground', className)}
      {...props}
    >
      {children}
    </pre>
  );
}

export function InlineCode({ children }: { children: ReactNode }) {
  return <code className="rounded bg-muted px-[0.3em] py-[0.15em] font-mono text-[0.88em]">{children}</code>;
}

export function Field({ label, htmlFor, children, hint }: { label: string; htmlFor: string; children: ReactNode; hint?: ReactNode }) {
  return (
    <div className="grid gap-1.5">
      <label htmlFor={htmlFor} className="text-xs font-medium text-muted-foreground">{label}</label>
      {children}
      {hint ? <p className="text-xs text-muted-foreground">{hint}</p> : null}
    </div>
  );
}

export function DefinitionList({ items }: { items: Array<[string, ReactNode]> }) {
  return (
    <dl className="grid grid-cols-[minmax(7rem,auto)_1fr] gap-x-4 gap-y-2 text-sm">
      {items.map(([term, value]) => (
        <div key={term} className="contents">
          <dt className="text-muted-foreground">{term}</dt>
          <dd className="min-w-0">{value}</dd>
        </div>
      ))}
    </dl>
  );
}

/** Plain-language complexity for the tools table; the tooltip gives the formulas and variables. */
export function ComplexitySummary({ complexity, to }: { complexity: Complexity | undefined; to: string }) {
  if (!complexity) return <span className="text-muted-foreground">Not published</span>;
  return (
    <Tooltip>
      <TooltipTrigger asChild>
        <Link
          to={to}
          className="rounded-sm text-sm text-muted-foreground underline decoration-border underline-offset-4 outline-none hover:text-foreground hover:decoration-foreground focus-visible:ring-[3px] focus-visible:ring-ring/50"
        >
          {complexity.summary}
        </Link>
      </TooltipTrigger>
      <TooltipContent>
        <div className="space-y-1.5">
          <p>
            Time <span className="font-mono">{complexity.time}</span> · Space <span className="font-mono">{complexity.space}</span>
          </p>
          <ul className="space-y-0.5 font-mono text-[0.7rem] opacity-80">
            {complexity.variables.map((item) => <li key={item}>{item}</li>)}
          </ul>
        </div>
      </TooltipContent>
    </Tooltip>
  );
}
