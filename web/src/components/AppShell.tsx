import { NavLink, Outlet, useLocation, useSearchParams } from 'react-router';
import { useState } from 'react';
import { useCatalog } from '../catalog/catalog-context.ts';
import { catalogDomains, catalogTargets, filterTools, refKey } from '../catalog/model.ts';
import { KINDS, MATURITIES } from '../catalog/types.ts';

const navClass = ({ isActive }: { isActive: boolean }) =>
  `rounded-md px-2 py-1 text-sm ${isActive ? 'bg-teal text-white' : 'text-navy hover:bg-paper'}`;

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
      <a href="#main" className="sr-only focus:not-sr-only focus:fixed focus:top-3 focus:left-3 focus:z-20 focus:bg-card focus:px-3 focus:py-2">Skip to content</a>
      <header className="border-b border-line bg-card">
        <div className="flex flex-wrap items-center justify-between gap-3 px-4 py-3">
          <div>
            <p className="text-lg font-semibold text-navy">Moonwater Catalog</p>
            <p className="text-xs text-muted">
              {catalog ? `Snapshot ${catalog.snapshot.snapshotId}. Development fixtures only.` : 'Loading snapshot.'}
            </p>
          </div>
          <nav aria-label="Primary" className="flex flex-wrap gap-1">
            <NavLink to="/tools" className={navClass}>Tools</NavLink>
            <NavLink to="/recipes" className={navClass}>Recipes</NavLink>
            <NavLink to="/about/validation" className={navClass}>Validation</NavLink>
            <NavLink to="/about/privacy" className={navClass}>Privacy</NavLink>
          </nav>
        </div>
      </header>
      <div className="lg:grid lg:grid-cols-[18rem_minmax(0,1fr)]">
        {section !== 'none' ? (
          <aside className={`border-line bg-card lg:border-r ${navOpen ? 'block' : 'hidden'} lg:block`}>
            <div className="space-y-4 p-4">
              <button type="button" className="text-sm text-teal lg:hidden" onClick={() => setNavOpen(false)}>Hide catalog</button>
              <label className="block text-sm font-medium text-navy" htmlFor="catalog-search">
                {section === 'recipes' ? 'Search recipes' : 'Search tools'}
                <input
                  id="catalog-search"
                  className="mt-1 w-full rounded-md border border-line px-2 py-1.5 text-sm font-normal"
                  value={filters.query}
                  onChange={(event) => update('q', event.target.value)}
                />
              </label>
              {section === 'tools' && catalog ? (
                <>
                  <FilterSelect id="filter-domain" label="Domain" value={filters.domain} options={catalogDomains(catalog)} onChange={(value) => update('domain', value)} />
                  <FilterSelect id="filter-kind" label="Kind" value={filters.kind} options={[...KINDS]} onChange={(value) => update('kind', value)} />
                  <FilterSelect id="filter-maturity" label="Maturity" value={filters.maturity} options={[...MATURITIES]} onChange={(value) => update('maturity', value)} />
                  <FilterSelect id="filter-demo" label="Demo" value={filters.demo} options={['runnable', 'unavailable']} onChange={(value) => update('demo', value)} />
                  <FilterSelect id="filter-target" label="Artifact target" value={filters.target} options={catalogTargets(catalog)} onChange={(value) => update('target', value)} />
                  <button type="button" className="text-sm font-medium text-teal" onClick={clearFilters}>Clear filters</button>
                  <p className="text-sm text-muted" aria-live="polite">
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
                            className={({ isActive }) => `block rounded-md px-2 py-1.5 text-sm ${isActive ? 'bg-paper text-navy' : 'hover:bg-paper'}`}
                          >
                            <span className="font-medium">{tool.name}</span>
                            <span className="mt-0.5 block font-mono text-xs text-muted">{tool.ref.version} · {tool.maturity}</span>
                          </NavLink>
                        </li>
                      );
                    })}
                  </ul>
                </>
              ) : null}
              {section === 'recipes' && catalog ? (
                <>
                  <p className="text-sm text-muted" aria-live="polite">
                    {recipes.length === 0 ? 'No recipes match this search.' : `${recipes.length} curated recipes.`}
                  </p>
                  <ul className="space-y-1">
                    {recipes.map((recipe) => (
                      <li key={refKey(recipe.ref)}>
                        <NavLink to={`/recipes/${recipe.ref.id}/versions/${recipe.ref.version}`} className={({ isActive }) => `block rounded-md px-2 py-1.5 text-sm ${isActive ? 'bg-paper' : 'hover:bg-paper'}`}>
                          {recipe.name}
                          <span className="mt-0.5 block font-mono text-xs text-muted">{recipe.ref.version}</span>
                        </NavLink>
                      </li>
                    ))}
                  </ul>
                </>
              ) : null}
            </div>
          </aside>
        ) : null}
        <main id="main" className="min-w-0 px-4 py-5">
          {section !== 'none' ? (
            <button type="button" className="mb-4 rounded-md border border-line bg-card px-3 py-1.5 text-sm lg:hidden" aria-expanded={navOpen} onClick={() => setNavOpen((open) => !open)}>
              {navOpen ? 'Hide catalog' : 'Show catalog'}
            </button>
          ) : null}
          {state.status === 'loading' ? <p>Loading catalog snapshot.</p> : null}
          {state.status === 'error' ? <div role="alert" className="whitespace-pre-wrap rounded-md border border-line bg-card p-4 text-sm">{state.message}</div> : null}
          {state.status === 'ready' ? <Outlet /> : null}
        </main>
      </div>
    </div>
  );
}

function FilterSelect({ id, label, value, options, onChange }: { id: string; label: string; value: string; options: string[]; onChange: (value: string) => void }) {
  return (
    <label className="block text-sm font-medium text-navy" htmlFor={id}>
      {label}
      <select id={id} className="mt-1 w-full rounded-md border border-line bg-card px-2 py-1.5 text-sm font-normal" value={value} onChange={(event) => onChange(event.target.value)}>
        <option value="">Any</option>
        {options.map((option) => <option key={option} value={option}>{option}</option>)}
      </select>
    </label>
  );
}
