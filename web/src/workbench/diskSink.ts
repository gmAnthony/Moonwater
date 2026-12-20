import type { OutputWritableSink } from './useWorkbench.ts';

type SaveFileWritable = {
  write: (data: Uint8Array<ArrayBuffer>) => Promise<void>;
  close: () => Promise<void>;
  abort: (reason?: unknown) => Promise<void>;
};

type SaveFileHandle = {
  name: string;
  createWritable: () => Promise<SaveFileWritable>;
};

type ShowSaveFilePickerFn = (options?: { suggestedName?: string }) => Promise<SaveFileHandle>;

export function getSaveFilePicker(): ShowSaveFilePickerFn | null {
  if (typeof window === 'undefined') return null;
  const candidate = (window as { showSaveFilePicker?: unknown }).showSaveFilePicker;
  return typeof candidate === 'function' ? (candidate as ShowSaveFilePickerFn) : null;
}

export function hasSaveFilePickerSupport(): boolean {
  return getSaveFilePicker() !== null;
}

/**
 * Prompt the user for a local writable file via `window.showSaveFilePicker` and
 * return an `OutputWritableSink` adapter. Returns `null` if unavailable, canceled
 * (`AbortError`), or unable to open a writable handle.
 */
export async function pickSaveFileSink(suggestedName: string): Promise<OutputWritableSink | null> {
  const picker = getSaveFilePicker();
  if (!picker) return null;
  let handle: SaveFileHandle;
  try {
    handle = await picker({ suggestedName });
  } catch {
    return null;
  }
  let writable: SaveFileWritable;
  try {
    writable = await handle.createWritable();
  } catch {
    return null;
  }
  return {
    filename: handle.name,
    write: async (chunk) => {
      await writable.write(chunk.slice());
    },
    close: async () => {
      await writable.close();
    },
    abort: async (reason) => {
      await writable.abort(reason);
    },
  };
}
