import { describe, expect, it } from 'vitest';
import { canonicalJson, sha256Hex } from '../catalog/hash.ts';
import {
  type MoonwaterStreamV1Exports,
  type StreamProgressEvent,
  executeStream,
  readStreamPortOrder,
  supportsStreaming,
} from './adapter.ts';
import { DEFAULT_STREAM_MAX_DECOMPRESSED_BYTES } from './environment.ts';
import { WorkbenchError } from './errors.ts';
import { buildToolReceipt } from './receipt.ts';

type SyntheticHarnessOptions = {
  abiVersion?: 1 | 2;
  streamAbiVersion?: number;
  portOrder: string[];
  /** Emit output incrementally on push/end_port instead of only in finish. */
  emitIncrementally?: boolean;
  /** Grow WebAssembly.Memory during the first push to verify buffer re-acquisition. */
  growMemoryOnPush?: boolean;
  /** Inject a specific status error on a lifecycle hook. */
  failAt?: {
    stage: 'begin' | 'push' | 'end_port' | 'finish';
    status: 2 | 3 | 4;
    body: Record<string, unknown>;
    /** Optional 1-based push index to fail on. */
    pushCall?: number;
  };
  /** Throw a JS error simulating a WASM trap. */
  trapAt?: 'begin' | 'push' | 'end_port' | 'finish';
};

function createSyntheticStreamModule(options: SyntheticHarnessOptions) {
  const memory = new WebAssembly.Memory({ initial: 4, maximum: 64 });
  const encoder = new TextEncoder();
  const decoder = new TextDecoder();

  // Simple bump allocator + active allocation ledger so tests can prove zero leaks.
  let heapPtr = 4096;
  const activeAllocs = new Map<number, number>();
  let outputPtr = 0;
  let outputLen = 0;
  let outputArenaBase = 256;

  const events: string[] = [];
  let capturedConfig: unknown = null;
  let capturedMeta: unknown = null;
  const portBuffers = new Map<string, number[]>();
  let pushCount = 0;
  let grewOnce = false;

  function ensureCapacity(endOffset: number) {
    while (endOffset > memory.buffer.byteLength) {
      memory.grow(1);
    }
  }

  function writeOutput(bytes: Uint8Array) {
    if (bytes.byteLength === 0) {
      outputPtr = 0;
      outputLen = 0;
      return;
    }
    // Place output in a dedicated upper region so it never collides with bump-allocated inputs.
    const ptr = heapPtr;
    heapPtr += bytes.byteLength + 16;
    ensureCapacity(heapPtr);
    new Uint8Array(memory.buffer, ptr, bytes.byteLength).set(bytes);
    outputPtr = ptr;
    outputLen = bytes.byteLength;
    outputArenaBase = ptr;
  }

  function clearOutput() {
    outputPtr = 0;
    outputLen = 0;
  }

  const exports: MoonwaterStreamV1Exports = {
    memory,
    mw_abi_version: () => options.abiVersion ?? 1,
    mw_alloc: (len: number) => {
      if (len === 0) return 0;
      const ptr = heapPtr;
      heapPtr += len + 16;
      ensureCapacity(heapPtr);
      activeAllocs.set(ptr, len);
      return ptr;
    },
    mw_dealloc: (ptr: number, len: number) => {
      const recorded = activeAllocs.get(ptr);
      if (recorded !== len) {
        throw new Error(`Mismatched mw_dealloc(${ptr}, ${len}); expected ${String(recorded)}`);
      }
      activeAllocs.delete(ptr);
    },
    mw_execute: () => 0,
    mw_output_ptr: () => outputPtr,
    mw_output_len: () => outputLen,
    mw_stream_abi_version: () => options.streamAbiVersion ?? 1,
    mw_stream_port_order: () => {
      writeOutput(encoder.encode(JSON.stringify(options.portOrder)));
      return 0;
    },
    mw_stream_begin: (configPtr, configLen, metaPtr, metaLen) => {
      clearOutput();
      events.push('begin');
      if (options.trapAt === 'begin') throw new Error('wasm unreachable');
      const cfgText = decoder.decode(new Uint8Array(memory.buffer, configPtr, configLen));
      const metaText = decoder.decode(new Uint8Array(memory.buffer, metaPtr, metaLen));
      capturedConfig = JSON.parse(cfgText);
      capturedMeta = JSON.parse(metaText);
      portBuffers.clear();
      pushCount = 0;
      if (options.failAt?.stage === 'begin') {
        writeOutput(encoder.encode(JSON.stringify(options.failAt.body)));
        return options.failAt.status;
      }
      if (options.emitIncrementally) {
        writeOutput(encoder.encode('HDR\n'));
      }
      return 0;
    },
    mw_stream_push: (portPtr, portLen, chunkPtr, chunkLen) => {
      clearOutput();
      pushCount += 1;
      const port = decoder.decode(new Uint8Array(memory.buffer, portPtr, portLen));
      const chunk = new Uint8Array(memory.buffer, chunkPtr, chunkLen).slice();
      events.push(`push:${port}:${chunkLen}`);
      if (options.trapAt === 'push') throw new Error('wasm unreachable');
      if (options.failAt?.stage === 'push' && (!options.failAt.pushCall || options.failAt.pushCall === pushCount)) {
        writeOutput(encoder.encode(JSON.stringify(options.failAt.body)));
        return options.failAt.status;
      }
      if (options.growMemoryOnPush && !grewOnce) {
        memory.grow(2);
        grewOnce = true;
      }
      let buf = portBuffers.get(port);
      if (!buf) {
        buf = [];
        portBuffers.set(port, buf);
      }
      for (let i = 0; i < chunk.byteLength; i += 1) {
        buf.push(chunk[i]);
      }
      if (options.emitIncrementally) {
        // Uppercase ASCII bytes incrementally so chunk splits still yield byte-identical output!
        const transformed = new Uint8Array(chunk.byteLength);
        for (let i = 0; i < chunk.byteLength; i += 1) {
          const b = chunk[i];
          transformed[i] = b >= 0x61 && b <= 0x7a ? b - 32 : b;
        }
        writeOutput(transformed);
      }
      return 0;
    },
    mw_stream_end_port: (portPtr, portLen) => {
      clearOutput();
      const port = decoder.decode(new Uint8Array(memory.buffer, portPtr, portLen));
      events.push(`end:${port}`);
      if (options.trapAt === 'end_port') throw new Error('wasm unreachable');
      if (options.failAt?.stage === 'end_port') {
        writeOutput(encoder.encode(JSON.stringify(options.failAt.body)));
        return options.failAt.status;
      }
      if (!portBuffers.has(port)) portBuffers.set(port, []);
      if (options.emitIncrementally) {
        writeOutput(encoder.encode(`\n--END:${port}--\n`));
      }
      return 0;
    },
    mw_stream_finish: () => {
      clearOutput();
      events.push('finish');
      if (options.trapAt === 'finish') throw new Error('wasm unreachable');
      if (options.failAt?.stage === 'finish') {
        writeOutput(encoder.encode(JSON.stringify(options.failAt.body)));
        return options.failAt.status;
      }
      if (options.emitIncrementally) {
        writeOutput(encoder.encode('TAIL\n'));
        return 0;
      }
      const summary: Record<string, { bytes: number; checksum: number; text: string }> = {};
      for (const port of options.portOrder) {
        const bytes = new Uint8Array(portBuffers.get(port) ?? []);
        let checksum = 0;
        for (let i = 0; i < bytes.byteLength; i += 1) {
          checksum = (checksum + bytes[i] * ((i % 251) + 1)) % 1_000_000_007;
        }
        summary[port] = {
          bytes: bytes.byteLength,
          checksum,
          text: decoder.decode(bytes),
        };
      }
      writeOutput(encoder.encode(canonicalJson({ config: capturedConfig, ports: summary })));
      return 0;
    },
  };

  return {
    exports,
    events,
    getActiveAllocCount: () => activeAllocs.size,
    getCapturedConfig: () => capturedConfig,
    getCapturedMeta: () => capturedMeta,
    getOutputArenaBase: () => outputArenaBase,
  };
}

describe('moonwater-stream-v1 browser adapter (ADR-0013)', () => {
  it('detects streaming exports via supportsStreaming and reads canonical port order', () => {
    const valid = createSyntheticStreamModule({ portOrder: ['targets', 'alignments'] });
    expect(supportsStreaming(valid.exports)).toBe(true);
    expect(readStreamPortOrder(valid.exports)).toEqual(['targets', 'alignments']);

    const wrongVersion = createSyntheticStreamModule({
      portOrder: ['alignments'],
      streamAbiVersion: 2,
    });
    expect(supportsStreaming(wrongVersion.exports)).toBe(false);

    expect(supportsStreaming({})).toBe(false);
    expect(supportsStreaming(null)).toBe(false);
  });

  it('preserves byte-identical output and SHA-256 receipts across 7 B, 64 B, and 1024 B chunks (including memory.grow)', async () => {
    const encoder = new TextEncoder();
    const targets = encoder.encode('chr1\t100\t250\ttarget_a\nchr2\t400\t900\ttarget_b\n');
    const alignments = encoder.encode(
      Array.from({ length: 40 }, (_, i) => `read_${i}\tchr1\t${100 + i * 3}\tACGTACGTacgt\n`).join(''),
    );
    const expectedTargetsSha = await sha256Hex(targets);
    const expectedAlignmentsSha = await sha256Hex(alignments);

    const results = [];
    for (const chunkBytes of [7, 64, 1024]) {
      const harness = createSyntheticStreamModule({
        abiVersion: 2,
        portOrder: ['targets', 'alignments'],
        emitIncrementally: true,
        growMemoryOnPush: true,
      });
      const progress: StreamProgressEvent[] = [];

      // Supply ports in reverse JS key order to prove required portOrder is enforced.
      const res = await executeStream(harness.exports, {
        inputs: {
          alignments,
          targets,
        },
        config: { minMapq: 20 },
        chunkBytes,
        onProgress: (ev) => progress.push(ev),
      });

      expect(harness.getActiveAllocCount()).toBe(0);
      expect(harness.getCapturedMeta()).toEqual({
        maxDecompressedBytes: DEFAULT_STREAM_MAX_DECOMPRESSED_BYTES,
      });
      expect(harness.getCapturedConfig()).toEqual({ minMapq: 20 });

      // Verify strict multi-port ingestion order: all targets pushes + end:targets before alignments.
      const endTargetsIdx = harness.events.indexOf('end:targets');
      const firstAlignPushIdx = harness.events.findIndex((e) => e.startsWith('push:alignments:'));
      expect(endTargetsIdx).toBeGreaterThan(0);
      expect(firstAlignPushIdx).toBeGreaterThan(endTargetsIdx);
      expect(harness.events.at(-1)).toBe('finish');

      // Verify progress events cover both ports monotonically up to totalBytes.
      const targetProgress = progress.filter((e) => e.port === 'targets');
      const alignProgress = progress.filter((e) => e.port === 'alignments');
      expect(targetProgress.at(-1)).toEqual({
        port: 'targets',
        bytesProcessed: targets.byteLength,
        totalBytes: targets.byteLength,
        chunkBytes,
      });
      expect(alignProgress.at(-1)).toEqual({
        port: 'alignments',
        bytesProcessed: alignments.byteLength,
        totalBytes: alignments.byteLength,
        chunkBytes,
      });

      // Verify incremental SHA-256 input & output digests match crypto.subtle.digest.
      expect(res.inputDigests).toEqual({
        targets: { bytes: targets.byteLength, sha256: expectedTargetsSha },
        alignments: { bytes: alignments.byteLength, sha256: expectedAlignmentsSha },
      });
      expect(res.outputBytes).toBeDefined();
      const expectedOutSha = await sha256Hex(res.outputBytes!);
      expect(res.outputDigest).toEqual({
        bytes: res.outputBytes!.byteLength,
        sha256: expectedOutSha,
      });

      const receipt = buildToolReceipt({
        tool: { id: 'moonwater.synthetic-stream', version: '0.1.0' },
        config: { minMapq: 20 },
        decompress: null,
        inputs: res.inputDigests,
        output: res.outputDigest,
      });
      results.push({ outputBytes: res.outputBytes!, outputDigest: res.outputDigest, receipt });
    }

    // Chunk-size invariance: 7 B, 64 B, and 1024 B produce byte-identical outputs and receipts.
    expect(results[1].outputBytes).toEqual(results[0].outputBytes);
    expect(results[2].outputBytes).toEqual(results[0].outputBytes);
    expect(results[1].outputDigest).toEqual(results[0].outputDigest);
    expect(results[2].outputDigest).toEqual(results[0].outputDigest);
    expect(results[1].receipt).toBe(results[0].receipt);
    expect(results[2].receipt).toBe(results[0].receipt);
  });

  it('streams Blob/File inputs via slice().arrayBuffer() without ever calling whole-blob arrayBuffer()', async () => {
    const payload = new TextEncoder().encode('>s1\nacgtacgtACGT\n>s2\nGGGGccccTTTT\n');
    const expectedSha = await sha256Hex(payload);
    const backingBlob = new Blob([payload], { type: 'text/plain' });
    let wholeArrayBufferCalled = false;
    let sliceCount = 0;

    // Wrap Blob in a proxy that traps whole-blob arrayBuffer() while delegating slice().
    const guardedBlob = Object.create(backingBlob) as Blob;
    Object.defineProperty(guardedBlob, 'size', { get: () => backingBlob.size });
    Object.defineProperty(guardedBlob, 'arrayBuffer', {
      value: () => {
        wholeArrayBufferCalled = true;
        return Promise.reject(new Error('Whole-file arrayBuffer() must never be called during streaming!'));
      },
    });
    Object.defineProperty(guardedBlob, 'slice', {
      value: (start?: number, end?: number, contentType?: string) => {
        sliceCount += 1;
        return backingBlob.slice(start, end, contentType);
      },
    });

    const harness = createSyntheticStreamModule({ portOrder: ['sequences'] });
    const result = await executeStream(harness.exports, {
      inputs: { sequences: guardedBlob },
      config: { format: 'fasta' },
      chunkBytes: 11,
    });

    expect(wholeArrayBufferCalled).toBe(false);
    expect(sliceCount).toBe(Math.ceil(payload.byteLength / 11));
    expect(harness.getActiveAllocCount()).toBe(0);
    expect(result.inputDigests.sequences).toEqual({
      bytes: payload.byteLength,
      sha256: expectedSha,
    });
    const blobBytes = new Uint8Array(await result.outputBlob.arrayBuffer());
    expect(blobBytes).toEqual(result.outputBytes);
  });

  it('omits contiguous outputBytes when output exceeds inlineOutputLimitBytes while preserving outputBlob and outputDigest', async () => {
    const payload = new TextEncoder().encode('abcdefghij'.repeat(20)); // 200 bytes
    const harness = createSyntheticStreamModule({
      portOrder: ['sequences'],
      emitIncrementally: true,
    });

    const result = await executeStream(harness.exports, {
      inputs: { sequences: payload },
      config: {},
      chunkBytes: 32,
      inlineOutputLimitBytes: 64,
    });

    expect(result.outputBytes).toBeUndefined();
    const blobBytes = new Uint8Array(await result.outputBlob.arrayBuffer());
    expect(blobBytes.byteLength).toBeGreaterThan(64);
    expect(result.outputDigest).toEqual({
      bytes: blobBytes.byteLength,
      sha256: await sha256Hex(blobBytes),
    });
    expect(result.previewBytes.byteLength).toBeGreaterThan(0);
  });

  it('maps STATUS_INPUT (2), STATUS_CONFIG (3), STATUS_LIMIT (4), traps, and port mismatches cleanly with zero alloc leaks', async () => {
    const payload = new TextEncoder().encode('sample-input-data');

    const inputErr = createSyntheticStreamModule({
      portOrder: ['alignments'],
      failAt: { stage: 'push', status: 2, body: { kind: 'invalid_bam_magic', message: 'Not a BAM file' } },
    });
    await expect(
      executeStream(inputErr.exports, { inputs: { alignments: payload }, config: {}, chunkBytes: 8 }),
    ).rejects.toMatchObject({ failure: 'input', message: expect.stringContaining('[invalid_bam_magic] Not a BAM file') });
    expect(inputErr.getActiveAllocCount()).toBe(0);

    const configErr = createSyntheticStreamModule({
      portOrder: ['alignments'],
      failAt: { stage: 'begin', status: 3, body: { kind: 'invalid_config', message: 'Bad threshold' } },
    });
    await expect(
      executeStream(configErr.exports, { inputs: { alignments: payload }, config: { bad: true }, chunkBytes: 8 }),
    ).rejects.toMatchObject({ failure: 'config', message: expect.stringContaining('[invalid_config] Bad threshold') });
    expect(configErr.getActiveAllocCount()).toBe(0);

    const limitErr = createSyntheticStreamModule({
      portOrder: ['alignments'],
      failAt: { stage: 'finish', status: 4, body: { kind: 'decompressed_limit', message: 'Exceeded 4 GiB' } },
    });
    await expect(
      executeStream(limitErr.exports, { inputs: { alignments: payload }, config: {}, chunkBytes: 8 }),
    ).rejects.toMatchObject({ failure: 'limit', message: expect.stringContaining('[decompressed_limit] Exceeded 4 GiB') });
    expect(limitErr.getActiveAllocCount()).toBe(0);

    const trapMod = createSyntheticStreamModule({
      portOrder: ['alignments'],
      trapAt: 'push',
    });
    await expect(
      executeStream(trapMod.exports, { inputs: { alignments: payload }, config: {}, chunkBytes: 8 }),
    ).rejects.toBeInstanceOf(WorkbenchError);
    expect(trapMod.getActiveAllocCount()).toBe(0);

    const portMismatch = createSyntheticStreamModule({ portOrder: ['targets', 'alignments'] });
    await expect(
      executeStream(portMismatch.exports, { inputs: { targets: payload }, config: {} }),
    ).rejects.toMatchObject({ failure: 'config', message: expect.stringContaining('Missing required streaming input port "alignments"') });
    await expect(
      executeStream(portMismatch.exports, {
        inputs: { targets: payload, alignments: payload, extra: payload },
        config: {},
      }),
    ).rejects.toMatchObject({ failure: 'config', message: expect.stringContaining('Unexpected streaming input port "extra"') });
  });

  it('handles 0-byte empty ports cleanly and hashes empty bytes accurately', async () => {
    const harness = createSyntheticStreamModule({ portOrder: ['sequences'] });
    const progress: StreamProgressEvent[] = [];
    const result = await executeStream(harness.exports, {
      inputs: { sequences: new Uint8Array(0) },
      config: {},
      chunkBytes: 64,
      onProgress: (ev) => progress.push(ev),
    });

    expect(harness.getActiveAllocCount()).toBe(0);
    expect(progress).toEqual([{ port: 'sequences', bytesProcessed: 0, totalBytes: 0, chunkBytes: 64 }]);
    expect(result.inputDigests.sequences).toEqual({
      bytes: 0,
      sha256: 'e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855',
    });
  });

  it('streams variadic moonwater-stream-v2 ports with endItem boundaries, progress itemIndex/itemCount, and canonical variadic digest', async () => {
    const encoder = new TextEncoder();
    const decoder = new TextDecoder();
    const memory = new WebAssembly.Memory({ initial: 4 });
    const activeAllocs = new Map<number, number>();
    let heapPtr = 4096;
    let outputPtr = 0;
    let outputLen = 0;
    const events: string[] = [];
    const itemsReceived: Uint8Array[] = [];
    let currentItem: number[] = [];

    const writeOut = (bytes: Uint8Array) => {
      if (bytes.byteLength === 0) {
        outputPtr = 0;
        outputLen = 0;
        return;
      }
      const ptr = heapPtr;
      heapPtr += bytes.byteLength + 16;
      new Uint8Array(memory.buffer, ptr, bytes.byteLength).set(bytes);
      outputPtr = ptr;
      outputLen = bytes.byteLength;
    };

    const exports: MoonwaterStreamV1Exports = {
      memory,
      mw_alloc: (len) => {
        if (len === 0) return 0;
        const ptr = heapPtr;
        heapPtr += len + 16;
        activeAllocs.set(ptr, len);
        return ptr;
      },
      mw_dealloc: (ptr, len) => {
        expect(activeAllocs.get(ptr)).toBe(len);
        activeAllocs.delete(ptr);
      },
      mw_output_ptr: () => outputPtr,
      mw_output_len: () => outputLen,
      mw_stream_abi_version: () => 2,
      mw_stream_port_order: () => {
        writeOut(encoder.encode('["alignments"]'));
        return 0;
      },
      mw_stream_port_specs: () => {
        writeOut(encoder.encode('[{"name":"alignments","variadic":true,"minItems":1}]'));
        return 0;
      },
      mw_stream_begin: () => {
        outputPtr = 0;
        outputLen = 0;
        events.push('begin');
        return 0;
      },
      mw_stream_push: (portPtr, portLen, chunkPtr, chunkLen) => {
        outputPtr = 0;
        outputLen = 0;
        const port = decoder.decode(new Uint8Array(memory.buffer, portPtr, portLen));
        const chunk = new Uint8Array(memory.buffer, chunkPtr, chunkLen).slice();
        events.push(`push:${port}:${chunk.byteLength}`);
        for (const b of chunk) currentItem.push(b);
        return 0;
      },
      mw_stream_end_item: (portPtr, portLen) => {
        const port = decoder.decode(new Uint8Array(memory.buffer, portPtr, portLen));
        events.push(`end_item:${port}`);
        const itemBytes = new Uint8Array(currentItem);
        itemsReceived.push(itemBytes);
        currentItem = [];
        writeOut(encoder.encode(`[${decoder.decode(itemBytes)}]`));
        return 0;
      },
      mw_stream_end_port: (portPtr, portLen) => {
        outputPtr = 0;
        outputLen = 0;
        const port = decoder.decode(new Uint8Array(memory.buffer, portPtr, portLen));
        events.push(`end_port:${port}`);
        return 0;
      },
      mw_stream_finish: () => {
        events.push('finish');
        writeOut(encoder.encode('|DONE'));
        return 0;
      },
    };

    const item1 = encoder.encode('batch1');
    const item2 = encoder.encode('batch2-longer');
    const progress: StreamProgressEvent[] = [];

    const result = await executeStream(exports, {
      inputs: { alignments: [item1, item2] },
      config: {},
      chunkBytes: 4,
      onProgress: (ev) => progress.push(ev),
    });

    expect(activeAllocs.size).toBe(0);
    expect(decoder.decode(result.outputBytes)).toBe('[batch1][batch2-longer]|DONE');
    expect(events).toEqual([
      'begin',
      'push:alignments:4',
      'push:alignments:2',
      'end_item:alignments',
      'push:alignments:4',
      'push:alignments:4',
      'push:alignments:4',
      'push:alignments:1',
      'end_item:alignments',
      'end_port:alignments',
      'finish',
    ]);
    expect(itemsReceived.map((b) => decoder.decode(b))).toEqual(['batch1', 'batch2-longer']);
    expect(progress[0]).toMatchObject({ port: 'alignments', itemIndex: 0, itemCount: 2 });
    expect(progress[progress.length - 1]).toMatchObject({ port: 'alignments', itemIndex: 1, itemCount: 2 });

    const expectedVariadicSha = await sha256Hex(
      encoder.encode(
        JSON.stringify([
          { bytes: item1.byteLength, sha256: await sha256Hex(item1) },
          { bytes: item2.byteLength, sha256: await sha256Hex(item2) },
        ]),
      ),
    );
    expect(result.inputDigests.alignments).toEqual({
      bytes: item1.byteLength + item2.byteLength,
      sha256: expectedVariadicSha,
    });
  });
});
