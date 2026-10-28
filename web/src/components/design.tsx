const BADGE = {
  pass: 'mw-badge mw-badge-pass',
  fail: 'mw-badge mw-badge-fail',
  warn: 'mw-badge mw-badge-warn',
  skip: 'mw-badge mw-badge-skip',
  quiet: 'mw-badge mw-badge-quiet',
} as const;

export type BadgeKind = keyof typeof BADGE;

export function StatusBadge({ kind, children }: { kind: BadgeKind; children: string }) {
  return <span className={BADGE[kind]}>{children}</span>;
}

export function Highlight({ text, query }: { text: string; query: string }) {
  const needle = query.trim();
  const index = needle ? text.toLowerCase().indexOf(needle.toLowerCase()) : -1;
  if (index < 0) return text;
  return (
    <>
      {text.slice(0, index)}
      <mark className="mw-hit">{text.slice(index, index + needle.length)}</mark>
      {text.slice(index + needle.length)}
    </>
  );
}

export function ThemeSelect() {
  return (
    <div>
      <label className="mw-label" htmlFor="color-theme">Theme</label>
      <select
        id="color-theme"
        className="mw-field mw-theme"
        defaultValue="day"
        onChange={(event) => {
          document.documentElement.dataset.theme = event.target.value === 'night' ? 'night' : 'day';
        }}
      >
        <option value="day">Day — ink on paper</option>
        <option value="night">Night — moonlight on ink</option>
      </select>
    </div>
  );
}
