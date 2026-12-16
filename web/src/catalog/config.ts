import type { ConfigSchema, SchemaField } from './types.ts';

export function resolvedConfig(
  defaults: Record<string, unknown>,
  overlay: Record<string, unknown>,
): Record<string, unknown> {
  return { ...defaults, ...overlay };
}

export function configErrors(schema: ConfigSchema, config: unknown): string[] {
  if (!isRecord(config)) return ['Configuration must be an object.'];
  const errors: string[] = [];
  const known = new Set(schema.fields.map((field) => field.name));
  for (const key of Object.keys(config)) {
    if (!known.has(key)) errors.push(`Unknown field ${key}.`);
  }
  for (const field of schema.fields) {
    if (!(field.name in config)) {
      errors.push(`Missing field ${field.name}.`);
      continue;
    }
    errors.push(...fieldErrors(field, config[field.name]));
  }
  return errors;
}

function fieldErrors(field: SchemaField, value: unknown): string[] {
  switch (field.kind) {
    case 'enum':
      return typeof value === 'string' && field.values.includes(value)
        ? []
        : [`${field.name} must be one of ${field.values.join(', ')}.`];
    case 'boolean':
      return typeof value === 'boolean' ? [] : [`${field.name} must be a boolean.`];
    case 'integer':
      if (field.nullable && value === null) return [];
      return typeof value === 'number' && Number.isSafeInteger(value) && value >= field.minimum && value <= field.maximum
        ? []
        : [`${field.name} must be ${field.nullable ? 'null or ' : ''}an integer from ${field.minimum} through ${field.maximum}.`];
    case 'number':
      return typeof value === 'number' && Number.isFinite(value) && value >= field.minimum && value <= field.maximum
        ? []
        : [`${field.name} must be a number from ${field.minimum} through ${field.maximum}.`];
    case 'string':
      if (field.nullable && value === null) return [];
      return typeof value === 'string' && value.length >= field.minLength && value.length <= field.maxLength
        ? []
        : [`${field.name} must be ${field.nullable ? 'null or ' : ''}a string of ${field.minLength} to ${field.maxLength} characters.`];
    case 'unsupported':
      return value === undefined ? [`${field.name} is missing.`] : [];
  }
}

export function supportedFields(schema: ConfigSchema): SchemaField[] {
  return schema.fields.filter((field) => field.kind !== 'unsupported');
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}
