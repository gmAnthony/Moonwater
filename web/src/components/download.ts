export function downloadJson(filename: string, value: unknown) {
  const bytes = new TextEncoder().encode(`${JSON.stringify(value, null, 2)}\n`);
  downloadBytes(filename, bytes, 'application/json');
}

export function downloadBytes(filename: string, bytes: Uint8Array, mediaType: string) {
  const blob = new Blob([bytes.slice().buffer], { type: mediaType });
  downloadBlob(filename, blob);
}

export function downloadBlob(filename: string, blob: Blob) {
  const url = URL.createObjectURL(blob);
  const link = document.createElement('a');
  link.href = url;
  link.download = filename;
  link.click();
  URL.revokeObjectURL(url);
}
