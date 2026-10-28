import { NavLink, Outlet, useLocation, useSearchParams } from 'react-router';
import { useState } from 'react';
import { useCatalog } from '../catalog/catalog-context.ts';
import { catalogDomains, catalogTargets, filterTools, refKey } from '../catalog/model.ts';
import { KINDS, MATURITIES } from '../catalog/types.ts';
import { StatusBadge, ThemeSelect } from './design.tsx';
import { maturityKind } from './status.ts';

export function AppShell() {
  const state = useCatalog();
  const location = useLocation();
  const [params, setParams] = useSearchParams();
  const [navOpen, setNavOpen] = useState(false);
  const section = location.pathname.startsWith('/recipes') ? 'recipes' : location.pathname.startsWith('/tools') ? 'tools' : 'none';
  const filters = {
    query: params.get('q') ?? '',
    domain: params.get('domain') ?? '',
    kind: params.get('kind') ?? '',
    maturity: params.get('maturity') ?? '',
    demo: params.get('demo') ?? '',
    target: params.get('target') ?? '',
  };

  function update(key: string, value: string) {
    const next = new URLSearchParams(params);
    if (value) next.set(key, value);
    else next.delete(key);
    setParams(next);
  }

  function clearFilters() {
    const next = new URLSearchParams(params);
    for (const key of ['q', 'domain', 'kind', 'maturity', 'demo', 'target']) next.delete(key);
    setParams(next);
  }

  const catalog = state.status === 'ready' ? state.catalog : undefined;
  const tools = catalog ? filterTools(catalog, filters) : [];
  const recipes = catalog?.documents.recipes.filter((recipe) => {
    const query = filters.query.trim().toLowerCase();
    if (!query) return true;
    return recipe.name.toLowerCase().includes(query) || recipe.summary.toLowerCase().includes(query);
  }) ?? [];
  return (
    <div className="min-h-screen">
      <a href="#main" className="sr-only focus:not-sr-only focus:fixed focus:top-3 focus:left-3 focus:z-20 focus:bg-paper-raised focus:px-3 focus:py-2">Skip to content</a>
      <header className="mw-header">
        <div className="flex flex-wrap items-center justify-between gap-3 px-4 py-3 lg:px-8">
          <div>
            <p className="mw-wordmark">Moonwater</p>
            <p className="mw-muted">
              {catalog ? `Catalog · snapshot ${catalog.snapshot.snapshotId}. Development fixtures only.` : 'Loading snapshot.'}
            </p>
          </div>
          <div className="flex flex-wrap items-end gap-6">
            <nav aria-label="Primary" className="mw-nav">
              <NavLink to="/tools">Tools</NavLink>
              <NavLink to="/recipes">Recipes</NavLink>
              <NavLink to="/about/validation">Validation</NavLink>
              <NavLink to="/about/privacy">Privacy</NavLink>
            </nav>
            <ThemeSelect />
          </div>
        </div>
      </header>
      <div className={section !== 'none' ? 'lg:grid lg:grid-cols-[256px_minmax(0,1fr)]' : undefined}>
        {section !== 'none' ? (
          <aside className={`mw-side lg:border-r ${navOpen ? 'block' : 'hidden'} lg:block`}>
            <div className="space-y-4 p-4">
              <button type="button" className="mw-btn-text lg:hidden" onClick={() => setNavOpen(false)}>Hide catalog</button>
              <div>
                <label className="mw-label" htmlFor="catalog-search">
                  {section === 'recipes' ? 'Search recipes' : 'Search tools'}
                </label>
                <input
                  id="catalog-search"
                  className="mw-field"
                  value={filters.query}
                  onChange={(event) => update('q', event.target.value)}
                />
              </div>
              {section === 'tools' && catalog ? (
                <>
                  <FilterSelect id="filter-domain" label="Domain" value={filters.domain} options={catalogDomains(catalog)} onChange={(value) => update('domain', value)} />
                  <FilterSelect id="filter-kind" label="Kind" value={filters.kind} options={[...KINDS]} onChange={(value) => update('kind', value)} />
                  <FilterSelect id="filter-maturity" label="Maturity" value={filters.maturity} options={[...MATURITIES]} onChange={(value) => update('maturity', value)} />
                  <FilterSelect id="filter-demo" label="Demo" value={filters.demo} options={['runnable', 'unavailable']} onChange={(value) => update('demo', value)} />
                  <FilterSelect id="filter-target" label="Artifact target" value={filters.target} options={catalogTargets(catalog)} onChange={(value) => update('target', value)} />
                  <button type="button" className="mw-btn-text" onClick={clearFilters}>Clear filters</button>
                  <p className="mw-muted" aria-live="polite">
                    {catalog.snapshot.tools.length === 0
                      ? 'This snapshot has no tools.'
                      : tools.length === 0
                        ? 'No tools match these filters.'
                        : `${tools.length} tool versions. ${filters.query.trim() ? 'Sorted by relevance.' : 'Sorted by name.'}`}
                  </p>
                  <ul className="space-y-1">
                    {tools.map((tool) => {
                      const next = new URLSearchParams(params);
                      next.delete('example');
                      next.set('tab', 'overview');
                      return (
                        <li key={refKey(tool.ref)}>
                          <NavLink
                            to={`/tools/${tool.ref.id}/versions/${tool.ref.version}?${next.toString()}`}
                          >
                            <span className="font-medium">{tool.name}</span>
                            <span className="mt-1 flex items-center gap-2">
                              <span className="mw-numeric">{tool.ref.version}</span>
                              <StatusBadge kind={maturityKind(tool.maturity)}>{tool.maturity}</StatusBadge>
                            </span>
                          </NavLink>
                        </li>
                      );
                    })}
                  </ul>
                </>
              ) : null}
              {section === 'recipes' && catalog ? (
                <>
                  <p className="mw-muted" aria-live="polite">
                    {recipes.length === 0 ? 'No recipes match this search.' : `${recipes.length} curated recipes.`}
                  </p>
                  <ul className="space-y-1">
                    {recipes.map((recipe) => (
                      <li key={refKey(recipe.ref)}>
                        <NavLink to={`/recipes/${recipe.ref.id}/versions/${recipe.ref.version}`}>
                          {recipe.name}
                          <span className="mw-numeric mt-1 block">{recipe.ref.version}</span>
                        </NavLink>
                      </li>
                    ))}
                  </ul>
                </>
              ) : null}
            </div>
          </aside>
        ) : null}
        <main id="main" className="min-w-0 px-4 py-6 lg:px-8 lg:py-8">
          {section !== 'none' ? (
            <button type="button" className="mw-btn mw-btn-quiet mb-4 lg:hidden" aria-expanded={navOpen} onClick={() => setNavOpen((open) => !open)}>
              {navOpen ? 'Hide catalog' : 'Show catalog'}
            </button>
          ) : null}
          {state.status === 'loading' ? <p className="mw-prose">Loading catalog snapshot.</p> : null}
          {state.status === 'error' ? <div role="alert" className="mw-callout mw-callout-fail whitespace-pre-wrap">{state.message}</div> : null}
          {state.status === 'ready' ? <Outlet /> : null}
        </main>
      </div>
    </div>
  );
}

function FilterSelect({ id, label, value, options, onChange }: { id: string; label: string; value: string; options: string[]; onChange: (value: string) => void }) {
  return (
    <div>
      <label className="mw-label" htmlFor={id}>{label}</label>
      <select id={id} className="mw-field" value={value} onChange={(event) => onChange(event.target.value)}>
        <option value="">Any</option>
        {options.map((option) => <option key={option} value={option}>{option}</option>)}
      </select>
    </div>
  );
}
