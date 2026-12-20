import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { describe, expect, it } from 'vitest';
import {
  type MoonwaterStreamV1Exports,
  executeStream,
  readStreamPortOrder,
  supportsStreaming,
} from './adapter.ts';

type SnapshotArtifact = {
  id: string;
  asset: { path: string };
};

type SnapshotExample = {
  id: string;
  subject: { id: string; version: string };
  executableArtifactId?: string;
  config: Record<string, unknown>;
  input?: { path: string };
};

type SnapshotJson = {
  artifacts: SnapshotArtifact[];
  examples: SnapshotExample[];
};

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const CATALOG_DIR = path.resolve(__dirname, '../../public/catalog');

function loadSnapshot(): SnapshotJson {
  return JSON.parse(fs.readFileSync(path.join(CATALOG_DIR, 'snapshot.json'), 'utf8')) as SnapshotJson;
}

async function instantiateStreamingExports(artifactPath: string): Promise<MoonwaterStreamV1Exports> {
  const bytes = fs.readFileSync(path.join(CATALOG_DIR, artifactPath));
  const { instance } = await WebAssembly.instantiate(bytes, {});
  if (!supportsStreaming(instance.exports)) {
    throw new Error(`Expected streaming exports in ${artifactPath}`);
  }
  return instance.exports;
}

function concatUint8(chunks: Uint8Array[]): Uint8Array {
  const total = chunks.reduce((sum, c) => sum + c.byteLength, 0);
  const out = new Uint8Array(total);
  let offset = 0;
  for (const chunk of chunks) {
    out.set(chunk, offset);
    offset += chunk.byteLength;
  }
  return out;
}

describe('executeStream with onOutputChunk sink', () => {
  it('streams moonwater.seq-trim over 16-byte chunks byte-identically to non-sink execution', async () => {
    const snapshot = loadSnapshot();
    const example = snapshot.examples.find((e) => e.id === 'ex-seq-trim-mott-adapter');
    expect(example).toBeDefined();
    expect(example?.input).toBeDefined();
    const artifact = snapshot.artifacts.find((a) => a.id === example?.executableArtifactId);
    expect(artifact).toBeDefined();

    const inputBytes = new Uint8Array(fs.readFileSync(path.join(CATALOG_DIR, example!.input!.path)));

    const baselineExports = await instantiateStreamingExports(artifact!.asset.path);
    const [portName] = readStreamPortOrder(baselineExports);
    const baseline = await executeStream(baselineExports, {
      inputs: { [portName]: inputBytes },
      config: example!.config,
      chunkBytes: 16,
    });
    expect(baseline.outputBytes).toBeDefined();
    expect(baseline.outputBlob.size).toBe(baseline.outputDigest.bytes);
    expect(baseline.streamedToSink).toBeUndefined();

    const sinkChunks: Uint8Array[] = [];
    let inFlight = 0;
    let maxInFlight = 0;
    const sinkExports = await instantiateStreamingExports(artifact!.asset.path);
    const streamed = await executeStream(sinkExports, {
      inputs: { [portName]: inputBytes },
      config: example!.config,
      chunkBytes: 16,
      onOutputChunk: async (chunk) => {
        inFlight += 1;
        maxInFlight = Math.max(maxInFlight, inFlight);
        await new Promise((resolve) => setTimeout(resolve, 1));
        sinkChunks.push(chunk.slice());
        inFlight -= 1;
      },
    });

    expect(streamed.streamedToSink).toBe(true);
    expect(streamed.outputBytes).toBeUndefined();
    expect(streamed.outputBlob.size).toBe(0);
    expect(streamed.outputDigest).toEqual(baseline.outputDigest);
    expect(streamed.inputDigests).toEqual(baseline.inputDigests);
    expect(maxInFlight).toBe(1);
    expect(sinkChunks.length).toBeGreaterThan(1);

    const reassembled = concatUint8(sinkChunks);
    expect(reassembled).toEqual(baseline.outputBytes);
    expect(streamed.previewBytes).toEqual(baseline.previewBytes);
  });

  it('streams moonwater.seq-stats JSON reducer output identically without accumulating outputBlob', async () => {
    const snapshot = loadSnapshot();
    const example = snapshot.examples.find((e) => e.id === 'ex-seq-stats-fasta');
    expect(example).toBeDefined();
    const artifact = snapshot.artifacts.find((a) => a.id === example?.executableArtifactId);
    expect(artifact).toBeDefined();

    const inputBytes = new Uint8Array(fs.readFileSync(path.join(CATALOG_DIR, example!.input!.path)));

    const baselineExports = await instantiateStreamingExports(artifact!.asset.path);
    const [portName] = readStreamPortOrder(baselineExports);
    const baseline = await executeStream(baselineExports, {
      inputs: { [portName]: inputBytes },
      config: example!.config,
      chunkBytes: 16,
    });

    const sinkChunks: Uint8Array[] = [];
    const sinkExports = await instantiateStreamingExports(artifact!.asset.path);
    const streamed = await executeStream(sinkExports, {
      inputs: { [portName]: inputBytes },
      config: example!.config,
      chunkBytes: 16,
      onOutputChunk: (chunk) => {
        // Simulate transferring/mutating the caller-owned chunk buffer to confirm preview isolation.
        sinkChunks.push(chunk.slice());
        chunk.fill(0xff);
      },
    });

    expect(streamed.streamedToSink).toBe(true);
    expect(streamed.outputBytes).toBeUndefined();
    expect(streamed.outputBlob.size).toBe(0);
    expect(streamed.outputDigest).toEqual(baseline.outputDigest);
    expect(concatUint8(sinkChunks)).toEqual(baseline.outputBytes);
    // Preview buffer must not be corrupted by caller mutating the chunk handed to onOutputChunk.
    expect(streamed.previewBytes).toEqual(baseline.previewBytes);
  });

  it('propagates sink write errors cleanly', async () => {
    const snapshot = loadSnapshot();
    const example = snapshot.examples.find((e) => e.id === 'ex-seq-revcomp-fastq');
    expect(example).toBeDefined();
    const artifact = snapshot.artifacts.find((a) => a.id === example?.executableArtifactId);
    expect(artifact).toBeDefined();

    const inputBytes = new Uint8Array(fs.readFileSync(path.join(CATALOG_DIR, example!.input!.path)));
    const exports = await instantiateStreamingExports(artifact!.asset.path);
    const [portName] = readStreamPortOrder(exports);

    await expect(
      executeStream(exports, {
        inputs: { [portName]: inputBytes },
        config: example!.config,
        chunkBytes: 16,
        onOutputChunk: async () => {
          throw new Error('Simulated disk full');
        },
      }),
    ).rejects.toThrow('Simulated disk full');
  });
});
