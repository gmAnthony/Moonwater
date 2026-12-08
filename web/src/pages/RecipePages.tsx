import { Link, useParams, useSearchParams } from 'react-router';
import { useCatalog } from '../catalog/catalog-context.ts';
import { findTool, refKey } from '../catalog/model.ts';
import { downloadJson } from '../components/download.ts';
import { Highlight } from '../components/design.tsx';
import { configuredBuildService } from '../future/boundaries.ts';

export function RecipeCatalogPage() {
  const state = useCatalog();
  const [params] = useSearchParams();
  if (state.status !== 'ready') return null;
  const query = params.get('q') ?? '';
  return (
    <div className="mw-measure space-y-6">
      <h1 className="mw-title">Recipes</h1>
      <p className="mw-prose">Curated descriptions only. A compatible composition is not a scientifically validated workflow, and this build cannot compile a pipeline.</p>
      <ul className="space-y-4">
        {state.catalog.documents.recipes.map((recipe) => (
          <li key={refKey(recipe.ref)}>
            <Link className="mw-link font-medium" to={`/recipes/${recipe.ref.id}/versions/${recipe.ref.version}`}><Highlight text={recipe.name} query={query} /></Link>
            <p className="mw-muted">{recipe.summary}</p>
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
  if (!recipe || !version) return <p className="mw-prose">This recipe is not in snapshot {state.catalog.snapshot.snapshotId}.</p>;
  const buildService = configuredBuildService();
  const isFixture = recipe.ref.id.startsWith('dev.') || recipe.ref.id.startsWith('fixture.');
  return (
    <article className="mw-measure space-y-4">
      <p className="mw-callout">
        {isFixture
          ? 'Development fixture. Not a released Moonwater recipe. Not scientifically validated.'
          : 'Experimental Moonwater recipe in a development snapshot. Composition compatibility is structural/contract-level, not scientific validation.'}
      </p>
      <h1 className="mw-title">{recipe.name}</h1>
      <p className="mw-muted">{params.version ? 'Pinned version' : 'Default version'} {recipe.ref.version}</p>
      <p><span className="mw-chip">{recipe.ref.version}</span></p>
      {!params.version ? <p className="mw-prose"><Link className="mw-link" to={`/recipes/${recipe.ref.id}/versions/${recipe.ref.version}`}>Open the pinned version</Link></p> : null}
      <p className="mw-prose">{recipe.summary}</p>
      <p className="mw-prose">Composition: {recipe.composition}. {recipe.compositionReason}</p>
      <p className="mw-prose">Scientific validation: {recipe.scientificValidation}.</p>
      <h2 className="mw-section">Steps</h2>
      <ol className="mw-prose list-decimal space-y-3 pl-5">
        {recipe.steps.map((step) => {
          const tool = findTool(state.catalog, step.tool.id, step.tool.version);
          return (
            <li key={step.id}>
              <span className="font-medium">{step.id}</span> —{' '}
              <Link className="mw-link" to={`/tools/${step.tool.id}/versions/${step.tool.version}`}>
                {tool?.name ?? step.tool.id}
              </Link>{' '}
              <span className="mw-numeric">{step.tool.version}</span>
              <pre className="mw-code mt-1">{JSON.stringify(step.config)}</pre>
            </li>
          );
        })}
      </ol>
      <h2 className="mw-section">Connections</h2>
      <ul className="mw-prose list-disc pl-5">
        {recipe.edges.map((edge) => (
          <li key={`${edge.fromStep}-${edge.toStep}`}>{edge.fromStep}.{edge.fromPort} → {edge.toStep}.{edge.toPort}</li>
        ))}
      </ul>
      <button type="button" className="mw-btn mw-btn-primary" onClick={() => downloadJson(`${recipe.ref.id}-${recipe.ref.version}.json`, recipe)}>
        Download recipe JSON
      </button>
      <p className="mw-prose">This downloads the curated recipe record. It is not a compiled pipeline.</p>
      {buildService ? <p className="mw-prose">A build service is configured.</p> : <p className="mw-prose">No build service is configured. Download compiled pipeline is not available.</p>}
    </article>
  );
}
