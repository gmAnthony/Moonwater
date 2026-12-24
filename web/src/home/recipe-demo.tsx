import { useMemo, useState } from 'react';
import { Play, RotateCcw, Square } from 'lucide-react';
import type { Catalog } from '../catalog/types.ts';
import { CodeBlock, InlineCode } from '../components/design.tsx';
import { Button } from '../components/ui/button.tsx';
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '../components/ui/table.tsx';
import { cn } from '../lib/utils.ts';
import { resolveRecipePipeline } from '../workbench/recipeRunner.ts';
import { useRecipeRunner } from '../workbench/useRecipeRunner.ts';
import { READ_LENGTH, SYNTHETIC_SEED, syntheticFastq } from './synthetic.ts';

export const DEMO_RECIPE_ID = 'moonwater.fastq-qc-bundle';

const SIZES = [
  { reads: 10_000, label: '10k reads · ~3 MB' },
  { reads: 50_000, label: '50k · ~15 MB' },
  { reads: 200_000, label: '200k · ~60 MB' },
] as const;

const SNIPPET = `import { runMoonwaterRecipe } from '@moonwater/wasm';

const run = await runMoonwaterRecipe({
  recipe: await readFile('recipes/fastq-qc-bundle.json', 'utf8'),
  resolveModule: (id, version) => loadModule(id, version), // your own loader
  inputs: { input: await readFile('reads.fq') },
});
console.log(run.outputDigest, run.receiptJson);`;

const mb = (bytes: number) => (bytes / 1e6).toFixed(bytes < 1e7 ? 2 : 1);
const bytesLabel = (bytes: number) =>
  bytes >= 1e6 ? `${mb(bytes)} MB` : bytes >= 1e3 ? `${(bytes / 1e3).toFixed(1)} kB` : `${bytes} B`;
const kib = (bytes: number) => `${Math.round(bytes / 1024).toLocaleString('en-US')} KiB`;

/**
 * Runs the released fastq-qc-bundle recipe in this tab on synthetic reads.
 * Modules are fetched only when the visitor presses Run; times are measured
 * here, by the same worker the recipe pages use.
 */
export function RecipeDemo({ catalog }: { catalog: Catalog }) {
  const recipe = useMemo(() => catalog.documents.recipes.find((r) => r.ref.id === DEMO_RECIPE_ID), [catalog]);
  const plan = useMemo(() => (recipe ? resolveRecipePipeline(catalog, recipe) : undefined), [catalog, recipe]);
  const steps = useMemo(() => (plan?.ok ? plan.steps : []), [plan]);
  const runner = useRecipeRunner(steps, recipe?.ref);
  const [size, setSize] = useState<number>(SIZES[1].reads);
  const [inputBytes, setInputBytes] = useState<number | null>(null);
  const [runs, setRuns] = useState(0);

  if (!recipe || !plan?.ok) return null;

  const state = runner.state;
  const busy = state.phase === 'preparing' || state.phase === 'running';
  const moduleBytes = steps.reduce((sum, step) => sum + step.artifact.asset.bytes, 0);
  const total = state.totalElapsedMs;
  const done = state.phase === 'completed';

  function run() {
    const bytes = syntheticFastq(size);
    setInputBytes(bytes.byteLength);
    setRuns((count) => count + 1);
    void runner.run(new Blob([bytes], { type: 'text/plain' }));
  }

  let preview = state.finalPreview ?? '';
  try {
    if (done && preview && !state.finalPreviewTruncated) preview = JSON.stringify(JSON.parse(preview), null, 2);
  } catch {
    // Keep the raw preview if it is not complete JSON.
  }

  return (
    <div className="space-y-6" data-testid="recipe-demo">
      <div className="flex flex-wrap items-center gap-3">
        <div role="group" aria-label="Synthetic input size" className="inline-flex rounded-md border p-0.5">
          {SIZES.map((option) => (
            <Button
              key={option.reads}
              type="button"
              size="sm"
              variant={size === option.reads ? 'secondary' : 'ghost'}
              aria-pressed={size === option.reads}
              disabled={busy}
              onClick={() => setSize(option.reads)}
              className="h-7 px-2.5 text-xs"
            >
              {option.label}
            </Button>
          ))}
        </div>
        {busy ? (
          <Button type="button" variant="outline" onClick={() => runner.cancel()}>
            <Square aria-hidden="true" /> Stop
          </Button>
        ) : (
          <Button type="button" onClick={run}>
            {done ? <RotateCcw aria-hidden="true" /> : <Play aria-hidden="true" />}
            {done ? 'Run again' : 'Run in this page'}
          </Button>
        )}
        <p className="text-xs leading-5 text-muted-foreground">
          Downloads {steps.length} modules ({kib(moduleBytes)}) on first run. Nothing leaves your browser.
        </p>
      </div>

      <p className="text-xs leading-5 text-muted-foreground">
        <span className="font-medium text-foreground">Synthetic data.</span> {size.toLocaleString('en-US')} random reads of up to {READ_LENGTH} bp, generated in your
        browser from seed <span className="mw-num">{SYNTHETIC_SEED}</span>. Not real sequencing data; the point is to show the modules working, not the biology.
      </p>

      <Table className="mw-table min-w-[34rem]">
        <TableHeader>
          <TableRow>
            <TableHead>Step</TableHead>
            <TableHead>Module</TableHead>
            <TableHead className="text-right">In</TableHead>
            <TableHead className="text-right">Out</TableHead>
            <TableHead className="text-right">Status</TableHead>
          </TableRow>
        </TableHeader>
        <TableBody>
          {state.steps.map((trace) => (
            <TableRow key={trace.stepId}>
              <TableCell>
                <span className="font-medium">{trace.toolName}</span>
                <span className="mw-num block text-[0.6875rem] text-muted-foreground">{trace.stepId}{trace.streamed ? ' · streamed' : ''}</span>
              </TableCell>
              <TableCell className="mw-num text-xs text-muted-foreground">{trace.toolRef.id.replace(/^moonwater\./, '')}@{trace.toolRef.version}</TableCell>
              <TableCell className="mw-num text-right text-xs">{trace.inputBytes !== undefined ? bytesLabel(trace.inputBytes) : '–'}</TableCell>
              <TableCell className="mw-num text-right text-xs">{trace.outputBytes !== undefined ? bytesLabel(trace.outputBytes) : '–'}</TableCell>
              <TableCell className={cn('mw-num text-right text-xs', trace.status === 'error' ? 'text-destructive' : 'text-muted-foreground')}>
                {{ idle: '–', running: 'running', ok: 'done', error: 'failed' }[trace.status]}
              </TableCell>
            </TableRow>
          ))}
        </TableBody>
      </Table>

      <div aria-live="polite" className="text-sm">
        {done && total !== undefined && inputBytes ? (
          <p>
            <span className="mw-num font-medium">{mb(inputBytes)} MB</span> of FASTQ in <span className="mw-num font-medium">{Math.round(total)} ms</span>
            <span className="text-muted-foreground">
              {' '}
              ({(inputBytes / 1e6 / (total / 1000)).toFixed(0)} MB/s, measured in this tab{runs === 1 ? ', including compiling the modules' : ''}). The four steps run
              concurrently over one shared stream. Output SHA-256{' '}
            </span>
            <span className="mw-num text-xs">{state.finalOutputSha256?.slice(0, 16)}…</span>
          </p>
        ) : state.phase === 'failed' || state.phase === 'timed-out' ? (
          <p className="text-destructive">{state.summary}</p>
        ) : busy ? (
          <p className="text-muted-foreground">{state.summary || 'Running…'}</p>
        ) : null}
      </div>

      {done && preview ? (
        <div className="space-y-2">
          <p className="text-xs text-muted-foreground">Output: one canonical JSON bundle from seq-stats, seq-qual and seq-kmer{state.finalPreviewTruncated ? ' (truncated)' : ''}.</p>
          <CodeBlock className="max-h-72 text-xs">{preview}</CodeBlock>
        </div>
      ) : null}

      <div className="space-y-2 border-t pt-5">
        <p className="text-sm">
          <span className="font-medium">The same recipe in your own code.</span>{' '}
          <span className="text-muted-foreground">
            Moonwater doesn’t host or run pipelines; this page is just one program using the library. Your own app can embed the same modules with{' '}
            <InlineCode>@moonwater/wasm</InlineCode>, and a pipeline can run the recipe natively with <InlineCode>moonwater run-recipe</InlineCode>.
          </span>
        </p>
        <CodeBlock className="text-xs">{SNIPPET}</CodeBlock>
      </div>
    </div>
  );
}
