/**
 * Deterministic synthetic FASTQ for the home-page demo. Not sequencing data:
 * uniform random bases with a sprinkle of N, and Phred+33 qualities that fall
 * off along the read, from a fixed seed so every visitor gets the same bytes.
 */

const BASES = 'ACGT';

/** mulberry32: tiny seeded PRNG, good enough for demo data. */
function rng(seed: number): () => number {
  let a = seed >>> 0;
  return () => {
    a = (a + 0x6d2b79f5) >>> 0;
    let t = a;
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

export const SYNTHETIC_SEED = 20261224;
export const READ_LENGTH = 150;

export function syntheticFastq(reads: number, seed = SYNTHETIC_SEED): Uint8Array<ArrayBuffer> {
  const next = rng(seed);
  const encoder = new TextEncoder();
  const recordBytes = 2 * READ_LENGTH + 32;
  const out = new Uint8Array(reads * recordBytes);
  let at = 0;
  const seq = new Uint8Array(READ_LENGTH);
  const qual = new Uint8Array(READ_LENGTH);
  for (let r = 0; r < reads; r++) {
    // Reads vary in length a little so the length filter has something to do.
    const len = READ_LENGTH - Math.floor(next() * next() * 60);
    for (let i = 0; i < len; i++) {
      seq[i] = next() < 0.004 ? 78 /* N */ : BASES.charCodeAt(Math.floor(next() * 4));
      const q = Math.max(2, Math.min(40, Math.round(38 - (i / READ_LENGTH) * 14 + (next() - 0.5) * 8)));
      qual[i] = 33 + q;
    }
    const header = encoder.encode(`@synthetic_${r + 1}\n`);
    out.set(header, at);
    at += header.length;
    out.set(seq.subarray(0, len), at);
    at += len;
    out[at++] = 10;
    out[at++] = 43; // '+'
    out[at++] = 10;
    out.set(qual.subarray(0, len), at);
    at += len;
    out[at++] = 10;
  }
  return out.slice(0, at);
}
