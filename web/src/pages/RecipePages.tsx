import { Link, useParams } from 'react-router';
import { useCatalog } from '../catalog/catalog-context.ts';
import { findTool, refKey } from '../catalog/model.ts';
import { downloadJson } from '../components/download.ts';
import { configuredBuildService } from '../future/boundaries.ts';

export function RecipeCatalogPage() {
  const state = useCatalog();
  if (state.status !== 'ready') return null;
  return (
    <div className="space-y-3">
      <h1 className="text-2xl font-semibold text-navy">Recipes</h1>
      <p className="max-w-3xl text-sm leading-6">Curated descriptions only. A compatible composition is not a scientifically validated workflow, and this build cannot compile a pipeline.</p>
      <ul className="space-y-2">
        {state.catalog.documents.recipes.map((recipe) => (
          <li key={refKey(recipe.ref)}>
            <Link className="font-medium text-teal" to={`/recipes/${recipe.ref.id}/versions/${recipe.ref.version}`}>{recipe.name}</Link>
            <p className="text-sm text-muted">{recipe.summary}</p>
          </li>
        ))}
      </ul>
    </div>
  );
}

export function RecipePage() {
  const state = useCatalog();
  const params = useParams();
  if (state.status !== 'ready') return null;
  const version = params.version ?? state.catalog.documents.recipes.find((recipe) => recipe.ref.id === params.recipeId)?.ref.version;
  const recipe = state.catalog.documents.recipes.find((item) => item.ref.id === params.recipeId && item.ref.version === version);
  if (!recipe || !version) return <p>This recipe is not in snapshot {state.catalog.snapshot.snapshotId}.</p>;
  const buildService = configuredBuildService();
  return (
    <article className="max-w-3xl space-y-4">
      <p className="rounded-md border border-line bg-card px-3 py-2 text-sm">Development fixture. Not a released Moonwater recipe. Not scientifically validated.</p>
      <h1 className="text-2xl font-semibold text-navy">{recipe.name}</h1>
      <p className="font-mono text-xs text-muted">{params.version ? 'Pinned version' : 'Default version'} {recipe.ref.version}</p>
      {!params.version ? <p className="text-sm"><Link className="text-teal" to={`/recipes/${recipe.ref.id}/versions/${recipe.ref.version}`}>Open the pinned version</Link></p> : null}
      <p className="text-sm leading-6">{recipe.summary}</p>
      <p className="text-sm">Composition: {recipe.composition}. {recipe.compositionReason}</p>
      <p className="text-sm font-medium text-navy">Scientific validation: {recipe.scientificValidation}.</p>
      <h2 className="font-semibold text-navy">Steps</h2>
      <ol className="list-decimal space-y-3 pl-5 text-sm">
        {recipe.steps.map((step) => {
          const tool = findTool(state.catalog, step.tool.id, step.tool.version);
          return (
            <li key={step.id}>
              <span className="font-medium">{step.id}</span> — {tool?.name ?? step.tool.id} <span className="font-mono text-xs">{step.tool.version}</span>
              <pre className="mt-1 overflow-auto rounded-md bg-paper p-2 font-mono text-xs">{JSON.stringify(step.config)}</pre>
            </li>
          );
        })}
      </ol>
      <h2 className="font-semibold text-navy">Connections</h2>
      <ul className="list-disc pl-5 text-sm">
        {recipe.edges.map((edge) => (
          <li key={`${edge.fromStep}-${edge.toStep}`}>{edge.fromStep}.{edge.fromPort} → {edge.toStep}.{edge.toPort}</li>
        ))}
      </ul>
      <button type="button" className="rounded-md bg-teal px-3 py-2 text-sm font-semibold text-white" onClick={() => downloadJson(`${recipe.ref.id}-${recipe.ref.version}.json`, recipe)}>
        Download recipe JSON
      </button>
      <p className="text-sm">This downloads the curated recipe record. It is not a compiled pipeline.</p>
      {buildService ? <p className="text-sm">A build service is configured.</p> : <p className="text-sm">No build service is configured. Download compiled pipeline is not available.</p>}
    </article>
  );
}
