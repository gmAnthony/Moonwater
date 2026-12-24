/**
 * ADR-0008 / ADR-0011 Deterministic Provenance Receipts (`schemaVersion: "1"`).
 *
 * Byte-for-byte compatible with `moonwater run ... --receipt`,
 * `moonwater run-recipe ... --receipt`, and `moonwater verify-receipt`.
 *
 * License: MIT OR Apache-2.0
 */

import { canonicalJson, isDigest } from './canonical.js';

export const RECEIPT_SCHEMA_VERSION = '1' as const;
export const MOONWATER_VERSION = '1.7.0';

export type ReceiptDecompressCodec = 'gzip' | Record<string, 'gzip'> | null;

export type StreamDigest = {
  bytes: number;
  sha256: string;
};

export type ReceiptDigest = StreamDigest;

export type ToolReceipt = {
  config: Record<string, unknown>;
  decompress: ReceiptDecompressCodec;
  inputs: Record<string, StreamDigest>;
  kind: 'tool';
  moonwaterVersion: string;
  output: StreamDigest;
  schemaVersion: typeof RECEIPT_SCHEMA_VERSION;
  tool: {
    id: string;
    version: string;
  };
};

export type RecipeReceipt = {
  decompress: ReceiptDecompressCodec;
  inputs: Record<string, StreamDigest>;
  kind: 'recipe';
  moonwaterVersion: string;
  output?: StreamDigest;
  outputs?: Record<string, StreamDigest>;
  recipe: {
    id: string;
    sha256: string;
    version: string;
  };
  schemaVersion: typeof RECEIPT_SCHEMA_VERSION;
};

export type BuildRecipeReceiptParams = {
  recipe: {
    id: string;
    version: string;
    sha256: string;
  };
  decompress: ReceiptDecompressCodec;
  inputs: Record<string, StreamDigest>;
  output?: StreamDigest;
  outputs?: Record<string, StreamDigest>;
  moonwaterVersion?: string;
};

export type BuildToolReceiptParams = {
  tool: {
    id: string;
    version: string;
  };
  config: Record<string, unknown>;
  decompress: ReceiptDecompressCodec;
  inputs: Record<string, StreamDigest>;
  output: StreamDigest;
  moonwaterVersion?: string;
};

export type ParseReceiptResult =
  | { ok: true; receipt: ToolReceipt }
  | { ok: false; error: string };

export type ReceiptVerificationContext = {
  tool?: {
    id: string;
    version: string;
  };
  config?: Record<string, unknown>;
  decompress?: ReceiptDecompressCodec;
};

export type ReceiptVerificationResult = {
  verified: boolean;
  inputMatch: boolean;
  recomputedMatch: boolean;
  outputMatch: boolean | null;
  mismatches: string[];
};

const TOOL_RECEIPT_KEYS = new Set([
  'config',
  'decompress',
  'inputs',
  'kind',
  'moonwaterVersion',
  'output',
  'schemaVersion',
  'tool',
]);

const TOOL_REF_KEYS = new Set(['id', 'version']);
const STREAM_DIGEST_KEYS = new Set(['bytes', 'sha256']);

function isPlainObject(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

function isNonNegativeSafeInteger(value: unknown): value is number {
  return typeof value === 'number' && Number.isSafeInteger(value) && value >= 0;
}

function validateReceiptDecompress(
  value: unknown,
  allowedPorts?: Set<string>,
): { ok: true; value: ReceiptDecompressCodec } | { ok: false; error: string } {
  if (value === null || value === 'gzip') {
    return { ok: true, value };
  }
  if (isPlainObject(value)) {
    const keys = Object.keys(value).sort();
    if (keys.length === 0) {
      return {
        ok: false,
        error: 'Receipt `decompress` port map must be non-empty (use `null` when no ports are decompressed).',
      };
    }
    const normalized: Record<string, 'gzip'> = {};
    for (const port of keys) {
      if (port.length === 0) {
        return { ok: false, error: 'Receipt `decompress` port name must be non-empty.' };
      }
      if (allowedPorts && !allowedPorts.has(port)) {
        return {
          ok: false,
          error: `Receipt \`decompress\` references unknown input port \`${port}\`.`,
        };
      }
      const codec = value[port];
      if (codec !== 'gzip') {
        return {
          ok: false,
          error: `Unsupported receipt decompress codec \`${String(codec)}\` for port \`${port}\` (expected \`"gzip"\`).`,
        };
      }
      normalized[port] = 'gzip';
    }
    return { ok: true, value: normalized };
  }
  return {
    ok: false,
    error: 'Receipt `decompress` must be `"gzip"`, a non-empty port-to-`"gzip"` object, or `null`.',
  };
}

function validateStreamDigest(
  value: unknown,
  context: string,
): { ok: true; digest: StreamDigest } | { ok: false; error: string } {
  if (!isPlainObject(value)) {
    return { ok: false, error: `Receipt \`${context}\` must be a JSON object.` };
  }
  for (const key of Object.keys(value)) {
    if (!STREAM_DIGEST_KEYS.has(key)) {
      return { ok: false, error: `Unexpected key \`${key}\` in receipt \`${context}\`.` };
    }
  }
  if (!isNonNegativeSafeInteger(value.bytes)) {
    return { ok: false, error: `Receipt \`${context}.bytes\` must be a non-negative integer.` };
  }
  if (typeof value.sha256 !== 'string' || !isDigest(value.sha256)) {
    return { ok: false, error: `Receipt \`${context}.sha256\` must be 64 lowercase hexadecimal characters.` };
  }
  return { ok: true, digest: { bytes: value.bytes, sha256: value.sha256 } };
}

/**
 * Construct a canonical ADR-0008 `schemaVersion: "1"` tool provenance receipt JSON string
 * (lexicographically sorted keys, compact JSON, trailing `\n`, zero timestamps/paths/hostnames).
 *
 * Byte-for-byte compatible with `moonwater run ... --receipt` (`crates/cli/src/receipt.rs`).
 */
export function buildToolReceipt(params: BuildToolReceiptParams): string {
  const moonwaterVersion = params.moonwaterVersion ?? MOONWATER_VERSION;
  if (!params.tool.id || !params.tool.version) {
    throw new Error('Receipt tool `id` and `version` must be non-empty.');
  }
  if (!moonwaterVersion) {
    throw new Error('Receipt `moonwaterVersion` must be non-empty.');
  }
  if (!isPlainObject(params.config)) {
    throw new Error('Receipt `config` must be a JSON object.');
  }

  const portNames = Object.keys(params.inputs).sort();
  if (portNames.length === 0) {
    throw new Error('Receipt `inputs` must contain at least one port digest.');
  }
  const checkedDecompress = validateReceiptDecompress(params.decompress, new Set(portNames));
  if (!checkedDecompress.ok) {
    throw new Error(checkedDecompress.error);
  }
  const normalizedInputs: Record<string, StreamDigest> = {};
  for (const portName of portNames) {
    if (!portName) {
      throw new Error('Receipt input port name must be non-empty.');
    }
    const checked = validateStreamDigest(params.inputs[portName], `inputs.${portName}`);
    if (!checked.ok) throw new Error(checked.error);
    normalizedInputs[portName] = checked.digest;
  }

  const checkedOutput = validateStreamDigest(params.output, 'output');
  if (!checkedOutput.ok) throw new Error(checkedOutput.error);

  const receipt: ToolReceipt = {
    config: params.config,
    decompress: checkedDecompress.value,
    inputs: normalizedInputs,
    kind: 'tool',
    moonwaterVersion,
    output: checkedOutput.digest,
    schemaVersion: RECEIPT_SCHEMA_VERSION,
    tool: {
      id: params.tool.id,
      version: params.tool.version,
    },
  };

  return `${canonicalJson(receipt)}\n`;
}

/**
 * Construct a canonical ADR-0008 `schemaVersion: "1"` recipe provenance receipt JSON string
 * (single-input `"input"` or multi-input named port digests, ADR-0011).
 *
 * Byte-for-byte compatible with `moonwater run-recipe ... --receipt` and
 * `moonwater verify-receipt ... --recipe`.
 */
export function buildRecipeReceipt(params: BuildRecipeReceiptParams): string {
  const moonwaterVersion = params.moonwaterVersion ?? MOONWATER_VERSION;
  if (!params.recipe.id || !params.recipe.version) {
    throw new Error('Receipt recipe `id` and `version` must be non-empty.');
  }
  if (!isDigest(params.recipe.sha256)) {
    throw new Error('Receipt `recipe.sha256` must be 64 lowercase hexadecimal characters.');
  }
  if (!moonwaterVersion) {
    throw new Error('Receipt `moonwaterVersion` must be non-empty.');
  }
  const portNames = Object.keys(params.inputs).sort();
  if (portNames.length === 0) {
    throw new Error('Receipt `inputs` must contain at least one port digest.');
  }
  const checkedDecompress = validateReceiptDecompress(params.decompress, new Set(portNames));
  if (!checkedDecompress.ok) {
    throw new Error(checkedDecompress.error);
  }
  const normalizedInputs: Record<string, StreamDigest> = {};
  for (const portName of portNames) {
    if (!portName) {
      throw new Error('Receipt input port name must be non-empty.');
    }
    const checked = validateStreamDigest(params.inputs[portName], `inputs.${portName}`);
    if (!checked.ok) throw new Error(checked.error);
    normalizedInputs[portName] = checked.digest;
  }

  const hasOutput = params.output !== undefined;
  const hasOutputs = params.outputs !== undefined;
  if (hasOutput === hasOutputs) {
    throw new Error('Recipe receipt requires exactly one of `output` or `outputs`.');
  }

  let receipt: RecipeReceipt;
  if (params.outputs !== undefined) {
    const outPortNames = Object.keys(params.outputs).sort();
    if (outPortNames.length === 0) {
      throw new Error('Receipt `outputs` must contain at least one named output digest.');
    }
    const normalizedOutputs: Record<string, StreamDigest> = {};
    for (const outPort of outPortNames) {
      if (!outPort) {
        throw new Error('Receipt output port name must be non-empty.');
      }
      const checked = validateStreamDigest(params.outputs[outPort], `outputs.${outPort}`);
      if (!checked.ok) throw new Error(checked.error);
      normalizedOutputs[outPort] = checked.digest;
    }
    receipt = {
      decompress: checkedDecompress.value,
      inputs: normalizedInputs,
      kind: 'recipe',
      moonwaterVersion,
      outputs: normalizedOutputs,
      recipe: {
        id: params.recipe.id,
        sha256: params.recipe.sha256,
        version: params.recipe.version,
      },
      schemaVersion: RECEIPT_SCHEMA_VERSION,
    };
  } else {
    const checkedOutput = validateStreamDigest(params.output, 'output');
    if (!checkedOutput.ok) throw new Error(checkedOutput.error);
    receipt = {
      decompress: checkedDecompress.value,
      inputs: normalizedInputs,
      kind: 'recipe',
      moonwaterVersion,
      output: checkedOutput.digest,
      recipe: {
        id: params.recipe.id,
        sha256: params.recipe.sha256,
        version: params.recipe.version,
      },
      schemaVersion: RECEIPT_SCHEMA_VERSION,
    };
  }

  return `${canonicalJson(receipt)}\n`;
}

/**
 * Strictly parse and validate an ADR-0008 `schemaVersion: "1"` tool provenance receipt JSON.
 *
 * Rejects malformed JSON, unsupported schema versions or kinds, uppercase/short SHA-256 digests,
 * negative/fractional byte counts, and unexpected metadata fields (e.g. timestamps or file paths).
 */
export function parseReceiptJson(text: string): ParseReceiptResult {
  let raw: unknown;
  try {
    raw = JSON.parse(text);
  } catch (error) {
    const detail = error instanceof Error ? error.message : 'Malformed JSON.';
    return { ok: false, error: `Receipt is not valid JSON: ${detail}` };
  }

  if (!isPlainObject(raw)) {
    return { ok: false, error: 'Receipt root must be a JSON object.' };
  }

  if (typeof raw.schemaVersion !== 'string' || raw.schemaVersion.length === 0) {
    return { ok: false, error: 'Receipt missing string field `schemaVersion`.' };
  }
  if (raw.schemaVersion !== RECEIPT_SCHEMA_VERSION) {
    return {
      ok: false,
      error: `Unsupported receipt schemaVersion \`${raw.schemaVersion}\` (expected \`${RECEIPT_SCHEMA_VERSION}\`).`,
    };
  }

  if (typeof raw.moonwaterVersion !== 'string' || raw.moonwaterVersion.length === 0) {
    return { ok: false, error: 'Receipt missing non-empty string field `moonwaterVersion`.' };
  }

  if (typeof raw.kind !== 'string' || raw.kind.length === 0) {
    return { ok: false, error: 'Receipt missing string field `kind`.' };
  }
  if (raw.kind !== 'tool') {
    return {
      ok: false,
      error: raw.kind === 'recipe'
        ? 'Recipe receipts (`kind: "recipe"`) cannot be verified on a single-tool page; use `moonwater verify-receipt --recipe`.'
        : `Unsupported receipt kind \`${raw.kind}\` (expected \`tool\`).`,
    };
  }

  for (const key of Object.keys(raw)) {
    if (!TOOL_RECEIPT_KEYS.has(key)) {
      return { ok: false, error: `Unexpected key \`${key}\` in tool receipt.` };
    }
  }

  if (!('decompress' in raw)) {
    return { ok: false, error: 'Receipt missing `decompress`.' };
  }

  if (!isPlainObject(raw.tool)) {
    return { ok: false, error: 'Tool receipt missing `tool` object.' };
  }
  for (const key of Object.keys(raw.tool)) {
    if (!TOOL_REF_KEYS.has(key)) {
      return { ok: false, error: `Unexpected key \`${key}\` in receipt \`tool\`.` };
    }
  }
  if (typeof raw.tool.id !== 'string' || raw.tool.id.length === 0) {
    return { ok: false, error: 'Receipt `tool.id` must be a non-empty string.' };
  }
  if (typeof raw.tool.version !== 'string' || raw.tool.version.length === 0) {
    return { ok: false, error: 'Receipt `tool.version` must be a non-empty string.' };
  }

  if (!isPlainObject(raw.config)) {
    return { ok: false, error: 'Tool receipt `config` must be a JSON object.' };
  }

  if (!isPlainObject(raw.inputs)) {
    return { ok: false, error: 'Receipt `inputs` must be a JSON object.' };
  }
  const inputPortNames = Object.keys(raw.inputs).sort();
  if (inputPortNames.length === 0) {
    return { ok: false, error: 'Receipt `inputs` must contain at least one port digest.' };
  }
  const inputs: Record<string, StreamDigest> = {};
  for (const portName of inputPortNames) {
    if (portName.length === 0) {
      return { ok: false, error: 'Receipt `inputs` port name must be non-empty.' };
    }
    const checked = validateStreamDigest(raw.inputs[portName], `inputs.${portName}`);
    if (!checked.ok) return checked;
    inputs[portName] = checked.digest;
  }

  const checkedDecompress = validateReceiptDecompress(raw.decompress, new Set(inputPortNames));
  if (!checkedDecompress.ok) {
    return checkedDecompress;
  }

  if (!('output' in raw)) {
    return { ok: false, error: 'Receipt missing `output`.' };
  }
  const outputChecked = validateStreamDigest(raw.output, 'output');
  if (!outputChecked.ok) return outputChecked;

  return {
    ok: true,
    receipt: {
      config: raw.config,
      decompress: checkedDecompress.value,
      inputs,
      kind: 'tool',
      moonwaterVersion: raw.moonwaterVersion,
      output: outputChecked.digest,
      schemaVersion: RECEIPT_SCHEMA_VERSION,
      tool: {
        id: raw.tool.id,
        version: raw.tool.version,
      },
    },
  };
}

function digestsEqual(left: StreamDigest, right: StreamDigest): boolean {
  return left.bytes === right.bytes && left.sha256 === right.sha256;
}

function formatDigest(digest: StreamDigest): string {
  return `sha256=${digest.sha256} (${digest.bytes} bytes)`;
}

/**
 * Compare a parsed ADR-0008 tool receipt against observed input port digests,
 * recomputed output digest, an optional supplied output digest, and optional
 * execution metadata (tool identity, scientific config, opt-in decompress codec).
 */
export function compareReceiptVerification(
  receipt: ToolReceipt,
  actualInputs: Record<string, StreamDigest>,
  recomputedOutput: StreamDigest,
  suppliedOutput?: StreamDigest | null,
  actualContext?: ReceiptVerificationContext,
): ReceiptVerificationResult {
  const mismatches: string[] = [];

  if (actualContext?.tool) {
    if (
      receipt.tool.id !== actualContext.tool.id
      || receipt.tool.version !== actualContext.tool.version
    ) {
      mismatches.push(
        `tool mismatch: receipt expects ${receipt.tool.id}@${receipt.tool.version}, observed ${actualContext.tool.id}@${actualContext.tool.version}`,
      );
    }
  }

  if (actualContext?.config) {
    const expectedCfg = canonicalJson(receipt.config);
    const observedCfg = canonicalJson(actualContext.config);
    if (expectedCfg !== observedCfg) {
      mismatches.push(
        `config mismatch: receipt expects ${expectedCfg}, observed ${observedCfg}`,
      );
    }
  }

  if (actualContext?.decompress !== undefined) {
    const expectedDec = canonicalJson(receipt.decompress);
    const observedDec = canonicalJson(actualContext.decompress);
    if (expectedDec !== observedDec) {
      mismatches.push(
        `decompress mismatch: receipt expects ${expectedDec}, observed ${observedDec}`,
      );
    }
  }

  let inputMatch = true;
  const allPorts = [...new Set([...Object.keys(receipt.inputs), ...Object.keys(actualInputs)])].sort();
  for (const portName of allPorts) {
    const expected = receipt.inputs[portName];
    const observed = actualInputs[portName];
    if (!expected) {
      inputMatch = false;
      mismatches.push(`input port \`${portName}\` mismatch: unexpected port present in run (not listed in receipt)`);
      continue;
    }
    if (!observed) {
      inputMatch = false;
      mismatches.push(`input port \`${portName}\` mismatch: missing from current run (receipt expects ${formatDigest(expected)})`);
      continue;
    }
    if (!digestsEqual(expected, observed)) {
      inputMatch = false;
      mismatches.push(
        `input port \`${portName}\` mismatch: expected ${formatDigest(expected)}, observed ${formatDigest(observed)}`,
      );
    }
  }

  const recomputedMatch = digestsEqual(receipt.output, recomputedOutput);
  if (!recomputedMatch) {
    mismatches.push(
      `output mismatch (recomputed): expected ${formatDigest(receipt.output)}, observed ${formatDigest(recomputedOutput)}`,
    );
  }

  let outputMatch: boolean | null = null;
  if (suppliedOutput !== undefined && suppliedOutput !== null) {
    outputMatch = digestsEqual(receipt.output, suppliedOutput);
    if (!outputMatch) {
      mismatches.push(
        `output mismatch (supplied): expected ${formatDigest(receipt.output)}, observed ${formatDigest(suppliedOutput)}`,
      );
    }
  }

  const verified = mismatches.length === 0 && inputMatch && recomputedMatch && outputMatch !== false;
  return {
    verified,
    inputMatch,
    recomputedMatch,
    outputMatch,
    mismatches,
  };
}
