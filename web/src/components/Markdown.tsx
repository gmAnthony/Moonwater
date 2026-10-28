import type { ReactNode } from 'react';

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
      blocks.push(<pre key={blocks.length} className="overflow-auto rounded-md bg-paper p-3 font-mono text-xs">{body.join('\n')}</pre>);
      continue;
    }
    if (line.startsWith('# ')) {
      blocks.push(<h3 key={blocks.length} className="text-base font-semibold text-navy">{line.slice(2)}</h3>);
      index += 1;
      continue;
    }
    if (line.startsWith('## ')) {
      blocks.push(<h3 key={blocks.length} className="text-base font-semibold text-navy">{line.slice(3)}</h3>);
      index += 1;
      continue;
    }
    if (line.startsWith('- ')) {
      const items: string[] = [];
      while (index < lines.length && (lines[index] ?? '').startsWith('- ')) {
        items.push((lines[index] ?? '').slice(2));
        index += 1;
      }
      blocks.push(<ul key={blocks.length} className="list-disc space-y-1 pl-5">{items.map((item) => <li key={item}>{inline(item)}</li>)}</ul>);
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
    ? <code key={index} className="font-mono text-xs">{part}</code>
    : <span key={index}>{part}</span>);
}
