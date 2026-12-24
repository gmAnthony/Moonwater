import { useCallback, useRef, useState } from 'react';
import { fetchCatalogAsset } from '../catalog/assets.ts';
import { canonicalJson, sha256Hex } from '../catalog/hash.ts';
import type { Artifact, Asset, ComparisonPolicy, Ref } from '../catalog/types.ts';
import type { ExpectationChoice } from '../catalog/model.ts';
import type { StreamDecompressionMetrics, StreamInputSource, StreamPortInput } from './adapter.ts';
import { compareOutput, previewOutput, type Comparison } from './compare.ts';
import {
  type BrowserExecutionProfileOptions,
  type ExecutionMemoryTier,
  resolveBrowserExecutionProfile,
} from './environment.ts';
import { WorkbenchError, type FailureKind } from './errors.ts';
import {
  GZIP_DECOMPRESS_ABI,
  GZIP_DECOMPRESS_TOOL_ID,
  type GzipDecompressionSummary,
} from './gzipBoundary.ts';
import { assertAssetBudget } from './limits.ts';
import { capTimeout, sitePolicy } from './policy.ts';
import type { ReceiptDecompressCodec, StreamDigest } from './receipt.ts';

export type WorkbenchPhase =
  | 'idle'
  | 'preparing'
  | 'ready'
  | 'running'
  | 'comparing'
  | 'completed'
  | 'canceled'
  | 'timed-out'
  | 'failed';

export type StreamingProgress = {
  port: string;
  bytesProcessed: number;
  totalBytes: number;
  chunkBytes: number;
  tier: ExecutionMemoryTier;
  note: string;
  active: boolean;
  itemIndex?: number;
  itemCount?: number;
};

export type OutputWritableSink = {
  filename: string;
  write: (chunk: Uint8Array) => Promise<void>;
  close: () => Promise<void>;
  abort: (reason?: unknown) => Promise<void>;
};

export type WorkbenchView = {
  phase: WorkbenchPhase;
  summary: string;
  failure?: FailureKind;
  comparison?: Comparison;
  decompression?: GzipDecompressionSummary;
  streaming?: StreamingProgress;
  outputBlob?: Blob;
  streamedOutputFilename?: string;
  streamedOutputBytes?: number;
  preview: string;
  previewTruncated: boolean;
  warnings: string[];
  snapshotId?: string;
  artifactSha256?: string;
  fixtureSha256?: string;
  configSha256?: string;
  outputSha256?: string;
  receiptTool?: Ref;
  receiptConfig?: Record<string, unknown>;
  receiptDecompress?: ReceiptDecompressCodec;
  receiptInputDigests?: Record<string, StreamDigest>;
  receiptOutputDigest?: StreamDigest;
};

export type LocalRunInput = {
  kind: 'local';
  filename: string;
  /** In-memory bytes (optional when raw `file` handle is provided for zero-copy streaming). */
  bytes?: Uint8Array;
  /** Browser File handle structured-cloned into the worker for O(1) RAM streaming. */
  file?: File;
};

export type RunInput = {
  snapshotId: string;
  tool: Ref;
  exampleId: string;
  artifact: Artifact;
  input?: Asset;
  inputPortName?: string;
  inputs?: Record<string, Asset | Asset[]>;
  localInput?: LocalRunInput;
  localInputs?: Record<string, LocalRunInput | LocalRunInput[]>;
  moduleAsset: Asset;
  config: Record<string, unknown>;
  expectation: ExpectationChoice;
  policy?: ComparisonPolicy;
  timeoutMs?: number;
  gzipDecompressArtifact?: Artifact;
  /** Multi-input port names explicitly selected for opt-in gzip/BGZF decompression. */
  decompressPorts?: string[];
  executionProfileOptions?: BrowserExecutionProfileOptions;
  outputSink?: OutputWritableSink;
};

type WorkerProgressMessage = {
  type: 'progress';
  runId: number;
  port: string;
  bytesProcessed: number;
  totalBytes: number;
  chunkBytes: number;
  itemIndex?: number;
  itemCount?: number;
};

type WorkerOutputChunkMessage = {
  type: 'output-chunk';
  runId: number;
  seq: number;
  chunk: ArrayBuffer;
};

type WorkerResponse =
  | { type: 'ready'; runId: number; supportsStreaming?: boolean; streamPortOrder?: string[] }
  | WorkerProgressMessage
  | WorkerOutputChunkMessage
  | { type: 'result'; runId: number; outputBytes: ArrayBuffer; preview: unknown; warnings: string[] }
  | {
      type: 'stream-result';
      runId: number;
      outputBytes?: ArrayBuffer;
      outputBlob: Blob;
      previewBytes: ArrayBuffer;
      preview: unknown;
      warnings: string[];
      inputDigests: Record<string, StreamDigest>;
      outputDigest: StreamDigest;
      portOrder: string[];
      chunkBytes: number;
      streamedToSink?: boolean;
      decompression?: StreamDecompressionMetrics;
    }
  | { type: 'error'; runId: number; failure: FailureKind; message: string };

const idleView: WorkbenchView = {
  phase: 'idle',
  summary: 'No run started.',
  preview: '',
  previewTruncated: false,
  warnings: [],
};

function localInputSize(local: LocalRunInput | LocalRunInput[]): number {
  if (Array.isArray(local)) {
    return local.reduce((sum, item) => sum + localInputSize(item), 0);
  }
  if (local.bytes) return local.bytes.byteLength;
  if (local.file) return local.file.size;
  return 0;
}

function assetInputSize(asset: Asset | Asset[]): number {
  if (Array.isArray(asset)) {
    return asset.reduce((sum, item) => sum + item.bytes, 0);
  }
  return asset.bytes;
}

async function materializeLocalInput(local: LocalRunInput): Promise<Uint8Array> {
  if (local.bytes) return local.bytes;
  if (local.file) return new Uint8Array(await local.file.arrayBuffer());
  return new Uint8Array(0);
}

function streamSourceForLocal(local: LocalRunInput): StreamInputSource {
  if (local.file) return local.file;
  if (local.bytes) return local.bytes;
  return new Uint8Array(0);
}

export function useWorkbench() {
  const [view, setView] = useState<WorkbenchView>(idleView);
  const runSeq = useRef(0);
  const abortRef = useRef<AbortController | null>(null);
  const workerRef = useRef<Worker | null>(null);
  const activeSinkRef = useRef<OutputWritableSink | null>(null);

  const stopWorker = useCallback(() => {
    abortRef.current?.abort();
    workerRef.current?.terminate();
    workerRef.current = null;
    const sink = activeSinkRef.current;
    if (sink) {
      activeSinkRef.current = null;
      void sink.abort().catch(() => {});
    }
  }, []);

  const dismiss = useCallback(() => {
    runSeq.current += 1;
    stopWorker();
    setView(idleView);
  }, [stopWorker]);

  const cancel = useCallback(() => {
    runSeq.current += 1;
    stopWorker();
    setView({ ...idleView, phase: 'canceled', summary: 'Canceled. The worker was terminated.' });
  }, [stopWorker]);

  async function run(input: RunInput) {
    const runId = ++runSeq.current;
    stopWorker();
    const abort = new AbortController();
    abortRef.current = abort;
    activeSinkRef.current = input.outputSink ?? null;
    let sinkHandled = false;
    const abortThisSink = (reason?: unknown) => {
      if (!input.outputSink || sinkHandled) return;
      sinkHandled = true;
      if (activeSinkRef.current === input.outputSink) {
        activeSinkRef.current = null;
      }
      void input.outputSink.abort(reason).catch(() => {});
    };
    let timer = 0;
    setView({ ...idleView, phase: 'preparing', summary: 'Preparing example. Fetching catalog assets.' });
    try {
      const isMultiInput = Boolean(input.inputs);
      const requestedDecompressPorts = isMultiInput
        ? [...new Set((input.decompressPorts ?? []).filter((p) => p.length > 0))].sort()
        : [];
      const useOptInGzip = Boolean(
        input.gzipDecompressArtifact && (!isMultiInput || requestedDecompressPorts.length > 0),
      );
      if (useOptInGzip && input.tool.id === GZIP_DECOMPRESS_TOOL_ID) {
        throw new WorkbenchError(
          'config',
          'Cannot combine opt-in gzip decompression with moonwater.gzip-decompress.',
        );
      }

      const configBytes = new TextEncoder().encode(canonicalJson(input.config));
      const expectedDeclared = input.expectation.kind === 'compare' ? input.expectation.asset.bytes : 0;
      const adapterId = input.artifact.demoAdapterId;
      const declaredModuleBytes = input.moduleAsset.bytes + (useOptInGzip ? (input.gzipDecompressArtifact?.asset.bytes ?? 0) : 0);

      let declaredInputBytes = 0;
      if (isMultiInput && input.inputs) {
        for (const [portName, asset] of Object.entries(input.inputs)) {
          const override = input.localInputs?.[portName];
          declaredInputBytes += override ? localInputSize(override) : assetInputSize(asset);
        }
      } else if (input.input) {
        declaredInputBytes = input.localInput ? localInputSize(input.localInput) : input.input.bytes;
      } else {
        throw new WorkbenchError('preparation', 'Example input assets are missing. Execution was not started.');
      }

      // Always verify module + expected asset budget up front.
      // Defer the 5 MiB contiguous input cap until we know whether the loaded WASM module supports moonwater-stream-v1.
      assertAssetBudget({
        inputBytes: 0,
        moduleBytes: declaredModuleBytes,
        expectedBytes: expectedDeclared,
        configBytes: configBytes.byteLength,
        adapterId,
        streaming: true,
      });

      const [moduleBytes, expectedBytes, gzipModuleBytes] = await Promise.all([
        fetchCatalogAsset(input.moduleAsset, abort.signal),
        input.expectation.kind === 'compare' ? fetchCatalogAsset(input.expectation.asset, abort.signal) : Promise.resolve(undefined),
        useOptInGzip && input.gzipDecompressArtifact
          ? fetchCatalogAsset(input.gzipDecompressArtifact.asset, abort.signal)
          : Promise.resolve(undefined),
      ]);
      if (runSeq.current !== runId) return;

      const actualModuleBytes = moduleBytes.byteLength + (gzipModuleBytes?.byteLength ?? 0);
      const worker = new Worker(new URL('./calibration.worker.ts', import.meta.url), { type: 'module' });
      workerRef.current = worker;

      const timeoutBudget = capTimeout(input.timeoutMs);
      const armTimer = (replaceExisting = false) => {
        if (timer !== 0 && !replaceExisting) return;
        if (timer !== 0) window.clearTimeout(timer);
        timer = window.setTimeout(() => {
          if (runSeq.current !== runId) return;
          runSeq.current += 1;
          worker.terminate();
          if (workerRef.current === worker) workerRef.current = null;
          abortThisSink(new Error('Timed out.'));
          abort.abort();
          setView({ ...idleView, phase: 'timed-out', summary: 'Timed out. The worker was terminated.' });
        }, timeoutBudget);
      };

      // Prepare target WASM module first to inspect moonwater-stream-v1 / v2 capability.
      const moduleCopy = moduleBytes.slice();
      worker.postMessage({ type: 'prepare', runId, adapterId, moduleBytes: moduleCopy.buffer }, [moduleCopy.buffer]);
      const prepared = await nextMessage(worker, runId, abort.signal);
      if (runSeq.current !== runId) return;
      if (prepared.type === 'error') throw new WorkbenchError(prepared.failure, prepared.message);
      if (prepared.type !== 'ready') {
        throw new WorkbenchError('preparation', 'The worker returned an unexpected message. Execution was not started.');
      }

      if (input.outputSink && !prepared.supportsStreaming) {
        throw new WorkbenchError(
          'preparation',
          'This module does not support streaming output to disk. Execution was not started.',
        );
      }

      if (prepared.supportsStreaming) {
        const profile = resolveBrowserExecutionProfile(input.executionProfileOptions);
        assertAssetBudget({
          inputBytes: 0,
          moduleBytes: actualModuleBytes,
          expectedBytes: expectedBytes?.byteLength ?? 0,
          streaming: true,
        });

        const portOrder =
          prepared.streamPortOrder && prepared.streamPortOrder.length > 0
            ? prepared.streamPortOrder
            : isMultiInput && input.inputs
              ? Object.keys(input.inputs).sort()
              : [input.inputPortName && input.inputPortName.length > 0 ? input.inputPortName : 'input'];

        const streamInputs: Record<string, StreamPortInput> = {};
        const transferables: Transferable[] = [];

        if (isMultiInput && input.inputs) {
          const entries = Object.entries(input.inputs);
          const resolved = await Promise.all(
            entries.map(async ([portName, asset]): Promise<readonly [string, StreamPortInput]> => {
              const override = input.localInputs?.[portName];
              if (override) {
                if (Array.isArray(override)) {
                  const sources = override.map((item) => {
                    const src = streamSourceForLocal(item);
                    return src instanceof Uint8Array ? src.slice() : src;
                  });
                  return [portName, sources] as const;
                }
                const src = streamSourceForLocal(override);
                return [portName, src instanceof Uint8Array ? src.slice() : src] as const;
              }
              if (Array.isArray(asset)) {
                const items = await Promise.all(
                  asset.map(async (item) => (await fetchCatalogAsset(item, abort.signal)).slice()),
                );
                return [portName, items] as const;
              }
              const bytes = await fetchCatalogAsset(asset, abort.signal);
              return [portName, bytes.slice()] as const;
            }),
          );
          if (runSeq.current !== runId) return;
          for (const [portName, source] of resolved) {
            streamInputs[portName] = source;
            if (Array.isArray(source)) {
              for (const item of source) {
                if (item instanceof Uint8Array) {
                  transferables.push(item.buffer);
                }
              }
            } else if (source instanceof Uint8Array) {
              transferables.push(source.buffer);
            }
          }
        } else if (input.input) {
          const targetPort = portOrder[0];
          if (input.localInput) {
            const source = streamSourceForLocal(input.localInput);
            if (source instanceof Uint8Array) {
              const copy = source.slice();
              streamInputs[targetPort] = copy;
              transferables.push(copy.buffer);
            } else {
              // Raw File/Blob handle is structured-cloned zero-copy into the worker!
              streamInputs[targetPort] = source;
            }
          } else {
            const bytes = await fetchCatalogAsset(input.input, abort.signal);
            if (runSeq.current !== runId) return;
            const copy = bytes.slice();
            streamInputs[targetPort] = copy;
            transferables.push(copy.buffer);
          }
        }

        const effectiveDecompressPorts =
          useOptInGzip && gzipModuleBytes
            ? (isMultiInput ? requestedDecompressPorts : [portOrder[0]])
            : [];
        let gzTransferBuf: ArrayBuffer | undefined;
        if (effectiveDecompressPorts.length > 0 && gzipModuleBytes) {
          const gzCopy = gzipModuleBytes.slice();
          gzTransferBuf = gzCopy.buffer;
          transferables.push(gzTransferBuf);
        }

        const firstPort = portOrder[0];
        const firstRaw = streamInputs[firstPort];
        const firstItem = Array.isArray(firstRaw) ? firstRaw[0] : firstRaw;
        const firstTotal = firstItem
          ? (firstItem instanceof Uint8Array ? firstItem.byteLength : firstItem.size)
          : 0;
        const firstItemCount = Array.isArray(firstRaw) ? firstRaw.length : undefined;

        setView({ ...idleView, phase: 'ready', summary: 'Ready. Starting streaming execution.' });
        await Promise.resolve();
        if (runSeq.current !== runId) return;

        let lastProgress: StreamingProgress = {
          port: firstPort,
          bytesProcessed: 0,
          totalBytes: firstTotal,
          chunkBytes: profile.chunkBytes,
          tier: profile.tier,
          note: profile.note,
          active: true,
          ...(firstItemCount !== undefined ? { itemIndex: 0, itemCount: firstItemCount } : {}),
        };
        const runningSummary = input.outputSink
          ? `Streaming directly to ${input.outputSink.filename} in a worker.`
          : effectiveDecompressPorts.length > 0
            ? 'Streaming gzip / BGZF decompression and execution in a worker.'
            : 'Streaming in a worker.';
        setView({
          ...idleView,
          phase: 'running',
          summary: runningSummary,
          streaming: lastProgress,
        });
        armTimer(true);

        let writeChain = Promise.resolve();
        let sinkWriteError: Error | null = null;

        worker.postMessage(
          {
            type: 'execute-stream',
            runId,
            streamInputs,
            config: input.config,
            meta: { maxDecompressedBytes: profile.maxDecompressedBytes },
            chunkBytes: profile.chunkBytes,
            ...(input.outputSink ? { streamToSink: true } : {}),
            ...(gzTransferBuf
              ? { gzipModuleBytes: gzTransferBuf, decompressPorts: effectiveDecompressPorts }
              : {}),
          },
          transferables,
        );

        const result = await nextTerminalMessage(
          worker,
          runId,
          abort.signal,
          (progressMsg) => {
            if (runSeq.current !== runId) return;
            // Refresh inactivity timeout whenever a chunk completes so multi-GB streams stay alive.
            armTimer(true);
            lastProgress = {
              port: progressMsg.port,
              bytesProcessed: progressMsg.bytesProcessed,
              totalBytes: progressMsg.totalBytes,
              chunkBytes: progressMsg.chunkBytes,
              tier: profile.tier,
              note: profile.note,
              active: true,
              ...(progressMsg.itemIndex !== undefined ? { itemIndex: progressMsg.itemIndex } : {}),
              ...(progressMsg.itemCount !== undefined ? { itemCount: progressMsg.itemCount } : {}),
            };
            setView((prev) => ({
              ...prev,
              phase: 'running',
              summary: runningSummary,
              streaming: lastProgress,
            }));
          },
          input.outputSink
            ? (chunkMsg) => {
                const sink = input.outputSink;
                if (!sink) return;
                const chunkCopy = new Uint8Array(chunkMsg.chunk);
                writeChain = writeChain.then(async () => {
                  if (sinkWriteError || sinkHandled || runSeq.current !== runId) return;
                  try {
                    await sink.write(chunkCopy);
                    armTimer(true);
                    if (runSeq.current === runId) {
                      worker.postMessage({ type: 'output-chunk-ack', runId, seq: chunkMsg.seq });
                    }
                  } catch (err) {
                    const errorObj = err instanceof Error ? err : new Error(String(err));
                    sinkWriteError = errorObj;
                    if (runSeq.current === runId) {
                      worker.postMessage({
                        type: 'output-chunk-error',
                        runId,
                        seq: chunkMsg.seq,
                        message: `Failed to write streamed output to "${sink.filename}": ${errorObj.message}`,
                      });
                    }
                  }
                });
              }
            : undefined,
        );
        window.clearTimeout(timer);
        if (runSeq.current !== runId) return;
        worker.terminate();
        workerRef.current = null;

        await writeChain;
        if (sinkWriteError) throw sinkWriteError;
        if (result.type === 'error') throw new WorkbenchError(result.failure, result.message);
        if (result.type !== 'stream-result') {
          throw new WorkbenchError('preparation', 'The worker returned an unexpected message. Execution was not started.');
        }

        const streamDecompression: GzipDecompressionSummary | undefined =
          result.decompression && input.gzipDecompressArtifact
            ? {
                artifactId: input.gzipDecompressArtifact.id,
                artifactSha256: input.gzipDecompressArtifact.asset.sha256,
                inputBytes: result.decompression.inputBytes,
                outputBytes: result.decompression.outputBytes,
                elapsedMs: result.decompression.elapsedMs,
                decompressedSha256: result.decompression.decompressedSha256,
                ...(isMultiInput ? { ports: result.decompression.ports } : {}),
              }
            : undefined;

        const completedStreaming: StreamingProgress = { ...lastProgress, active: false };
        setView({
          ...idleView,
          phase: 'comparing',
          summary: input.outputSink
            ? `Finalizing streamed output file ${input.outputSink.filename}.`
            : 'Comparing with the published expected output.',
          decompression: streamDecompression,
          streaming: completedStreaming,
          warnings: result.warnings,
        });

        const comparison = result.streamedToSink && input.outputSink
          ? await finishSinkComparison(input, expectedBytes, result.outputDigest.sha256)
          : result.outputBytes
            ? finishComparison(input, expectedBytes, new Uint8Array(result.outputBytes))
            : finishLargeStreamComparison(input);

        const previewBytes = new Uint8Array(result.previewBytes);
        const preview = result.outputDigest.bytes > sitePolicy.previewBudgetBytes
          ? { text: `${new TextDecoder().decode(previewBytes)}\n… Preview truncated.`, truncated: true }
          : previewOutput(previewBytes, sitePolicy.previewBudgetBytes);

        // Build ADR-0008 input digests using the incrementally hashed raw pre-decompression values.
        let receiptInputDigests: Record<string, StreamDigest>;
        let fixtureSha256: string;
        if (isMultiInput) {
          receiptInputDigests = result.inputDigests;
          const digestMap = Object.fromEntries(
            Object.entries(receiptInputDigests).map(([portName, digest]) => [portName, digest.sha256]),
          );
          fixtureSha256 = await sha256Hex(new TextEncoder().encode(canonicalJson(digestMap)));
        } else {
          const singleDigest = result.inputDigests[result.portOrder[0]];
          const receiptPort =
            input.inputPortName && input.inputPortName.length > 0
              ? input.inputPortName
              : (result.portOrder[0] ?? 'input');
          receiptInputDigests = { [receiptPort]: singleDigest };
          fixtureSha256 = singleDigest.sha256;
        }
        const configSha256 = await sha256Hex(configBytes);
        if (runSeq.current !== runId) return;

        if (input.outputSink) {
          try {
            await input.outputSink.close();
            sinkHandled = true;
            if (activeSinkRef.current === input.outputSink) {
              activeSinkRef.current = null;
            }
          } catch (closeErr) {
            abortThisSink(closeErr);
            throw new WorkbenchError(
              'preparation',
              `Failed to finalize streamed output "${input.outputSink.filename}": ${closeErr instanceof Error ? closeErr.message : String(closeErr)}`,
            );
          }
          if (runSeq.current !== runId) return;
        }

        const receiptDecompress: ReceiptDecompressCodec =
          effectiveDecompressPorts.length === 0
            ? null
            : isMultiInput
              ? Object.fromEntries(effectiveDecompressPorts.map((port) => [port, 'gzip' as const]))
              : 'gzip';

        setView({
          phase: 'completed',
          summary: `Completed. ${comparison.summary}`,
          comparison,
          decompression: streamDecompression,
          streaming: completedStreaming,
          outputBlob: input.outputSink ? undefined : result.outputBlob,
          streamedOutputFilename: input.outputSink?.filename,
          streamedOutputBytes: input.outputSink ? result.outputDigest.bytes : undefined,
          preview: preview.text,
          previewTruncated: preview.truncated,
          warnings: result.warnings,
          snapshotId: input.snapshotId,
          artifactSha256: input.moduleAsset.sha256,
          fixtureSha256,
          configSha256,
          outputSha256: result.outputDigest.sha256,
          receiptTool: input.tool,
          receiptConfig: { ...input.config },
          receiptDecompress,
          receiptInputDigests,
          receiptOutputDigest: result.outputDigest,
        });
        return;
      }

      // Non-streaming path (calibration-abi-v1, moonwater-abi-v1/v2 without moonwater-stream-v1).
      // Enforce 5 MiB browser policy BEFORE materializing any local File into RAM.
      assertAssetBudget({
        inputBytes: declaredInputBytes,
        moduleBytes: actualModuleBytes,
        expectedBytes: expectedBytes?.byteLength ?? 0,
        configBytes: configBytes.byteLength,
        adapterId,
      });

      let multiFixtures: Record<string, Uint8Array> | undefined;
      let singleFixture: Uint8Array | undefined;
      let toolInputBytes: Uint8Array | undefined;
      let toolMultiInputs: Record<string, Uint8Array> | undefined;
      let decompression: GzipDecompressionSummary | undefined;

      let actualInputBytes = 0;
      if (isMultiInput && input.inputs) {
        const entries = Object.entries(input.inputs);
        const loaded = await Promise.all(
          entries.map(async ([portName, asset]) => {
            const override = input.localInputs?.[portName];
            if (Array.isArray(override) || Array.isArray(asset)) {
              throw new WorkbenchError(
                'preparation',
                `Variadic input port "${portName}" requires a moonwater-stream-v2 WASM module.`,
              );
            }
            const bytes = override
              ? await materializeLocalInput(override)
              : await fetchCatalogAsset(asset, abort.signal);
            return [portName, bytes] as const;
          }),
        );
        multiFixtures = Object.fromEntries(loaded);
        toolMultiInputs = { ...multiFixtures };
        actualInputBytes = loaded.reduce((sum, [, bytes]) => sum + bytes.byteLength, 0);
      } else if (input.input) {
        singleFixture = input.localInput
          ? await materializeLocalInput(input.localInput)
          : await fetchCatalogAsset(input.input, abort.signal);
        actualInputBytes = singleFixture.byteLength;
        toolInputBytes = singleFixture;
      }
      if (runSeq.current !== runId) return;

      assertAssetBudget({
        inputBytes: actualInputBytes,
        moduleBytes: actualModuleBytes,
        expectedBytes: expectedBytes?.byteLength ?? 0,
        configBytes: configBytes.byteLength,
        adapterId,
      });

      if (useOptInGzip && input.gzipDecompressArtifact && gzipModuleBytes) {
        const gzCopy = gzipModuleBytes.slice();
        worker.postMessage(
          { type: 'prepare', runId, adapterId: GZIP_DECOMPRESS_ABI, moduleBytes: gzCopy.buffer },
          [gzCopy.buffer],
        );
        const gzPrepared = await nextMessage(worker, runId, abort.signal);
        if (runSeq.current !== runId) return;
        if (gzPrepared.type === 'error') throw new WorkbenchError(gzPrepared.failure, gzPrepared.message);

        setView({ ...idleView, phase: 'running', summary: 'Decompressing gzip / BGZF input in a worker.' });
        armTimer();

        if (isMultiInput && toolMultiInputs && multiFixtures) {
          let totalComp = 0;
          let totalDecomp = 0;
          let totalElapsed = 0;
          let lastSha = '';
          for (const portName of requestedDecompressPorts) {
            const raw = multiFixtures[portName];
            if (!raw) {
              throw new WorkbenchError('config', `Unknown input port "${portName}" for opt-in gzip decompression.`);
            }
            const start = performance.now();
            const compCopy = raw.slice();
            worker.postMessage(
              { type: 'execute', runId, inputBytes: compCopy.buffer, config: {} },
              [compCopy.buffer],
            );
            const gzResult = await nextMessage(worker, runId, abort.signal);
            totalElapsed += Math.max(0, performance.now() - start);
            if (runSeq.current !== runId) return;
            if (gzResult.type === 'error') throw new WorkbenchError(gzResult.failure, gzResult.message);
            if (gzResult.type !== 'result') {
              throw new WorkbenchError('preparation', 'The worker returned an unexpected message. Execution was not started.');
            }
            const decompressed = new Uint8Array(gzResult.outputBytes);
            toolMultiInputs[portName] = decompressed;
            totalComp += raw.byteLength;
            totalDecomp += decompressed.byteLength;
            lastSha = await sha256Hex(decompressed);
            if (runSeq.current !== runId) return;
          }
          const totalEffectiveBytes = Object.values(toolMultiInputs).reduce(
            (sum, bytes) => sum + bytes.byteLength,
            0,
          );
          assertAssetBudget({
            inputBytes: totalEffectiveBytes,
            moduleBytes: actualModuleBytes,
            expectedBytes: expectedBytes?.byteLength ?? 0,
            configBytes: configBytes.byteLength,
            adapterId,
          });
          decompression = {
            artifactId: input.gzipDecompressArtifact.id,
            artifactSha256: input.gzipDecompressArtifact.asset.sha256,
            inputBytes: totalComp,
            outputBytes: totalDecomp,
            elapsedMs: totalElapsed,
            decompressedSha256: lastSha,
            ports: requestedDecompressPorts,
          };
        } else if (singleFixture) {
          const decompressStart = performance.now();
          const compressedCopy = singleFixture.slice();
          worker.postMessage(
            { type: 'execute', runId, inputBytes: compressedCopy.buffer, config: {} },
            [compressedCopy.buffer],
          );
          const gzResult = await nextMessage(worker, runId, abort.signal);
          const decompressElapsedMs = Math.max(0, performance.now() - decompressStart);
          if (runSeq.current !== runId) return;
          if (gzResult.type === 'error') throw new WorkbenchError(gzResult.failure, gzResult.message);
          if (gzResult.type !== 'result') {
            throw new WorkbenchError('preparation', 'The worker returned an unexpected message. Execution was not started.');
          }
          const decompressed = new Uint8Array(gzResult.outputBytes);
          assertAssetBudget({
            inputBytes: decompressed.byteLength,
            moduleBytes: actualModuleBytes,
            expectedBytes: expectedBytes?.byteLength ?? 0,
            configBytes: configBytes.byteLength,
            adapterId,
          });
          const decompressedSha256 = await sha256Hex(decompressed);
          if (runSeq.current !== runId) return;
          decompression = {
            artifactId: input.gzipDecompressArtifact.id,
            artifactSha256: input.gzipDecompressArtifact.asset.sha256,
            inputBytes: singleFixture.byteLength,
            outputBytes: decompressed.byteLength,
            elapsedMs: decompressElapsedMs,
            decompressedSha256,
          };
          toolInputBytes = decompressed;
        }

        // Re-prepare target WASM module after gzip pre-pass in the same worker.
        const targetCopy = moduleBytes.slice();
        worker.postMessage({ type: 'prepare', runId, adapterId, moduleBytes: targetCopy.buffer }, [targetCopy.buffer]);
        const targetPrepared = await nextMessage(worker, runId, abort.signal);
        if (runSeq.current !== runId) return;
        if (targetPrepared.type === 'error') throw new WorkbenchError(targetPrepared.failure, targetPrepared.message);
        if (targetPrepared.type !== 'ready') {
          throw new WorkbenchError('preparation', 'The worker returned an unexpected message. Execution was not started.');
        }
      }

      if (!decompression) {
        setView({ ...idleView, phase: 'ready', summary: 'Ready. Starting execution.' });
        await Promise.resolve();
        if (runSeq.current !== runId) return;
      }
      setView({ ...idleView, phase: 'running', summary: 'Running in a worker.', decompression });
      armTimer();
      if (isMultiInput && toolMultiInputs) {
        const portBuffers: Record<string, ArrayBuffer> = {};
        const transferables: Transferable[] = [];
        for (const [portName, bytes] of Object.entries(toolMultiInputs)) {
          const copy = bytes.slice();
          portBuffers[portName] = copy.buffer;
          transferables.push(copy.buffer);
        }
        worker.postMessage({ type: 'execute', runId, inputs: portBuffers, config: input.config }, transferables);
      } else if (toolInputBytes) {
        const inputCopy = toolInputBytes.slice();
        worker.postMessage({ type: 'execute', runId, inputBytes: inputCopy.buffer, config: input.config }, [inputCopy.buffer]);
      } else {
        throw new WorkbenchError('preparation', 'Input bytes were not prepared. Execution was not started.');
      }
      const result = await nextMessage(worker, runId, abort.signal);
      window.clearTimeout(timer);
      if (runSeq.current !== runId) return;
      worker.terminate();
      workerRef.current = null;
      if (result.type === 'error') throw new WorkbenchError(result.failure, result.message);
      if (result.type !== 'result') throw new WorkbenchError('preparation', 'The worker returned an unexpected message. Execution was not started.');
      setView({
        ...idleView,
        phase: 'comparing',
        summary: 'Comparing with the published expected output.',
        decompression,
        warnings: result.warnings,
      });
      const output = new Uint8Array(result.outputBytes);
      const comparison = finishComparison(input, expectedBytes, output);
      const preview = previewOutput(output, sitePolicy.previewBudgetBytes);

      const inputDigestsPromise = (async (): Promise<{
        fixtureSha256: string;
        receiptInputDigests: Record<string, StreamDigest>;
      }> => {
        if (isMultiInput && input.inputs && multiFixtures) {
          const portEntries = await Promise.all(
            Object.entries(input.inputs).map(async ([portName, asset]) => {
              const bytes = multiFixtures[portName];
              const sha256 = input.localInputs?.[portName] || Array.isArray(asset)
                ? await sha256Hex(bytes)
                : asset.sha256;
              return [portName, { bytes: bytes.byteLength, sha256 }] as const;
            }),
          );
          const digestMap = Object.fromEntries(portEntries.map(([portName, d]) => [portName, d.sha256]));
          const fixtureSha256 = await sha256Hex(new TextEncoder().encode(canonicalJson(digestMap)));
          return {
            fixtureSha256,
            receiptInputDigests: Object.fromEntries(portEntries),
          };
        }
        const portName = input.inputPortName && input.inputPortName.length > 0 ? input.inputPortName : 'input';
        const rawBytes = singleFixture ?? new Uint8Array(0);
        const sha256 = input.localInput && singleFixture
          ? await sha256Hex(singleFixture)
          : (input.input?.sha256 ?? await sha256Hex(rawBytes));
        return {
          fixtureSha256: sha256,
          receiptInputDigests: {
            [portName]: { bytes: rawBytes.byteLength, sha256 },
          },
        };
      })();

      const [outputSha256, configSha256, { fixtureSha256, receiptInputDigests }] = await Promise.all([
        sha256Hex(output),
        sha256Hex(configBytes),
        inputDigestsPromise,
      ]);
      if (runSeq.current !== runId) return;

      const receiptDecompress: ReceiptDecompressCodec = !decompression
        ? null
        : isMultiInput
          ? Object.fromEntries(requestedDecompressPorts.map((port) => [port, 'gzip' as const]))
          : 'gzip';

      setView({
        phase: 'completed',
        summary: `Completed. ${comparison.summary}`,
        comparison,
        decompression,
        preview: preview.text,
        previewTruncated: preview.truncated,
        warnings: result.warnings,
        snapshotId: input.snapshotId,
        artifactSha256: input.moduleAsset.sha256,
        fixtureSha256,
        configSha256,
        outputSha256,
        receiptTool: input.tool,
        receiptConfig: { ...input.config },
        receiptDecompress,
        receiptInputDigests,
        receiptOutputDigest: { bytes: output.byteLength, sha256: outputSha256 },
      });
    } catch (error) {
      window.clearTimeout(timer);
      workerRef.current?.terminate();
      workerRef.current = null;
      abortThisSink(error);
      if (runSeq.current !== runId) return;
      if (error instanceof DOMException && error.name === 'AbortError') return;
      const failure = error instanceof WorkbenchError ? error.failure : 'preparation';
      const message = error instanceof Error ? error.message : 'Execution failed.';
      setView({ ...idleView, phase: 'failed', failure, summary: message });
    }
  }

  return { view, run, cancel, dismiss };
}

function finishComparison(input: RunInput, expectedBytes: Uint8Array | undefined, output: Uint8Array): Comparison {
  if (input.expectation.kind === 'not-applicable') {
    return { status: 'not-applicable', summary: `Comparison not applicable. ${input.expectation.summary}` };
  }
  if (input.expectation.kind === 'unavailable') {
    const summary = input.expectation.summary.startsWith('Comparison')
      ? input.expectation.summary
      : `Comparison unavailable. ${input.expectation.summary}`;
    return { status: 'unavailable', summary };
  }
  if (!expectedBytes) {
    return { status: 'unavailable', summary: 'Comparison unavailable. Expected bytes were not loaded. This is not a pass.' };
  }
  return compareOutput(input.policy, expectedBytes, output);
}

async function finishSinkComparison(
  input: RunInput,
  expectedBytes: Uint8Array | undefined,
  outputDigestSha256: string,
): Promise<Comparison> {
  if (input.expectation.kind === 'not-applicable') {
    return { status: 'not-applicable', summary: `Comparison not applicable. ${input.expectation.summary}` };
  }
  if (input.expectation.kind === 'unavailable') {
    const summary = input.expectation.summary.startsWith('Comparison')
      ? input.expectation.summary
      : `Comparison unavailable. ${input.expectation.summary}`;
    return { status: 'unavailable', summary };
  }
  if (!expectedBytes) {
    return { status: 'unavailable', summary: 'Comparison unavailable. Expected bytes were not loaded. This is not a pass.' };
  }
  const expectedSha256 = await sha256Hex(expectedBytes);
  if (expectedSha256 === outputDigestSha256) {
    return {
      status: 'passed',
      policyId: input.expectation.policyId,
      summary: 'Passed. Streamed output SHA-256 matched the published expected output.',
    };
  }
  return {
    status: 'unavailable',
    summary: 'Comparison unavailable. Streamed output SHA-256 did not match raw expected bytes (policy-based comparison requires inline output). This is not a pass.',
  };
}

function finishLargeStreamComparison(input: RunInput): Comparison {
  if (input.expectation.kind === 'not-applicable') {
    return { status: 'not-applicable', summary: `Comparison not applicable. ${input.expectation.summary}` };
  }
  if (input.expectation.kind === 'unavailable') {
    const summary = input.expectation.summary.startsWith('Comparison')
      ? input.expectation.summary
      : `Comparison unavailable. ${input.expectation.summary}`;
    return { status: 'unavailable', summary };
  }
  return {
    status: 'unavailable',
    summary: 'Comparison unavailable. Streamed output exceeded the 32 MiB inline comparison limit. This is not a pass.',
  };
}

function nextMessage(worker: Worker, runId: number, signal: AbortSignal): Promise<WorkerResponse> {
  return new Promise((resolve, reject) => {
    const onMessage = (event: MessageEvent<WorkerResponse>) => {
      if (event.data.runId !== runId) return;
      cleanup();
      resolve(event.data);
    };
    const onError = () => {
      cleanup();
      reject(new WorkbenchError('preparation', 'The execution worker failed. Execution was not started.'));
    };
    const onAbort = () => {
      cleanup();
      reject(new DOMException('The run was stopped.', 'AbortError'));
    };
    const cleanup = () => {
      worker.removeEventListener('message', onMessage);
      worker.removeEventListener('error', onError);
      signal.removeEventListener('abort', onAbort);
    };
    if (signal.aborted) {
      onAbort();
      return;
    }
    signal.addEventListener('abort', onAbort);
    worker.addEventListener('message', onMessage);
    worker.addEventListener('error', onError);
  });
}

function nextTerminalMessage(
  worker: Worker,
  runId: number,
  signal: AbortSignal,
  onProgress: (event: WorkerProgressMessage) => void,
  onOutputChunk?: (event: WorkerOutputChunkMessage) => void,
): Promise<WorkerResponse> {
  return new Promise((resolve, reject) => {
    const onMessage = (event: MessageEvent<WorkerResponse>) => {
      if (event.data.runId !== runId) return;
      if (event.data.type === 'progress') {
        onProgress(event.data);
        return;
      }
      if (event.data.type === 'output-chunk') {
        if (onOutputChunk) {
          onOutputChunk(event.data);
        } else {
          worker.postMessage({
            type: 'output-chunk-error',
            runId,
            seq: event.data.seq,
            message: 'No output disk sink was configured for this run.',
          });
        }
        return;
      }
      cleanup();
      resolve(event.data);
    };
    const onError = () => {
      cleanup();
      reject(new WorkbenchError('preparation', 'The execution worker failed. Execution was not started.'));
    };
    const onAbort = () => {
      cleanup();
      reject(new DOMException('The run was stopped.', 'AbortError'));
    };
    const cleanup = () => {
      worker.removeEventListener('message', onMessage);
      worker.removeEventListener('error', onError);
      signal.removeEventListener('abort', onAbort);
    };
    if (signal.aborted) {
      onAbort();
      return;
    }
    signal.addEventListener('abort', onAbort);
    worker.addEventListener('message', onMessage);
    worker.addEventListener('error', onError);
  });
}
