import { Link, useSearchParams } from 'react-router';
import { useCatalog } from '../catalog/catalog-context.ts';
import { filterTools, versionIsRunnable } from '../catalog/model.ts';
import { Highlight, StatusBadge } from '../components/design.tsx';
import { maturityKind } from '../components/status.ts';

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
    <div className="space-y-6">
      <div className="mw-measure">
        <h1 className="mw-title">Tools</h1>
        <p className="mw-muted mt-2">
          Search versioned contracts, copyable source, evidence, and downloads. Browser runs execute locally on small fixtures and do not replace scientific validation.
        </p>
      </div>
      {state.catalog.snapshot.tools.length === 0 ? <p className="mw-prose">This snapshot has no tools.</p> : null}
      {state.catalog.snapshot.tools.length > 0 && tools.length === 0 ? <p className="mw-prose">No tools match these filters.</p> : null}
      {tools.length > 0 ? (
        <div className="mw-table-wrap">
          <table className="mw-table min-w-[40rem]">
            <caption className="sr-only">Tool versions in this snapshot</caption>
            <thead>
              <tr>
                <th>Name</th>
                <th>Version</th>
                <th>Maturity</th>
                <th>Domain</th>
                <th>Kind</th>
                <th>Demo</th>
              </tr>
            </thead>
            <tbody>
              {tools.map((tool) => {
                const next = new URLSearchParams(params);
                next.delete('example');
                next.set('tab', 'overview');
                const isFixture = tool.ref.id.startsWith('dev.') || tool.ref.id.startsWith('fixture.');
                return (
                  <tr key={`${tool.ref.id}@${tool.ref.version}`}>
                    <td><Link className="mw-link font-medium" to={`/tools/${tool.ref.id}/versions/${tool.ref.version}?${next.toString()}`}><Highlight text={tool.name} query={filters.query} /></Link></td>
                    <td className="mw-numeric">{tool.ref.version}</td>
                    <td><StatusBadge kind={maturityKind(tool.maturity)}>{tool.maturity}</StatusBadge></td>
                    <td>{tool.domain}</td>
                    <td>{tool.kind}</td>
                    <td>{versionIsRunnable(state.catalog, tool) ? (isFixture ? 'Runnable fixture' : 'Runnable WASM') : 'No runnable demo'}</td>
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
