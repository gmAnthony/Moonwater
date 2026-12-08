import { Link, useSearchParams } from 'react-router';
import { Boxes, SearchX } from 'lucide-react';
import { useCatalog } from '../catalog/catalog-context.ts';
import { filterTools, versionIsRunnable } from '../catalog/model.ts';
import { ComplexityBadges, Highlight, PageHeader, StatusBadge } from '../components/design.tsx';
import { maturityKind } from '../components/status.ts';
import { Empty, EmptyDescription, EmptyMedia, EmptyTitle } from '../components/ui/empty.tsx';
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '../components/ui/table.tsx';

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
    <div className="space-y-8">
      <PageHeader
        title="Tools"
        description="Small, versioned Rust microtools for bioinformatics pipelines. Read the contract, copy the source, check the evidence, and run the examples in your browser."
      />
      {state.catalog.snapshot.tools.length === 0 ? (
        <Empty>
          <EmptyMedia><Boxes /></EmptyMedia>
          <EmptyTitle>No tools yet</EmptyTitle>
          <EmptyDescription>This snapshot has no tools.</EmptyDescription>
        </Empty>
      ) : null}
      {state.catalog.snapshot.tools.length > 0 && tools.length === 0 ? (
        <Empty>
          <EmptyMedia><SearchX /></EmptyMedia>
          <EmptyTitle>No results</EmptyTitle>
          <EmptyDescription>No tools match these filters.</EmptyDescription>
        </Empty>
      ) : null}
      {tools.length > 0 ? (
        <div className="rounded-lg border">
          <Table className="min-w-[52rem]">
            <caption className="sr-only">Tool versions in this snapshot</caption>
            <TableHeader>
              <TableRow className="hover:bg-transparent">
                <TableHead>Name</TableHead>
                <TableHead>Version</TableHead>
                <TableHead>Maturity</TableHead>
                <TableHead>Domain</TableHead>
                <TableHead>Kind</TableHead>
                <TableHead>Complexity</TableHead>
                <TableHead>Demo</TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              {tools.map((tool) => {
                const next = new URLSearchParams(params);
                next.delete('example');
                next.set('tab', 'overview');
                const isFixture = tool.ref.id.startsWith('dev.') || tool.ref.id.startsWith('fixture.');
                return (
                  <TableRow key={`${tool.ref.id}@${tool.ref.version}`}>
                    <TableCell>
                      <Link className="font-medium underline-offset-4 hover:underline" to={`/tools/${tool.ref.id}/versions/${tool.ref.version}?${next.toString()}`}>
                        <Highlight text={tool.name} query={filters.query} />
                      </Link>
                      <p className="mt-0.5 font-mono text-xs text-muted-foreground">{tool.ref.id}</p>
                    </TableCell>
                    <TableCell className="font-mono text-xs">{tool.ref.version}</TableCell>
                    <TableCell><StatusBadge kind={maturityKind(tool.maturity)}>{tool.maturity}</StatusBadge></TableCell>
                    <TableCell className="text-muted-foreground">{tool.domain}</TableCell>
                    <TableCell className="text-muted-foreground">{tool.kind}</TableCell>
                    <TableCell>
                      <ComplexityBadges
                        className="flex-col items-start"
                        to={`/tools/${tool.ref.id}/versions/${tool.ref.version}?tab=contract`}
                        complexity={state.catalog.documents.documentation.find((doc) => doc.id === tool.documentationRef)?.complexity}
                      />
                    </TableCell>
                    <TableCell className="text-muted-foreground">
                      {versionIsRunnable(state.catalog, tool) ? (isFixture ? 'Runnable fixture' : 'Runnable WASM') : 'No runnable demo'}
                    </TableCell>
                  </TableRow>
                );
              })}
            </TableBody>
          </Table>
        </div>
      ) : null}
    </div>
  );
}
