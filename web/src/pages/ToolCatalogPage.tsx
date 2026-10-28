import { Link, useSearchParams } from 'react-router';
import { useCatalog } from '../catalog/catalog-context.ts';
import { filterTools, versionIsRunnable } from '../catalog/model.ts';

export function ToolCatalogPage() {
  const state = useCatalog();
  const [params] = useSearchParams();
  if (state.status !== 'ready') return null;
  const filters = {
    query: params.get('q') ?? '',
    domain: params.get('domain') ?? '',
    kind: params.get('kind') ?? '',
    maturity: params.get('maturity') ?? '',
    demo: params.get('demo') ?? '',
    target: params.get('target') ?? '',
  };
  const tools = filterTools(state.catalog, filters);
  return (
    <div className="space-y-4">
      <div>
        <h1 className="text-2xl font-semibold text-navy">Tools</h1>
        <p className="mt-2 max-w-3xl text-sm leading-6 text-muted">
          Search versioned contracts, evidence, and downloads. A runnable demo is a reviewed calibration module, not a scientific result.
        </p>
      </div>
      {state.catalog.snapshot.tools.length === 0 ? <p>This snapshot has no tools.</p> : null}
      {state.catalog.snapshot.tools.length > 0 && tools.length === 0 ? <p>No tools match these filters.</p> : null}
      {tools.length > 0 ? (
        <div className="overflow-x-auto rounded-md border border-line bg-card">
          <table className="w-full min-w-[40rem] border-collapse text-left text-sm">
            <caption className="sr-only">Tool versions in this snapshot</caption>
            <thead className="border-b border-line text-navy">
              <tr>
                <th className="px-3 py-2 font-medium">Name</th>
                <th className="px-3 py-2 font-medium">Version</th>
                <th className="px-3 py-2 font-medium">Maturity</th>
                <th className="px-3 py-2 font-medium">Domain</th>
                <th className="px-3 py-2 font-medium">Kind</th>
                <th className="px-3 py-2 font-medium">Demo</th>
              </tr>
            </thead>
            <tbody>
              {tools.map((tool) => {
                const next = new URLSearchParams(params);
                next.delete('example');
                next.set('tab', 'overview');
                return (
                  <tr key={`${tool.ref.id}@${tool.ref.version}`} className="border-b border-line last:border-0">
                    <td className="px-3 py-2"><Link className="font-medium text-teal" to={`/tools/${tool.ref.id}/versions/${tool.ref.version}?${next.toString()}`}>{tool.name}</Link></td>
                    <td className="px-3 py-2 font-mono text-xs">{tool.ref.version}</td>
                    <td className="px-3 py-2">{tool.maturity}</td>
                    <td className="px-3 py-2">{tool.domain}</td>
                    <td className="px-3 py-2">{tool.kind}</td>
                    <td className="px-3 py-2">{versionIsRunnable(state.catalog, tool) ? 'Runnable fixture' : 'No runnable demo'}</td>
                  </tr>
                );
              })}
            </tbody>
          </table>
        </div>
      ) : null}
    </div>
  );
}
