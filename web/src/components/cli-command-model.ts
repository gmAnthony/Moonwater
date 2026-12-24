import { canonicalJson } from '../catalog/hash.ts';

const SAFE_BARE_TOKEN = /^[A-Za-z0-9._/:@%=,+-]+$/;

/**
 * Quote a token safely for POSIX shells using single quotes (`'` -> `'\''`).
 * Safe alphanumeric/path tokens stay unquoted unless `forceQuote` is true.
 */
export function shellQuote(value: string, forceQuote = false): string {
  if (!forceQuote && value.length > 0 && SAFE_BARE_TOKEN.test(value)) {
    return value;
  }
  return `'${value.replaceAll("'", "'\\''")}'`;
}

export type ToolCliCommandParams = {
  toolId: string;
  version: string;
  config: Record<string, unknown>;
  inputFilename?: string;
  inputPorts?: Record<string, string | readonly string[]>;
  decompressGzip?: boolean;
  decompressPorts?: string[];
  outputFilename?: string;
  receiptFilename?: string;
};

export function buildToolCliCommand(params: ToolCliCommandParams): string {
  const parts: string[] = [
    'moonwater',
    'run',
    shellQuote(`${params.toolId}@${params.version}`),
    '--config',
    shellQuote(canonicalJson(params.config), true),
  ];

  const portEntries = params.inputPorts
    ? Object.entries(params.inputPorts).sort(([left], [right]) => left.localeCompare(right))
    : [];

  if (portEntries.length > 0) {
    for (const [port, value] of portEntries) {
      if (Array.isArray(value)) {
        for (const filename of value) {
          parts.push('--input-port', shellQuote(`${port}=${filename}`));
        }
      } else {
        parts.push('--input-port', shellQuote(`${port}=${value}`));
      }
    }
    const decompressPorts = [...new Set((params.decompressPorts ?? []).filter((port) => port.length > 0))].sort();
    for (const port of decompressPorts) {
      parts.push('--decompress-port', shellQuote(`${port}=gzip`));
    }
  } else {
    if (params.inputFilename) {
      parts.push('--input', shellQuote(params.inputFilename));
    }
    if (params.decompressGzip) {
      parts.push('--decompress', 'gzip');
    } else if (params.decompressPorts && params.decompressPorts.length > 0) {
      const decompressPorts = [...new Set(params.decompressPorts.filter((port) => port.length > 0))].sort();
      for (const port of decompressPorts) {
        parts.push('--decompress-port', shellQuote(`${port}=gzip`));
      }
    }
  }

  const output = params.outputFilename ?? `${params.toolId}.out`;
  const receipt = params.receiptFilename ?? 'receipt.json';
  parts.push('--output', shellQuote(output));
  parts.push('--receipt', shellQuote(receipt));
  return parts.join(' ');
}

export type RecipeCliCommandParams = {
  recipeId: string;
  recipeFilename?: string;
  inputFilename?: string;
  inputPorts?: Record<string, string | readonly string[]>;
  decompressGzip?: boolean;
  decompressPorts?: string[];
  outputFilename?: string;
  outputPorts?: Record<string, string>;
  receiptFilename?: string;
};

export function buildRecipeCliCommand(params: RecipeCliCommandParams): string {
  const recipeFile = params.recipeFilename ?? `${params.recipeId}.json`;
  const parts: string[] = [
    'moonwater',
    'run-recipe',
    shellQuote(recipeFile),
  ];

  const portEntries = params.inputPorts
    ? Object.entries(params.inputPorts).sort(([left], [right]) => left.localeCompare(right))
    : [];

  if (portEntries.length > 0) {
    for (const [port, value] of portEntries) {
      if (Array.isArray(value)) {
        for (const filename of value) {
          parts.push('--input-port', shellQuote(`${port}=${filename}`));
        }
      } else {
        parts.push('--input-port', shellQuote(`${port}=${value}`));
      }
    }
    const decompressPorts = [...new Set((params.decompressPorts ?? []).filter((port) => port.length > 0))].sort();
    for (const port of decompressPorts) {
      parts.push('--decompress-port', shellQuote(`${port}=gzip`));
    }
  } else {
    if (params.inputFilename) {
      parts.push('--input', shellQuote(params.inputFilename));
    }
    if (params.decompressGzip) {
      parts.push('--decompress', 'gzip');
    } else if (params.decompressPorts && params.decompressPorts.length > 0) {
      const decompressPorts = [...new Set(params.decompressPorts.filter((port) => port.length > 0))].sort();
      for (const port of decompressPorts) {
        parts.push('--decompress-port', shellQuote(`${port}=gzip`));
      }
    }
  }

  const outputPortEntries = params.outputPorts
    ? Object.entries(params.outputPorts).sort(([left], [right]) => left.localeCompare(right))
    : [];
  if (outputPortEntries.length > 0) {
    for (const [port, filename] of outputPortEntries) {
      parts.push('--output-port', shellQuote(`${port}=${filename}`));
    }
  } else {
    const output = params.outputFilename ?? `${params.recipeId}.out`;
    parts.push('--output', shellQuote(output));
  }
  const receipt = params.receiptFilename ?? 'receipt.json';
  parts.push('--receipt', shellQuote(receipt));
  return parts.join(' ');
}
