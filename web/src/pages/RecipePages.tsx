import { Link, useParams, useSearchParams } from 'react-router';
import { Download, Info, Workflow } from 'lucide-react';
import { useCatalog } from '../catalog/catalog-context.ts';
import { findTool, refKey } from '../catalog/model.ts';
import { downloadJson } from '../components/download.ts';
import { CodeBlock, DefinitionList, Highlight, Mono, PageHeader, SectionHeading } from '../components/design.tsx';
import { Alert, AlertDescription } from '../components/ui/alert.tsx';
import { Badge } from '../components/ui/badge.tsx';
import { Button } from '../components/ui/button.tsx';
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from '../components/ui/card.tsx';
import { Empty, EmptyDescription, EmptyMedia, EmptyTitle } from '../components/ui/empty.tsx';
import { configuredBuildService } from '../future/boundaries.ts';

export function RecipeCatalogPage() {
  const state = useCatalog();
  const [params] = useSearchParams();
  if (state.status !== 'ready') return null;
  const query = params.get('q') ?? '';
  const recipes = state.catalog.documents.recipes;
  return (
    <div className="space-y-8">
      <PageHeader
        title="Recipes"
        description="Curated compositions of Moonwater tools. A compatible composition is not a scientifically validated workflow, and this build cannot compile a pipeline."
      />
      {recipes.length === 0 ? (
        <Empty>
          <EmptyMedia><Workflow /></EmptyMedia>
          <EmptyTitle>No recipes yet</EmptyTitle>
          <EmptyDescription>This snapshot has no recipes.</EmptyDescription>
        </Empty>
      ) : (
        <ul className="grid gap-4 md:grid-cols-2">
          {recipes.map((recipe) => (
            <li key={refKey(recipe.ref)}>
              <Link to={`/recipes/${recipe.ref.id}/versions/${recipe.ref.version}`} className="group block h-full rounded-xl outline-none focus-visible:ring-[3px] focus-visible:ring-ring/50">
                <Card className="h-full gap-3 transition-colors group-hover:bg-muted/40">
                  <CardHeader>
                    <CardTitle className="flex items-center justify-between gap-2">
                      <span><Highlight text={recipe.name} query={query} /></span>
                      <Badge variant="outline">{recipe.ref.version}</Badge>
                    </CardTitle>
                    <CardDescription className="font-mono text-xs">{recipe.ref.id}</CardDescription>
                  </CardHeader>
                  <CardContent className="text-sm text-muted-foreground">{recipe.summary}</CardContent>
                </Card>
              </Link>
            </li>
          ))}
        </ul>
      )}
    </div>
  );
}

export function RecipePage() {
  const state = useCatalog();
  const params = useParams();
  if (state.status !== 'ready') return null;
  const version = params.version ?? state.catalog.documents.recipes.find((recipe) => recipe.ref.id === params.recipeId)?.ref.version;
  const recipe = state.catalog.documents.recipes.find((item) => item.ref.id === params.recipeId && item.ref.version === version);
  if (!recipe || !version) {
    return (
      <Empty>
        <EmptyTitle>Recipe not found</EmptyTitle>
        <EmptyDescription>This recipe is not in snapshot {state.catalog.snapshot.snapshotId}.</EmptyDescription>
      </Empty>
    );
  }
  const buildService = configuredBuildService();
  const isFixture = recipe.ref.id.startsWith('dev.') || recipe.ref.id.startsWith('fixture.');
  return (
    <article className="max-w-4xl space-y-8">
      <PageHeader
        eyebrow={recipe.ref.id}
        title={recipe.name}
        description={recipe.summary}
      >
        <div className="flex flex-wrap items-center gap-2 pt-1 text-sm text-muted-foreground">
          <Badge variant="outline">{recipe.ref.version}</Badge>
          <span>{params.version ? 'Pinned version' : 'Default version'} {recipe.ref.version}</span>
          {!params.version ? (
            <Link className="font-medium text-foreground underline underline-offset-4" to={`/recipes/${recipe.ref.id}/versions/${recipe.ref.version}`}>Open the pinned version</Link>
          ) : null}
        </div>
      </PageHeader>
      <Alert variant="muted">
        <Info />
        <AlertDescription>
          {isFixture
            ? 'Development fixture. Not a released Moonwater recipe. Not scientifically validated.'
            : 'Experimental Moonwater recipe in a development snapshot. Composition compatibility is structural/contract-level, not scientific validation.'}
        </AlertDescription>
      </Alert>
      <DefinitionList
        items={[
          ['Composition', <span key="c"><Mono>{recipe.composition}</Mono>. {recipe.compositionReason}</span>],
          ['Validation', <span key="v">Scientific validation: {recipe.scientificValidation}.</span>],
        ]}
      />
      <section className="space-y-3">
        <SectionHeading>Steps</SectionHeading>
        <ol className="space-y-3">
          {recipe.steps.map((step, index) => {
            const tool = findTool(state.catalog, step.tool.id, step.tool.version);
            return (
              <li key={step.id} className="rounded-lg border p-4">
                <div className="flex flex-wrap items-center gap-2 text-sm">
                  <span className="flex size-6 items-center justify-center rounded-full bg-muted font-mono text-xs">{index + 1}</span>
                  <Mono className="font-medium">{step.id}</Mono>
                  <span className="text-muted-foreground">uses</span>
                  <Link className="font-medium underline-offset-4 hover:underline" to={`/tools/${step.tool.id}/versions/${step.tool.version}`}>
                    {tool?.name ?? step.tool.id}
                  </Link>
                  <Badge variant="outline">{step.tool.version}</Badge>
                </div>
                <CodeBlock className="mt-3 p-3">{JSON.stringify(step.config)}</CodeBlock>
              </li>
            );
          })}
        </ol>
      </section>
      <section className="space-y-3">
        <SectionHeading>Connections</SectionHeading>
        <ul className="space-y-1.5">
          {recipe.edges.map((edge) => (
            <li key={`${edge.fromStep}-${edge.toStep}`} className="w-fit rounded-md border bg-muted/30 px-2.5 py-1 font-mono text-[0.8125rem]">
              {edge.fromStep}.{edge.fromPort} → {edge.toStep}.{edge.toPort}
            </li>
          ))}
        </ul>
      </section>
      <section className="space-y-3 rounded-lg border bg-muted/30 p-4">
        <Button type="button" onClick={() => downloadJson(`${recipe.ref.id}-${recipe.ref.version}.json`, recipe)}>
          <Download /> Download recipe JSON
        </Button>
        <p className="text-sm text-muted-foreground">This downloads the curated recipe record. It is not a compiled pipeline.</p>
        <p className="text-sm text-muted-foreground">
          {buildService ? 'A build service is configured.' : 'No build service is configured. Download compiled pipeline is not available.'}
        </p>
      </section>
    </article>
  );
}
