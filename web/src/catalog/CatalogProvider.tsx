import { useEffect, useState, type ReactNode } from 'react';
import { CatalogContext, type CatalogState } from './catalog-context.ts';
import { catalogUrl, validateCatalog } from './validate.ts';

export function CatalogProvider({ children }: { children: ReactNode }) {
  const [state, setState] = useState<CatalogState>({ status: 'loading' });

  useEffect(() => {
    let cancelled = false;
    Promise.all([fetch(catalogUrl('snapshot.json')), fetch(catalogUrl('documents.json'))])
      .then(async ([snapshotResponse, documentsResponse]) => {
        if (!snapshotResponse.ok || !documentsResponse.ok) {
          throw new Error('Catalog failed to load. The snapshot request did not succeed.');
        }
        const snapshot = await snapshotResponse.json() as unknown;
        const documents = await documentsResponse.json() as unknown;
        const result = await validateCatalog(snapshot, documents);
        if (!result.ok) throw new Error(`Catalog failed to load.\n${result.errors.slice(0, 12).join('\n')}`);
        return result.catalog;
      })
      .then((catalog) => {
        if (!cancelled) setState({ status: 'ready', catalog });
      })
      .catch((error: unknown) => {
        if (cancelled) return;
        const message = error instanceof Error ? error.message : 'Catalog failed to load.';
        setState({ status: 'error', message: message.includes('Catalog failed to load') ? message : `Catalog failed to load. ${message}` });
      });
    return () => {
      cancelled = true;
    };
  }, []);

  return <CatalogContext.Provider value={state}>{children}</CatalogContext.Provider>;
}
