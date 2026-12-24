import { useMemo, useState } from 'react';
import { Download, Play, RotateCcw, Square } from 'lucide-react';
import type { Catalog } from '../catalog/types.ts';
import { CodeBlock, InlineCode } from '../components/design.tsx';
import { Button } from '../components/ui/button.tsx';
import { Tabs, TabsContent, TabsList, TabsTrigger } from '../components/ui/tabs.tsx';
import type { RecipeStepTrace } from '../workbench/recipeRunner.ts';
import { cn } from '../lib/utils.ts';
import { resolveRecipePipeline } from '../workbench/recipeRunner.ts';
import { findGzipDecompressArtifact } from '../workbench/gzipBoundary.ts';
import { useRecipeRunner } from '../workbench/useRecipeRunner.ts';
import { parseQcBundle } from './qc-report-data.ts';
import { QcReportView, SeqkitCheck } from './qc-report.tsx';
import { REAL_SAMPLE } from './real-data.ts';
import { READ_LENGTH, SYNTHETIC_SEED, syntheticFastq } from './synthetic.ts';

export const DEMO_RECIPE_ID = 'moonwater.fastq-qc-bundle';

type Source = 'real' | 10_000 | 50_000 | 200_000;

const SOURCES: Array<{ id: Source; label: string }> = [
  { id: 'real', label: 'Real reads · 20k' },
  { id: 10_000, label: 'Synthetic · 10k' },
  { id: 50_000, label: '50k' },
  { id: 200_000, label: '200k' },
];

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
 * Runs the released fastq-qc-bundle recipe in this tab on public reads or
 * synthetic ones.
 * Modules are fetched only when the visitor presses Run; times are measured
 * here, by the same worker the recipe pages use.
 */
export function RecipeDemo({ catalog }: { catalog: Catalog }) {
  const recipe = useMemo(() => catalog.documents.recipes.find((r) => r.ref.id === DEMO_RECIPE_ID), [catalog]);
  const plan = useMemo(() => (recipe ? resolveRecipePipeline(catalog, recipe) : undefined), [catalog, recipe]);
  const steps = useMemo(() => (plan?.ok ? plan.steps : []), [plan]);
  const runner = useRecipeRunner(steps, recipe?.ref);
  const gzipArtifact = useMemo(() => findGzipDecompressArtifact(catalog), [catalog]);
  const [source, setSource] = useState<Source>('real');
  const [ran, setRan] = useState<{ source: Source; inputBytes: number } | null>(null);
  const [runs, setRuns] = useState(0);
  const [fetchError, setFetchError] = useState<string | null>(null);

  if (!recipe || !plan?.ok) return null;

  const state = runner.state;
  const busy = state.phase === 'preparing' || state.phase === 'running';
  const moduleBytes = steps.reduce((sum, step) => sum + step.artifact.asset.bytes, 0) + (gzipArtifact?.asset.bytes ?? 0);
  const total = state.totalElapsedMs;
  const done = state.phase === 'completed';
  const sources = gzipArtifact ? SOURCES : SOURCES.filter((option) => option.id !== 'real');
  const chosen = sources.some((option) => option.id === source) ? source : sources[0].id;

  async function run() {
    setFetchError(null);
    setRuns((count) => count + 1);
    if (chosen === 'real') {
      try {
        const response = await fetch(REAL_SAMPLE.url);
        if (!response.ok) throw new Error(`HTTP ${response.status}`);
        const blob = await response.blob();
        // Some servers send .gz files with Content-Encoding: gzip, so the
        // browser has already decompressed them. Only hand real gzip bytes
        // to the gzip module.
        const magic = new Uint8Array(await blob.slice(0, 2).arrayBuffer());
        const gzipped = magic[0] === 0x1f && magic[1] === 0x8b;
        setRan({ source: chosen, inputBytes: REAL_SAMPLE.fastqBytes });
        void runner.run(blob, gzipped ? { gzipDecompressArtifact: gzipArtifact } : undefined);
      } catch (error) {
        setFetchError(`Couldn’t download the sample reads (${error instanceof Error ? error.message : String(error)}).`);
      }
      return;
    }
    const bytes = syntheticFastq(chosen);
    setRan({ source: chosen, inputBytes: bytes.byteLength });
    void runner.run(new Blob([bytes], { type: 'text/plain' }));
  }

  const outputText = done
    ? state.finalOutputBytes
      ? new TextDecoder().decode(state.finalOutputBytes)
      : state.finalPreviewTruncated
        ? ''
        : (state.finalPreview ?? '')
    : '';

  return (
    <div className="space-y-6" data-testid="recipe-demo">
      <div className="flex flex-wrap items-center gap-3">
        <div role="group" aria-label="Input reads" className="inline-flex flex-wrap rounded-md border p-0.5">
          {sources.map((option) => (
            <Button
              key={option.id}
              type="button"
              size="sm"
              variant={chosen === option.id ? 'secondary' : 'ghost'}
              aria-pressed={chosen === option.id}
              disabled={busy}
              onClick={() => setSource(option.id)}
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
          <Button type="button" onClick={() => void run()}>
            {done ? <RotateCcw aria-hidden="true" /> : <Play aria-hidden="true" />}
            {done ? 'Run again' : 'Run in this page'}
          </Button>
        )}
      </div>

      <p className="max-w-3xl text-xs leading-5 text-muted-foreground">
        {chosen === 'real' ? (
          <>
            <span className="font-medium text-foreground">Real reads.</span> The first {REAL_SAMPLE.reads.toLocaleString('en-US')} reads of {REAL_SAMPLE.name}, a public-domain
            reference sample from NIST’s Genome in a Bottle ({bytesLabel(REAL_SAMPLE.sampleBytes)} download, decompressed in the page by Moonwater’s own gzip module).
          </>
        ) : (
          <>
            <span className="font-medium text-foreground">Synthetic reads.</span> {chosen.toLocaleString('en-US')} random reads of up to {READ_LENGTH} bp, generated in
            your browser from seed <span className="mw-num">{SYNTHETIC_SEED}</span>. Useful for speed, meaningless as biology.
          </>
        )}{' '}
        The first run downloads {kib(moduleBytes)} of modules. Nothing you run here leaves your browser.
      </p>

      <PipelineFlow traces={state.steps} />

      <div aria-live="polite" className="text-sm">
        {done && total !== undefined && ran ? (
          <p>
            <span className="mw-num font-medium">{mb(ran.inputBytes)} MB</span> of FASTQ in <span className="mw-num font-medium">{Math.round(total)} ms</span>
            <span className="text-muted-foreground">
              {' '}
              ({(ran.inputBytes / 1e6 / (total / 1000)).toFixed(0)} MB/s, measured in this tab{runs === 1 ? ', including compiling the modules' : ''}). The four steps
              share one pass over the file.
            </span>
          </p>
        ) : fetchError ? (
          <p className="text-destructive">{fetchError}</p>
        ) : state.phase === 'failed' || state.phase === 'timed-out' ? (
          <p className="text-destructive">{state.summary}</p>
        ) : busy ? (
          <p className="text-muted-foreground">{state.summary || 'Running…'}</p>
        ) : null}
      </div>

      {done && outputText && ran ? (
        <ResultPanel
          text={outputText}
          sha256={state.finalOutputSha256}
          real={ran.source === 'real'}
          filename={`${recipe.ref.id}-${recipe.ref.version}-${ran.source === 'real' ? 'hg002-20k' : 'synthetic'}.json`}
        />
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

const STATUS_LABEL = { idle: 'waiting', running: 'running', ok: 'done', error: 'failed' } as const;

function StepNode({ trace }: { trace: RecipeStepTrace }) {
  const bytes = trace.status === 'ok' && trace.outputBytes !== undefined ? bytesLabel(trace.outputBytes) : STATUS_LABEL[trace.status];
  return (
    <div className="mw-node flex items-center gap-2.5 rounded-md border bg-background px-3 py-2">
      <span aria-hidden="true" className={cn('mw-status', `mw-status-${trace.status}`)} />
      <span className="min-w-0 flex-1">
        <span className="block truncate text-sm font-medium">{trace.toolRef.id.replace(/^moonwater\./, '')}</span>
        <span className="block truncate text-[0.6875rem] text-muted-foreground">{trace.toolName}</span>
      </span>
      <span className={cn('mw-num text-xs', trace.status === 'error' ? 'text-destructive' : 'text-muted-foreground')}>
        <span className="sr-only">{STATUS_LABEL[trace.status]}, </span>
        {bytes}
      </span>
    </div>
  );
}

/** The recipe as a picture: one filter streaming into three summaries. */
function PipelineFlow({ traces }: { traces: RecipeStepTrace[] }) {
  const [head, ...rest] = traces;
  if (!head) return null;
  return (
    <ol aria-label="Recipe steps" className="mw-flow grid gap-x-10 gap-y-2 sm:grid-cols-[minmax(0,1fr)_minmax(0,1fr)] sm:items-center">
      <li className="mw-flow-head">
        <StepNode trace={head} />
      </li>
      <li className="mw-flow-branches">
        <ol className="space-y-2">
          {rest.map((trace) => (
            <li key={trace.stepId} className="mw-flow-branch">
              <StepNode trace={trace} />
            </li>
          ))}
        </ol>
      </li>
    </ol>
  );
}

function ResultPanel({ text, sha256, filename, real }: { text: string; sha256?: string; filename: string; real: boolean }) {
  const report = useMemo(() => parseQcBundle(text), [text]);
  const pretty = useMemo(() => {
    try {
      return JSON.stringify(JSON.parse(text), null, 2);
    } catch {
      return text;
    }
  }, [text]);

  function download() {
    const url = URL.createObjectURL(new Blob([text], { type: 'application/json' }));
    const link = document.createElement('a');
    link.href = url;
    link.download = filename;
    link.click();
    URL.revokeObjectURL(url);
  }

  return (
    <Tabs defaultValue={report ? 'report' : 'json'} className="gap-5">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <TabsList aria-label="Result view">
          {report ? <TabsTrigger value="report">Report</TabsTrigger> : null}
          <TabsTrigger value="json">JSON</TabsTrigger>
        </TabsList>
        <div className="flex items-center gap-3 text-xs text-muted-foreground">
          {sha256 ? (
            <span>
              SHA-256 <span className="mw-num text-foreground">{sha256.slice(0, 12)}…</span>
            </span>
          ) : null}
          <Button type="button" size="sm" variant="outline" onClick={download}>
            <Download aria-hidden="true" /> Download JSON
          </Button>
        </div>
      </div>
      {report ? (
        <TabsContent value="report">
          <div className="space-y-10">
            <QcReportView report={report} />
            {real ? <SeqkitCheck report={report} outputSha256={sha256} /> : null}
          </div>
        </TabsContent>
      ) : null}
      <TabsContent value="json" className="space-y-2">
        <p className="text-xs text-muted-foreground">The recipe’s actual output: one canonical JSON bundle from seq-stats, seq-qual and seq-kmer. The report above is drawn from it.</p>
        <CodeBlock className="max-h-96 text-xs">{pretty}</CodeBlock>
      </TabsContent>
    </Tabs>
  );
}
