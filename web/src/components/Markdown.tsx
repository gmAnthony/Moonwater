import type { ReactNode } from 'react';
import { CodeBlock, InlineCode } from './design.tsx';

export function Markdown({ source }: { source: string }) {
  return <div className="space-y-3 text-sm leading-6">{parseMarkdown(source)}</div>;
}

function parseMarkdown(source: string): ReactNode[] {
  const lines = source.replaceAll('\r\n', '\n').split('\n');
  const blocks: ReactNode[] = [];
  let index = 0;
  while (index < lines.length) {
    const line = lines[index] ?? '';
    if (line.trim() === '') {
      index += 1;
      continue;
    }
    if (line.startsWith('```')) {
      const body: string[] = [];
      index += 1;
      while (index < lines.length && !lines[index].startsWith('```')) {
        body.push(lines[index] ?? '');
        index += 1;
      }
      index += 1;
      blocks.push(<CodeBlock key={blocks.length}>{body.join('\n')}</CodeBlock>);
      continue;
    }
    if (line.startsWith('# ')) {
      blocks.push(<h3 key={blocks.length} className="pt-2 text-base font-semibold tracking-tight">{line.slice(2)}</h3>);
      index += 1;
      continue;
    }
    if (line.startsWith('## ')) {
      blocks.push(<h3 key={blocks.length} className="pt-2 text-base font-semibold tracking-tight">{line.slice(3)}</h3>);
      index += 1;
      continue;
    }
    if (line.startsWith('- ')) {
      const items: string[] = [];
      while (index < lines.length && (lines[index] ?? '').startsWith('- ')) {
        items.push((lines[index] ?? '').slice(2));
        index += 1;
      }
      blocks.push(<ul key={blocks.length} className="list-disc space-y-1 pl-5 marker:text-muted-foreground">{items.map((item) => <li key={item}>{inline(item)}</li>)}</ul>);
      continue;
    }
    const paragraph: string[] = [];
    while (index < lines.length && (lines[index] ?? '').trim() !== '' && !isBlock(lines[index] ?? '')) {
      paragraph.push(lines[index] ?? '');
      index += 1;
    }
    blocks.push(<p key={blocks.length}>{inline(paragraph.join(' '))}</p>);
  }
  return blocks;
}

function isBlock(line: string): boolean {
  return line.startsWith('#') || line.startsWith('- ') || line.startsWith('```');
}

function inline(text: string): ReactNode[] {
  const parts = text.split('`');
  return parts.map((part, index) => index % 2 === 1
    ? <InlineCode key={index}>{part}</InlineCode>
    : <span key={index}>{bold(part)}</span>);
}

function bold(text: string): ReactNode[] {
  const parts = text.split('**');
  if (parts.length % 2 === 0) return [text];
  return parts.map((part, index) => index % 2 === 1
    ? <strong key={index} className="font-semibold">{part}</strong>
    : part);
}
