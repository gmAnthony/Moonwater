import { hexOfBytes } from '../../../packages/moonwater-wasm/src/canonical.ts';

export { canonicalJson, hexOfBytes, isDigest } from '../../../packages/moonwater-wasm/src/canonical.ts';

export async function sha256Hex(bytes: ArrayBuffer | ArrayBufferView): Promise<string> {
  const copy = new Uint8Array(bytes.byteLength);
  copy.set(ArrayBuffer.isView(bytes) ? new Uint8Array(bytes.buffer, bytes.byteOffset, bytes.byteLength) : new Uint8Array(bytes));
  const digest = await crypto.subtle.digest('SHA-256', copy);
  return hexOfBytes(new Uint8Array(digest));
}
