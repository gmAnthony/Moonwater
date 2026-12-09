import type { ReactNode } from 'react';
import { Link } from 'react-router';
import { CodeBlock, InlineCode } from './design.tsx';
import { type MarkdownDocDir, resolveMarkdownHref, slugifyHeading } from './markdown-helpers.ts';
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from './ui/table.tsx';

export function Markdown({
  source,
  variant = 'compact',
  docDir = '',
  skipFirstH1 = false,
}: {
  source: string;
  variant?: 'compact' | 'article';
  docDir?: MarkdownDocDir;
  skipFirstH1?: boolean;
}) {
  const className = variant === 'article'
    ? 'max-w-3xl space-y-4 text-[0.9375rem] leading-7 text-foreground/90'
    : 'space-y-3 text-sm leading-6';
  return <div className={className}>{parseMarkdown(source, variant, docDir, skipFirstH1)}</div>;
}

function parseMarkdown(
  source: string,
  variant: 'compact' | 'article',
  docDir: MarkdownDocDir,
  skipFirstH1: boolean,
): ReactNode[] {
  const lines = source.replaceAll('\r\n', '\n').split('\n');
  const blocks: ReactNode[] = [];
  let index = 0;
  let skippedH1 = false;

  while (index < lines.length) {
    const line = lines[index] ?? '';
    if (line.trim() === '') {
      index += 1;
      continue;
    }

    if (line.startsWith('```')) {
      const body: string[] = [];
      index += 1;
      while (index < lines.length && !(lines[index] ?? '').startsWith('```')) {
        body.push(lines[index] ?? '');
        index += 1;
      }
      index += 1;
      blocks.push(<CodeBlock key={blocks.length}>{body.join('\n')}</CodeBlock>);
      continue;
    }

    if (/^---+$/.test(line.trim())) {
      blocks.push(<hr key={blocks.length} className="my-6 border-border" />);
      index += 1;
      continue;
    }

    if (line.startsWith('# ')) {
      index += 1;
      if (skipFirstH1 && !skippedH1) {
        skippedH1 = true;
        continue;
      }
      const text = line.slice(2).trim();
      blocks.push(
        <h2 key={blocks.length} id={slugifyHeading(text)} className="pt-2 text-lg font-semibold tracking-tight">
          {renderInline(text, docDir)}
        </h2>,
      );
      continue;
    }

    if (line.startsWith('## ')) {
      const text = line.slice(3).trim();
      const cls = variant === 'article'
        ? 'scroll-mt-20 border-b pb-2 pt-6 text-xl font-semibold tracking-tight text-foreground'
        : 'scroll-mt-20 pt-2 text-base font-semibold tracking-tight';
      blocks.push(
        <h2 key={blocks.length} id={slugifyHeading(text)} className={cls}>
          {renderInline(text, docDir)}
        </h2>,
      );
      index += 1;
      continue;
    }

    if (line.startsWith('### ')) {
      const text = line.slice(4).trim();
      const cls = variant === 'article'
        ? 'scroll-mt-20 pt-4 text-base font-semibold tracking-tight text-foreground'
        : 'scroll-mt-20 pt-2 text-sm font-semibold tracking-tight';
      blocks.push(
        <h3 key={blocks.length} id={slugifyHeading(text)} className={cls}>
          {renderInline(text, docDir)}
        </h3>,
      );
      index += 1;
      continue;
    }

    if (line.startsWith('#### ')) {
      const text = line.slice(5).trim();
      blocks.push(
        <h4 key={blocks.length} id={slugifyHeading(text)} className="scroll-mt-20 pt-2 text-sm font-semibold tracking-tight text-foreground">
          {renderInline(text, docDir)}
        </h4>,
      );
      index += 1;
      continue;
    }

    if (line.startsWith('>')) {
      const quoteLines: string[] = [];
      while (index < lines.length && (lines[index] ?? '').startsWith('>')) {
        quoteLines.push((lines[index] ?? '').replace(/^>\s?/, ''));
        index += 1;
      }
      blocks.push(
        <blockquote
          key={blocks.length}
          className="rounded-r-md border-l-2 border-primary/40 bg-muted/40 px-4 py-3 text-sm leading-6 text-muted-foreground"
        >
          {renderInline(quoteLines.join(' ').trim(), docDir)}
        </blockquote>,
      );
      continue;
    }

    if (isTableStart(lines, index)) {
      const headers = splitTableRow(lines[index] ?? '');
      index += 2; // Skip header + separator line
      const rows: string[][] = [];
      while (index < lines.length && (lines[index] ?? '').trim().startsWith('|')) {
        rows.push(splitTableRow(lines[index] ?? ''));
        index += 1;
      }
      blocks.push(
        <div key={blocks.length} className="overflow-x-auto rounded-lg border">
          <Table>
            <TableHeader>
              <TableRow className="hover:bg-transparent">
                {headers.map((cell, ci) => (
                  <TableHead key={ci}>{renderInline(cell, docDir)}</TableHead>
                ))}
              </TableRow>
            </TableHeader>
            <TableBody>
              {rows.map((row, ri) => (
                <TableRow key={ri}>
                  {headers.map((_, ci) => (
                    <TableCell key={ci} className="align-top whitespace-normal">
                      {renderInline(row[ci] ?? '', docDir)}
                    </TableCell>
                  ))}
                </TableRow>
              ))}
            </TableBody>
          </Table>
        </div>,
      );
      continue;
    }

    if (isUnorderedItem(line)) {
      const items: string[] = [];
      while (index < lines.length && isUnorderedItem(lines[index] ?? '')) {
        const parts = [(lines[index] ?? '').replace(/^[-*]\s+/, '').trim()];
        index += 1;
        while (index < lines.length && isListContinuation(lines[index] ?? '')) {
          parts.push((lines[index] ?? '').trim());
          index += 1;
        }
        items.push(parts.join(' '));
      }
      blocks.push(
        <ul key={blocks.length} className="list-disc space-y-1.5 pl-5 marker:text-muted-foreground">
          {items.map((item, idx) => (
            <li key={idx}>{renderInline(item, docDir)}</li>
          ))}
        </ul>,
      );
      continue;
    }

    if (isOrderedItem(line)) {
      const items: { text: string; subItems: string[] }[] = [];
      while (index < lines.length && isOrderedItem(lines[index] ?? '')) {
        const parts = [(lines[index] ?? '').replace(/^\d+\.\s+/, '').trim()];
        const subItems: string[] = [];
        index += 1;
        while (index < lines.length) {
          const next = lines[index] ?? '';
          if (/^\s{2,}[-*]\s+/.test(next)) {
            const subParts = [next.replace(/^\s+[-*]\s+/, '').trim()];
            index += 1;
            while (index < lines.length && /^\s{4,}\S/.test(lines[index] ?? '') && !/^\s+[-*]\s+/.test(lines[index] ?? '')) {
              subParts.push((lines[index] ?? '').trim());
              index += 1;
            }
            subItems.push(subParts.join(' '));
          } else if (isListContinuation(next)) {
            parts.push(next.trim());
            index += 1;
          } else {
            break;
          }
        }
        items.push({ text: parts.join(' '), subItems });
      }
      blocks.push(
        <ol key={blocks.length} className="list-decimal space-y-2 pl-5 marker:text-muted-foreground">
          {items.map((item, idx) => (
            <li key={idx}>
              <span>{renderInline(item.text, docDir)}</span>
              {item.subItems.length > 0 ? (
                <ul className="mt-1.5 list-disc space-y-1 pl-5 marker:text-muted-foreground">
                  {item.subItems.map((sub, si) => (
                    <li key={si}>{renderInline(sub, docDir)}</li>
                  ))}
                </ul>
              ) : null}
            </li>
          ))}
        </ol>,
      );
      continue;
    }

    const paragraph: string[] = [];
    while (
      index < lines.length
      && (lines[index] ?? '').trim() !== ''
      && !isBlockStart(lines, index)
    ) {
      paragraph.push((lines[index] ?? '').trim());
      index += 1;
    }
    blocks.push(<p key={blocks.length}>{renderInline(paragraph.join(' '), docDir)}</p>);
  }
  return blocks;
}

function isUnorderedItem(line: string): boolean {
  return /^[-*]\s+/.test(line);
}

function isOrderedItem(line: string): boolean {
  return /^\d+\.\s+/.test(line);
}

function isListContinuation(line: string): boolean {
  return /^\s{2,}\S/.test(line) && !/^\s+[-*]\s+/.test(line) && !/^\s+\d+\.\s+/.test(line);
}

function isTableStart(lines: string[], index: number): boolean {
  const header = (lines[index] ?? '').trim();
  const sep = (lines[index + 1] ?? '').trim();
  if (!header.startsWith('|') || !sep.startsWith('|')) return false;
  return /^\|(?:\s*:?-{3,}:?\s*\|)+$/.test(sep);
}

function splitTableRow(line: string): string[] {
  const trimmed = line.trim().replace(/^\|/, '').replace(/\|$/, '');
  return trimmed.split('|').map((cell) => cell.trim());
}

function isBlockStart(lines: string[], index: number): boolean {
  const line = lines[index] ?? '';
  return (
    line.startsWith('#')
    || line.startsWith('```')
    || line.startsWith('>')
    || /^---+$/.test(line.trim())
    || isUnorderedItem(line)
    || isOrderedItem(line)
    || isTableStart(lines, index)
  );
}

function renderInline(text: string, docDir: MarkdownDocDir): ReactNode[] {
  // Split inline code spans first so link/bold/italic syntax inside `code` stays literal.
  const segments = text.split('`');
  const out: ReactNode[] = [];
  for (let i = 0; i < segments.length; i += 1) {
    const seg = segments[i] ?? '';
    if (i % 2 === 1) {
      out.push(<InlineCode key={`code-${i}`}>{seg}</InlineCode>);
    } else if (seg) {
      out.push(<span key={`txt-${i}`}>{renderLinksAndEmphasis(seg, docDir, `s${i}`)}</span>);
    }
  }
  return out;
}

function renderLinksAndEmphasis(text: string, docDir: MarkdownDocDir, keyPrefix: string): ReactNode[] {
  const linkRe = /\[([^\]]+)\]\(([^)]+)\)/g;
  const out: ReactNode[] = [];
  let lastIndex = 0;
  let match: RegExpExecArray | null;
  let partIdx = 0;

  while ((match = linkRe.exec(text)) !== null) {
    if (match.index > lastIndex) {
      out.push(...renderEmphasis(text.slice(lastIndex, match.index), `${keyPrefix}-e${partIdx}`));
      partIdx += 1;
    }
    const label = match[1] ?? '';
    const rawHref = match[2] ?? '';
    const resolved = resolveMarkdownHref(rawHref, docDir);
    if (!resolved) {
      out.push(...renderEmphasis(label, `${keyPrefix}-l${partIdx}`));
    } else if (resolved.kind === 'route') {
      out.push(
        <Link
          key={`${keyPrefix}-r${partIdx}`}
          to={resolved.to}
          className="underline decoration-muted-foreground/50 underline-offset-4 hover:text-foreground hover:decoration-foreground"
        >
          {renderEmphasis(label, `${keyPrefix}-rl${partIdx}`)}
        </Link>,
      );
    } else if (resolved.kind === 'anchor') {
      out.push(
        <a
          key={`${keyPrefix}-a${partIdx}`}
          href={resolved.href}
          className="underline decoration-muted-foreground/50 underline-offset-4 hover:text-foreground hover:decoration-foreground"
        >
          {renderEmphasis(label, `${keyPrefix}-al${partIdx}`)}
        </a>,
      );
    } else {
      out.push(
        <a
          key={`${keyPrefix}-x${partIdx}`}
          href={resolved.href}
          target="_blank"
          rel="noopener noreferrer"
          className="underline decoration-muted-foreground/50 underline-offset-4 hover:text-foreground hover:decoration-foreground"
        >
          {renderEmphasis(label, `${keyPrefix}-xl${partIdx}`)}
        </a>,
      );
    }
    lastIndex = match.index + match[0].length;
    partIdx += 1;
  }

  if (lastIndex < text.length) {
    out.push(...renderEmphasis(text.slice(lastIndex), `${keyPrefix}-tail`));
  }
  return out;
}

function renderEmphasis(text: string, keyPrefix: string): ReactNode[] {
  const boldParts = text.split('**');
  if (boldParts.length % 2 === 0) return renderItalic(text, keyPrefix);
  const out: ReactNode[] = [];
  for (let i = 0; i < boldParts.length; i += 1) {
    const part = boldParts[i] ?? '';
    if (!part) continue;
    if (i % 2 === 1) {
      out.push(
        <strong key={`${keyPrefix}-b${i}`} className="font-semibold text-foreground">
          {renderItalic(part, `${keyPrefix}-bi${i}`)}
        </strong>,
      );
    } else {
      out.push(...renderItalic(part, `${keyPrefix}-n${i}`));
    }
  }
  return out;
}

function renderItalic(text: string, keyPrefix: string): ReactNode[] {
  const parts = text.split('*');
  if (parts.length % 2 === 0 || parts.length === 1) return [text];
  return parts.map((part, i) =>
    i % 2 === 1 ? <em key={`${keyPrefix}-i${i}`}>{part}</em> : part,
  );
}
