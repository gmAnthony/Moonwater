import { WorkbenchError } from '../workbench/errors.ts';
import { sha256Hex } from './hash.ts';
import type { Asset } from './types.ts';
import { catalogAssetUrl } from './validate.ts';

export async function fetchCatalogAsset(asset: Asset, signal?: AbortSignal): Promise<Uint8Array> {
  if (asset.redistribution !== 'allowed') {
    throw new WorkbenchError('preparation', 'Redistribution is not allowed for this asset. Execution was not started.');
  }
  const response = await fetch(catalogAssetUrl(asset.path), { signal });
  if (!response.ok) {
    throw new WorkbenchError('preparation', `Asset request failed (${response.status}). Execution was not started.`);
  }
  const bytes = new Uint8Array(await response.arrayBuffer());
  if (bytes.byteLength !== asset.bytes) {
    throw new WorkbenchError('preparation', `Asset size does not match the catalog (${bytes.byteLength} bytes, catalog says ${asset.bytes}). Execution was not started.`);
  }
  const hash = await sha256Hex(bytes);
  if (hash !== asset.sha256) {
    throw new WorkbenchError('preparation', 'Asset hash does not match the catalog. Execution was not started.');
  }
  return bytes;
}
