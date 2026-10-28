import { useState } from 'react';
import type { ConfigSchema } from '../catalog/types.ts';

export function ParameterForm({
  schema,
  config,
  resetKey,
  onChange,
  onInvalid,
}: {
  schema: ConfigSchema;
  config: Record<string, unknown>;
  resetKey: string;
  onChange: (config: Record<string, unknown>) => void;
  onInvalid: (invalid: boolean) => void;
}) {
  const [drafts, setDrafts] = useState<Record<string, string>>({});
  const [seenKey, setSeenKey] = useState(resetKey);
  if (seenKey !== resetKey) {
    setSeenKey(resetKey);
    setDrafts({});
  }

  return (
    <div className="space-y-4">
      <p className="text-sm text-muted">Scientific parameters come from the contract schema. Unsupported constructs stay visible and are not edited here.</p>
      {schema.fields.map((field) => {
        const id = `param-${field.name}`;
        if (field.kind === 'unsupported') {
          return (
            <div key={field.name} className="rounded-md border border-dashed border-line p-3">
              <p className="text-sm font-medium text-navy">{field.name}</p>
              <p className="text-sm text-warn">Unsupported {field.construct}. {field.note}</p>
              <pre className="mt-2 overflow-auto font-mono text-xs">{JSON.stringify(field.default)}</pre>
            </div>
          );
        }
        if (field.kind === 'boolean') {
          return (
            <label key={field.name} className="flex items-center gap-2 text-sm" htmlFor={id}>
              <input
                id={id}
                type="checkbox"
                checked={config[field.name] === true}
                onChange={(event) => onChange({ ...config, [field.name]: event.target.checked })}
              />
              {field.name}
            </label>
          );
        }
        if (field.kind === 'enum') {
          return (
            <label key={field.name} className="block text-sm font-medium text-navy" htmlFor={id}>
              {field.name}
              <select
                id={id}
                className="mt-1 w-full rounded-md border border-line bg-card px-2 py-1.5 text-sm font-normal"
                value={enumValue(config[field.name])}
                onChange={(event) => onChange({ ...config, [field.name]: event.target.value })}
              >
                {field.values.map((value) => <option key={value} value={value}>{value}</option>)}
              </select>
            </label>
          );
        }
        const draft = drafts[field.name];
        const shown = draft ?? (config[field.name] === undefined ? '' : String(config[field.name]));
        return (
          <label key={field.name} className="block text-sm font-medium text-navy" htmlFor={id}>
            {field.name}
            <input
              id={id}
              className="mt-1 w-full rounded-md border border-line bg-card px-2 py-1.5 font-mono text-sm font-normal"
              inputMode={field.kind === 'string' ? 'text' : 'numeric'}
              maxLength={field.kind === 'string' ? field.maxLength : undefined}
              value={shown}
              onChange={(event) => {
                const raw = event.target.value;
                if (field.kind === 'string') {
                  onChange({ ...config, [field.name]: raw });
                  return;
                }
                if (!/^\d+$/.test(raw)) {
                  const next = { ...drafts, [field.name]: raw };
                  setDrafts(next);
                  onInvalid(true);
                  return;
                }
                const next = { ...drafts };
                delete next[field.name];
                setDrafts(next);
                onInvalid(Object.keys(next).length > 0);
                onChange({ ...config, [field.name]: Number(raw) });
              }}
            />
            {field.kind === 'integer' || field.kind === 'number' ? (
              <span className="mt-1 block font-normal text-muted">Allowed {field.minimum} through {field.maximum}.</span>
            ) : null}
          </label>
        );
      })}
    </div>
  );
}

function enumValue(value: unknown): string {
  return typeof value === 'string' ? value : '';
}
