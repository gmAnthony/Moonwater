import { canonicalJson, sha256Hex } from '../catalog/hash.ts';
import { defaultVersion, findTool, refKey } from '../catalog/model.ts';
import type { Artifact, Catalog } from '../catalog/types.ts';
import { createAdapter } from './adapter.ts';
import { WorkbenchError } from './errors.ts';
import { assertAssetBudget } from './limits.ts';

export const GZIP_DECOMPRESS_TOOL_ID = 'moonwater.gzip-decompress';
export const GZIP_DECOMPRESS_ABI = 'moonwater-abi-v1';
export const GZIP_DECOMPRESS_TARGET = 'wasm32-browser';

export type GzipDecompressionSummary = {
  artifactId: string;
  artifactSha256: string;
  inputBytes: number;
  outputBytes: number;
  elapsedMs: number;
  decompressedSha256: string;
  /** Optional list of decompressed input port names (multi-input tools). */
  ports?: string[];
};

/**
 * Return `true` when an input port accepts explicit opt-in gzip/BGZF decompression.
 * Excludes ports that are natively BGZF-compressed (BAM), already gzip-stream input,
 * or binary model weights (safetensors).
 */
export function portSupportsOptInGzip(semanticContractRef?: string): boolean {
  return (
    semanticContractRef !== 'semantic.alignments.bam-v1'
    && semanticContractRef !== 'semantic.io.gzip-stream'
    && semanticContractRef !== 'semantic.inference.safetensors-v1'
  );
}

/**
 * Resolve the single redistributable `moonwater-abi-v1` browser WASM artifact
 * for `moonwater.gzip-decompress` from the loaded catalog snapshot.
 */
export function findGzipDecompressArtifact(catalog: Catalog): Artifact | undefined {
  const version = defaultVersion(catalog, GZIP_DECOMPRESS_TOOL_ID);
  if (!version) return undefined;
  const tool = findTool(catalog, GZIP_DECOMPRESS_TOOL_ID, version);
  if (!tool) return undefined;

  const matches = catalog.snapshot.artifacts.filter(
    (artifact) =>
      tool.artifactIds.includes(artifact.id)
      && refKey(artifact.subject) === refKey(tool.ref)
      && artifact.interface === GZIP_DECOMPRESS_ABI
      && artifact.demoAdapterId === GZIP_DECOMPRESS_ABI
      && artifact.target === GZIP_DECOMPRESS_TARGET
      && artifact.asset.redistribution === 'allowed',
  );
  return matches.length === 1 ? matches[0] : undefined;
}

export function hasGzipExtension(filename: string): boolean {
  return /\.(gz|bgz|bgzf)$/i.test(filename);
}

export function hasGzipMagic(bytes: Uint8Array): boolean {
  return bytes.byteLength >= 2 && bytes[0] === 0x1f && bytes[1] === 0x8b;
}

/**
 * Detect whether a locally uploaded file should be kept as raw binary bytes
 * rather than decoded as UTF-8 into a `<textarea>` (which would corrupt gzip/BGZF bytes).
 *
 * NOTE: This is strictly a UI display helper to preserve binary bytes in memory.
 * It NEVER enables automatic decompression.
 */
export function isBinaryUpload(filename: string, bytes: Uint8Array): boolean {
  if (hasGzipExtension(filename) || hasGzipMagic(bytes)) return true;
  const sampleLen = Math.min(bytes.byteLength, 8192);
  for (let i = 0; i < sampleLen; i += 1) {
    if (bytes[i] === 0) return true;
  }
  return false;
}

export function formatGzipDecompressionNotice(summary: GzipDecompressionSummary): string {
  const portLabel = summary.ports && summary.ports.length > 0
    ? ` port${summary.ports.length === 1 ? '' : 's'} ${summary.ports.join(', ')}`
    : '';
  return `Decompressed${portLabel} via ${GZIP_DECOMPRESS_TOOL_ID} (${formatBytes(summary.inputBytes)} → ${formatBytes(summary.outputBytes)} in ${formatMs(summary.elapsedMs)})`;
}

export type SingleToolChainResult = {
  outputBytes: Uint8Array;
  warnings: string[];
  decompression?: GzipDecompressionSummary;
};

/**
 * Pure adapter-level helper executing a single tool WASM module with optional
 * explicit opt-in gzip/BGZF decompression via `moonwater.gzip-decompress`.
 */
export async function executeToolWithOptionalGzip(params: {
  toolId: string;
  adapterId: string;
  moduleBytes: Uint8Array;
  inputBytes: Uint8Array;
  config: Record<string, unknown>;
  gzipDecompress?: {
    artifact: Artifact;
    moduleBytes: Uint8Array;
  };
  now?: () => number;
}): Promise<SingleToolChainResult> {
  const now = params.now ?? (() => performance.now());
  const configBytes = new TextEncoder().encode(canonicalJson(params.config));
  const totalModuleBytes = params.moduleBytes.byteLength + (params.gzipDecompress?.moduleBytes.byteLength ?? 0);

  if (params.gzipDecompress && params.toolId === GZIP_DECOMPRESS_TOOL_ID) {
    throw new WorkbenchError('config', 'Cannot combine opt-in gzip decompression with moonwater.gzip-decompress.');
  }

  let effectiveInput = params.inputBytes;
  let decompression: GzipDecompressionSummary | undefined;

  if (params.gzipDecompress) {
    assertAssetBudget({
      inputBytes: params.inputBytes.byteLength,
      moduleBytes: totalModuleBytes,
      expectedBytes: 0,
      configBytes: 2,
      adapterId: GZIP_DECOMPRESS_ABI,
    });
    const gzAdapter = createAdapter(GZIP_DECOMPRESS_ABI);
    try {
      await gzAdapter.prepare(params.gzipDecompress.moduleBytes.slice().buffer);
      const start = now();
      const res = await gzAdapter.execute(params.inputBytes.slice().buffer, {});
      const elapsedMs = Math.max(0, now() - start);
      const decompressed = new Uint8Array(res.outputBytes);
      const decompressedSha256 = await sha256Hex(decompressed);
      decompression = {
        artifactId: params.gzipDecompress.artifact.id,
        artifactSha256: params.gzipDecompress.artifact.asset.sha256,
        inputBytes: params.inputBytes.byteLength,
        outputBytes: decompressed.byteLength,
        elapsedMs,
        decompressedSha256,
      };
      effectiveInput = decompressed;
    } finally {
      gzAdapter.dispose();
    }
  }

  assertAssetBudget({
    inputBytes: effectiveInput.byteLength,
    moduleBytes: totalModuleBytes,
    expectedBytes: 0,
    configBytes: configBytes.byteLength,
    adapterId: params.adapterId,
  });

  const adapter = createAdapter(params.adapterId);
  try {
    await adapter.prepare(params.moduleBytes.slice().buffer);
    const res = await adapter.execute(effectiveInput.slice().buffer, params.config);
    return {
      outputBytes: new Uint8Array(res.outputBytes),
      warnings: res.warnings,
      decompression,
    };
  } finally {
    adapter.dispose();
  }
}

function formatBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KiB`;
  return `${(bytes / (1024 * 1024)).toFixed(2)} MiB`;
}

function formatMs(ms: number): string {
  if (ms < 1) return '< 1 ms';
  if (ms < 1000) return `${Math.round(ms)} ms`;
  return `${(ms / 1000).toFixed(2)} s`;
}
