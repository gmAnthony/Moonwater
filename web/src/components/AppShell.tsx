import { Link, NavLink, Outlet, useLocation, useSearchParams } from 'react-router';
import { useState } from 'react';
import { ExternalLink, PanelLeftClose, PanelLeftOpen, Search, Workflow, X } from 'lucide-react';
import { useCatalog } from '../catalog/catalog-context.ts';
import { catalogDomains, catalogTargets, filterTools, refKey } from '../catalog/model.ts';
import { KINDS, MATURITIES } from '../catalog/types.ts';
import {
  GITHUB_ACTIONS_URL,
  GITHUB_RELEASES_URL,
  GITHUB_REPO_URL,
  NPM_WASM_URL,
  PYPI_MOONWATER_URL,
} from '../lib/links.ts';
import { cn } from '../lib/utils.ts';
import { Field, StatusBadge } from './design.tsx';
import { maturityKind } from './status.ts';
import { Alert, AlertDescription, AlertTitle } from './ui/alert.tsx';
import { Badge } from './ui/badge.tsx';
import { Button } from './ui/button.tsx';
import { Input } from './ui/input.tsx';
import { NativeSelect } from './ui/native-select.tsx';
import { Skeleton } from './ui/skeleton.tsx';
import { Tooltip, TooltipContent, TooltipTrigger } from './ui/tooltip.tsx';

const NAV = [
  { to: '/tools', label: 'Tools' },
  { to: '/recipes', label: 'Recipes' },
  { to: '/about/agents', label: 'Agents' },
  { to: '/about/roadmap', label: 'Roadmap' },
  { to: '/about/decisions', label: 'Decisions' },
  { to: '/about/constitution', label: 'Constitution' },
  { to: '/about/validation', label: 'Validation' },
  { to: '/about/privacy', label: 'Privacy' },
];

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
  const hasFilters = Object.values(filters).some(Boolean);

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
    <div className="min-h-screen bg-background">
      <a href="#main" className="sr-only focus:not-sr-only focus:fixed focus:top-3 focus:left-3 focus:z-50 focus:rounded-md focus:bg-background focus:px-3 focus:py-2 focus:shadow">Skip to content</a>
      <header className="sticky top-0 z-30 border-b bg-background/95 backdrop-blur supports-[backdrop-filter]:bg-background/80">
        <div className="flex h-14 items-center gap-6 px-4 lg:px-6">
          <Link to="/" className="flex items-center gap-2" aria-label="Moonwater home">
            <span aria-hidden="true" className="flex size-6 items-center justify-center rounded-md bg-primary">
              <span className="size-2.5 rounded-full bg-primary-foreground" />
            </span>
            <span className="font-mono text-sm font-medium tracking-tight">moonwater</span>
          </Link>
          <nav aria-label="Primary" className="flex items-center gap-1 overflow-x-auto">
            {NAV.map((item) => (
              <NavLink
                key={item.to}
                to={item.to}
                className={({ isActive }) => cn(
                  'rounded-md px-2.5 py-1.5 text-sm transition-colors hover:text-foreground',
                  isActive ? 'font-medium text-foreground' : 'text-muted-foreground',
                )}
              >
                {item.label}
              </NavLink>
            ))}
          </nav>
          <div className="ml-auto flex items-center gap-2">
            <a
              href={GITHUB_REPO_URL}
              target="_blank"
              rel="noreferrer"
              className="inline-flex items-center gap-1.5 rounded-md px-2.5 py-1.5 text-sm text-muted-foreground transition-colors hover:text-foreground"
            >
              GitHub
              <ExternalLink aria-hidden="true" className="size-3.5" />
            </a>
            {catalog ? (
              <div className="hidden sm:flex">
                <Tooltip>
                  <TooltipTrigger asChild>
                    <Badge variant="outline" tabIndex={0}>snapshot {catalog.snapshot.snapshotId}</Badge>
                  </TooltipTrigger>
                  <TooltipContent>
                    {catalog.snapshot.snapshotId.startsWith('dev-')
                      ? 'Catalog snapshot this site is serving. Development snapshot: nothing in it is released.'
                      : `Official Moonwater release snapshot (${catalog.snapshot.snapshotId}). Individual tool and recipe maturity badges remain explicit; scientificValidation stays not-provided.`}
                  </TooltipContent>
                </Tooltip>
              </div>
            ) : null}
          </div>
        </div>
      </header>
      <div className={section !== 'none' ? 'lg:grid lg:grid-cols-[17rem_minmax(0,1fr)]' : undefined}>
        {section !== 'none' ? (
          <aside className={cn('border-b bg-muted/30 lg:sticky lg:top-14 lg:block lg:h-[calc(100vh-3.5rem)] lg:overflow-y-auto lg:border-r lg:border-b-0', navOpen ? 'block' : 'hidden')}>
            <div className="space-y-5 p-4">
              <Button type="button" variant="ghost" size="sm" className="lg:hidden" onClick={() => setNavOpen(false)}>
                <X /> Hide catalog
              </Button>
              <div className="grid gap-1.5">
                <label className="text-xs font-medium text-muted-foreground" htmlFor="catalog-search">
                  {section === 'recipes' ? 'Search recipes' : 'Search tools'}
                </label>
                <div className="relative">
                  <Search aria-hidden="true" className="pointer-events-none absolute top-1/2 left-2.5 size-4 -translate-y-1/2 text-muted-foreground" />
                  <Input
                    id="catalog-search"
                    className="bg-background pl-8"
                    placeholder={section === 'recipes' ? 'Name or summary' : 'Name, id, or summary'}
                    value={filters.query}
                    onChange={(event) => update('q', event.target.value)}
                  />
                </div>
              </div>
              {section === 'tools' && catalog ? (
                <>
                  <div className="grid gap-3">
                    <FilterSelect id="filter-domain" label="Domain" value={filters.domain} options={catalogDomains(catalog)} onChange={(value) => update('domain', value)} />
                    <FilterSelect id="filter-kind" label="Kind" value={filters.kind} options={[...KINDS]} onChange={(value) => update('kind', value)} />
                    <FilterSelect id="filter-maturity" label="Maturity" value={filters.maturity} options={[...MATURITIES]} onChange={(value) => update('maturity', value)} />
                    <FilterSelect id="filter-demo" label="Demo" value={filters.demo} options={['runnable', 'unavailable']} onChange={(value) => update('demo', value)} />
                    <FilterSelect id="filter-target" label="Artifact target" value={filters.target} options={catalogTargets(catalog)} onChange={(value) => update('target', value)} />
                  </div>
                  <div className="flex items-center justify-between gap-2">
                    <p className="text-xs text-muted-foreground" aria-live="polite">
                      {catalog.snapshot.tools.length === 0
                        ? 'This snapshot has no tools.'
                        : tools.length === 0
                          ? 'No tools match these filters.'
                          : `${tools.length} tool ${tools.length === 1 ? 'version' : 'versions'}. ${filters.query.trim() ? 'Sorted by relevance.' : 'Sorted by name.'}`}
                    </p>
                    <Button type="button" variant="link" size="sm" className="h-auto px-0 text-xs" disabled={!hasFilters} onClick={clearFilters}>Clear filters</Button>
                  </div>
                  <ul className="-mx-2 space-y-0.5">
                    {tools.map((tool) => {
                      const next = new URLSearchParams(params);
                      next.delete('example');
                      next.set('tab', 'overview');
                      return (
                        <li key={refKey(tool.ref)}>
                          <NavLink
                            to={`/tools/${tool.ref.id}/versions/${tool.ref.version}?${next.toString()}`}
                            className={({ isActive }) => cn(
                              'block rounded-md px-2 py-1.5 transition-colors hover:bg-accent',
                              isActive && 'bg-accent',
                            )}
                          >
                            <span className="block text-sm font-medium">{tool.name}</span>
                            <span className="mt-0.5 flex items-center gap-2">
                              <span className="font-mono text-xs text-muted-foreground">{tool.ref.version}</span>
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
                  <div className="-mx-2">
                    <NavLink
                      to="/recipes/composer"
                      className={({ isActive }) =>
                        cn(
                          'flex items-center gap-2 rounded-md border px-2.5 py-2 text-sm font-medium transition-colors',
                          isActive
                            ? 'border-foreground/20 bg-accent text-foreground'
                            : 'border-border bg-background text-foreground hover:bg-accent',
                        )
                      }
                    >
                      <Workflow className="size-4 shrink-0 text-muted-foreground" />
                      <span>Visual Composer</span>
                    </NavLink>
                  </div>
                  <p className="text-xs text-muted-foreground" aria-live="polite">
                    {catalog.documents.recipes.length === 0
                      ? 'This snapshot has no recipes.'
                      : recipes.length === 0
                        ? 'No recipes match this search.'
                        : `${recipes.length} curated ${recipes.length === 1 ? 'recipe' : 'recipes'}.`}
                  </p>
                  <ul className="-mx-2 space-y-0.5">
                    {recipes.map((recipe) => (
                      <li key={refKey(recipe.ref)}>
                        <NavLink
                          to={`/recipes/${recipe.ref.id}/versions/${recipe.ref.version}`}
                          className={({ isActive }) => cn('block rounded-md px-2 py-1.5 transition-colors hover:bg-accent', isActive && 'bg-accent')}
                        >
                          <span className="block text-sm font-medium">{recipe.name}</span>
                          <span className="mt-0.5 block font-mono text-xs text-muted-foreground">{recipe.ref.version}</span>
                        </NavLink>
                      </li>
                    ))}
                  </ul>
                </>
              ) : null}
            </div>
          </aside>
        ) : null}
        <main id="main" className="min-w-0 px-4 py-8 lg:px-10 lg:py-10">
          <div className={cn('mx-auto', location.pathname === '/recipes/composer' ? 'max-w-7xl' : 'max-w-6xl')}>
            {section !== 'none' ? (
              <Button type="button" variant="outline" size="sm" className="mb-6 lg:hidden" aria-expanded={navOpen} onClick={() => setNavOpen((open) => !open)}>
                {navOpen ? <PanelLeftClose /> : <PanelLeftOpen />}
                {navOpen ? 'Hide catalog' : 'Show catalog'}
              </Button>
            ) : null}
            {state.status === 'loading' ? (
              <div className="space-y-4" aria-busy="true">
                <p className="sr-only">Loading catalog snapshot.</p>
                <Skeleton className="h-9 w-48" />
                <Skeleton className="h-5 w-full max-w-xl" />
                <Skeleton className="h-40 w-full" />
              </div>
            ) : null}
            {state.status === 'error' ? (
              <Alert role="alert" variant="destructive">
                <AlertTitle>Catalog failed to load.</AlertTitle>
                <AlertDescription className="whitespace-pre-wrap font-mono text-xs">{state.message.replace(/^Catalog failed to load\.\s*/, '')}</AlertDescription>
              </Alert>
            ) : null}
            {state.status === 'ready' ? <Outlet /> : null}
            <footer className="mt-16 border-t pt-6 text-xs text-muted-foreground">
              <div className="flex flex-wrap items-center justify-between gap-4">
                <p>
                  Project Moonwater · Dual-licensed <span className="font-mono text-foreground">MIT OR Apache-2.0</span> ·
                  All browser runs stay 100% local.
                </p>
                <nav aria-label="Project links" className="flex flex-wrap items-center gap-x-4 gap-y-1.5">
                  <a href={GITHUB_REPO_URL} target="_blank" rel="noreferrer" className="transition-colors hover:text-foreground">
                    GitHub
                  </a>
                  <a href={GITHUB_RELEASES_URL} target="_blank" rel="noreferrer" className="transition-colors hover:text-foreground">
                    Releases &amp; SHA256SUMS
                  </a>
                  <a href={GITHUB_ACTIONS_URL} target="_blank" rel="noreferrer" className="transition-colors hover:text-foreground">
                    CI Logs
                  </a>
                  <a href={NPM_WASM_URL} target="_blank" rel="noreferrer" className="transition-colors hover:text-foreground">
                    npm (@moonwater/wasm)
                  </a>
                  <a href={PYPI_MOONWATER_URL} target="_blank" rel="noreferrer" className="transition-colors hover:text-foreground">
                    PyPI (moonwater)
                  </a>
                  <a href="/llms.txt" className="font-mono transition-colors hover:text-foreground">
                    /llms.txt
                  </a>
                </nav>
              </div>
            </footer>
          </div>
        </main>
      </div>
    </div>
  );
}

function FilterSelect({ id, label, value, options, onChange }: { id: string; label: string; value: string; options: string[]; onChange: (value: string) => void }) {
  return (
    <Field label={label} htmlFor={id}>
      <NativeSelect id={id} className="h-8 bg-background" value={value} onChange={(event) => onChange(event.target.value)}>
        <option value="">Any</option>
        {options.map((option) => <option key={option} value={option}>{option}</option>)}
      </NativeSelect>
    </Field>
  );
}
