import { useState } from 'react';
import type { ConfigSchema } from '../catalog/types.ts';
import { CodeBlock } from './design.tsx';
import { Checkbox } from './ui/checkbox.tsx';
import { Alert, AlertDescription, AlertTitle } from './ui/alert.tsx';
import { Input } from './ui/input.tsx';
import { NativeSelect } from './ui/native-select.tsx';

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
      <p className="text-sm text-muted-foreground">Scientific parameters come from the contract schema. Unsupported constructs stay visible and are not edited here.</p>
      <div className="grid items-start gap-x-4 gap-y-5 sm:grid-cols-2">
      {schema.fields.map((field) => {
        const id = `param-${field.name}`;
        if (field.kind === 'unsupported') {
          return (
            <Alert key={field.name} variant="warning" className="sm:col-span-2">
              <AlertTitle className="font-mono">{field.name}</AlertTitle>
              <AlertDescription className="text-foreground">
                <p>Unsupported {field.construct}. {field.note}</p>
                <CodeBlock className="w-full bg-background p-2">{JSON.stringify(field.default)}</CodeBlock>
              </AlertDescription>
            </Alert>
          );
        }
        if (field.kind === 'boolean') {
          return (
            <div key={field.name} className="flex h-9 items-center gap-2 sm:mt-[1.625rem]">
              <Checkbox
                id={id}
                checked={config[field.name] === true}
                onCheckedChange={(checked) => onChange({ ...config, [field.name]: checked === true })}
              />
              <label htmlFor={id} className="font-mono text-[0.8125rem]">{field.name}</label>
            </div>
          );
        }
        if (field.kind === 'enum') {
          return (
            <label key={field.name} className="grid content-start gap-1.5 font-mono text-[0.8125rem]" htmlFor={id}>
              {field.name}
              <NativeSelect
                id={id}
                value={enumValue(config[field.name])}
                onChange={(event) => onChange({ ...config, [field.name]: event.target.value })}
              >
                {field.values.map((value) => <option key={value} value={value}>{value}</option>)}
              </NativeSelect>
            </label>
          );
        }
        const draft = drafts[field.name];
        const rawValue = config[field.name];
        const shown = draft ?? (rawValue === undefined || rawValue === null ? '' : String(rawValue));
        return (
          <label key={field.name} className="grid content-start gap-1.5 font-mono text-[0.8125rem]" htmlFor={id}>
            {field.name}
            <Input
              id={id}
              className="font-mono"
              inputMode={field.kind === 'string' ? 'text' : 'numeric'}
              maxLength={field.kind === 'string' ? field.maxLength : undefined}
              placeholder={(field.kind === 'string' || field.kind === 'integer') && field.nullable ? 'none (null)' : undefined}
              value={shown}
              onChange={(event) => {
                const raw = event.target.value;
                if (field.kind === 'string') {
                  onChange({ ...config, [field.name]: field.nullable && raw === '' ? null : raw });
                  return;
                }
                if (field.kind === 'integer' && field.nullable && raw === '') {
                  const next = { ...drafts };
                  delete next[field.name];
                  setDrafts(next);
                  onInvalid(Object.keys(next).length > 0);
                  onChange({ ...config, [field.name]: null });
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
              <span className="font-sans text-xs text-muted-foreground">
                {field.kind === 'integer' && field.nullable
                  ? `Leave blank for null, or ${field.minimum} through ${field.maximum}.`
                  : `Allowed ${field.minimum} through ${field.maximum}.`}
              </span>
            ) : null}
          </label>
        );
      })}
      </div>
    </div>
  );
}

function enumValue(value: unknown): string {
  return typeof value === 'string' ? value : '';
}
