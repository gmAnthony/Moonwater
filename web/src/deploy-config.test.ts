import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { describe, expect, it } from 'vitest';

const read = (path: string) => readFileSync(fileURLToPath(new URL(path, import.meta.url)), 'utf8');

function headersFromTxt(text: string): Record<string, string> {
  const out: Record<string, string> = {};
  for (const line of text.split('\n')) {
    const match = /^([A-Za-z-]+): (.+)$/.exec(line.trim());
    if (match) out[match[1]] = match[2];
  }
  return out;
}

describe('Vercel deploy config', () => {
  const vercel = JSON.parse(read('../vercel.json')) as {
    rewrites: { source: string; destination: string }[];
    headers: { source: string; headers: { key: string; value: string }[] }[];
  };

  it('sends the same security headers as deploy-headers.txt', () => {
    const expected = headersFromTxt(read('../deploy-headers.txt'));
    const sent = Object.fromEntries(vercel.headers[0].headers.map((item) => [item.key, item.value]));
    expect(sent).toEqual(expected);
  });

  it('serves index.html for client routes but not for catalog or build assets', () => {
    const rewrite = vercel.rewrites[0];
    expect(rewrite.destination).toBe('/index.html');
    // Vercel sources are path-to-regexp patterns; this one is also a valid JS regex.
    const pattern = new RegExp(`^${rewrite.source}$`);
    expect(pattern.test('/tools')).toBe(true);
    expect(pattern.test('/tools/moonwater.seq-stats/versions/0.1.0')).toBe(true);
    expect(pattern.test('/recipes')).toBe(true);
    expect(pattern.test('/catalog/snapshot.json')).toBe(false);
    expect(pattern.test('/assets/index.js')).toBe(false);
  });
});
