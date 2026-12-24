import { useRef, useState } from 'react';
import { AlertTriangle, Check, Copy, Download, FileJson, FolderOpen, Terminal } from 'lucide-react';
import type { Catalog, Recipe } from '../catalog/types.ts';
import { downloadBytes } from '../components/download.ts';
import { CodeBlock, Mono } from '../components/design.tsx';
import { Alert, AlertDescription } from '../components/ui/alert.tsx';
import { Badge } from '../components/ui/badge.tsx';
import { Button } from '../components/ui/button.tsx';
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from '../components/ui/card.tsx';
import {
  type CompileRecipeTarget,
  hasCustomWasmSteps,
  parseRecipeJson,
  recipeFilename,
  toCanonicalRecipeJson,
  toCliCommand,
  toCompileRecipeCliCommand,
} from './model.ts';
import type { ComposerGraph, ComposerValidationResult } from './types.ts';

const COMPILE_TARGETS: readonly CompileRecipeTarget[] = [
  'native',
  'wasm32-unknown-unknown',
  'wasm32-wasip1',
];

export function ComposerExportPanel({
  catalog,
  graph,
  recipe,
  validation,
}: {
  catalog: Catalog;
  graph: ComposerGraph;
  recipe: Recipe;
  validation: ComposerValidationResult;
}) {
  const [copiedJson, setCopiedJson] = useState(false);
  const [copiedCli, setCopiedCli] = useState(false);
  const [copiedCompileCli, setCopiedCompileCli] = useState(false);
  const [compileTarget, setCompileTarget] = useState<CompileRecipeTarget>('native');
  const [compileFuse, setCompileFuse] = useState(true);

  const hasCustomWasm = hasCustomWasmSteps(graph);
  const jsonText = toCanonicalRecipeJson(catalog, graph, validation);
  const filename = recipeFilename(recipe.ref.id);
  const cliCommand = toCliCommand(recipe, graph, filename);
  const compileCliCommand = toCompileRecipeCliCommand(recipe, compileTarget, filename, {
    fuse: compileFuse,
  });

  async function copyText(text: string, setCopied: (v: boolean) => void) {
    try {
      await navigator.clipboard.writeText(text);
      setCopied(true);
      window.setTimeout(() => setCopied(false), 1800);
    } catch {
      setCopied(false);
    }
  }

  return (
    <div className="grid gap-4 lg:grid-cols-2">
      <Card className="gap-3 py-5">
        <CardHeader className="px-5">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <div className="flex items-center gap-2">
              <FileJson className="size-4 text-muted-foreground" />
              <CardTitle className="text-sm">Canonical Recipe JSON</CardTitle>
            </div>
            <div className="flex items-center gap-1.5">
              <Button
                type="button"
                variant="outline"
                size="sm"
                onClick={() => void copyText(jsonText, setCopiedJson)}
              >
                {copiedJson ? <Check className="size-3.5" /> : <Copy className="size-3.5" />}
                {copiedJson ? 'Copied JSON' : 'Copy JSON'}
              </Button>
              <Button
                type="button"
                size="sm"
                onClick={() =>
                  downloadBytes(filename, new TextEncoder().encode(jsonText), 'application/json')
                }
              >
                <Download className="size-3.5" /> Download .json
              </Button>
            </div>
          </div>
          <CardDescription className="text-xs">
            {hasCustomWasm ? (
              <>
                Reproducible recipe manifest carrying additive <Mono>customArtifact</Mono> SHA-256 descriptors for local user-supplied WASM steps.
              </>
            ) : (
              <>
                Pinned Moonwater recipe manifest compatible with <Mono>moonwater check-recipe</Mono>,{' '}
                <Mono>moonwater run-recipe</Mono>, and catalog validation.
              </>
            )}
          </CardDescription>
        </CardHeader>
        <CardContent className="space-y-2 px-5">
          <div className="flex flex-wrap items-center gap-1.5">
            <Badge variant={validation.composition === 'compatible' ? 'success' : 'destructive'}>
              composition: {validation.composition}
            </Badge>
            <Badge variant="outline">scientificValidation: not-provided</Badge>
            {validation.usesExplicitInputs ? (
              <Badge variant="secondary">ADR-0011 multi-port</Badge>
            ) : (
              <Badge variant="secondary">single-input</Badge>
            )}
            {hasCustomWasm ? (
              <Badge variant="warning">BYO-WASM · unverified</Badge>
            ) : null}
          </div>
          <CodeBlock
            aria-label="Exported recipe JSON"
            className="max-h-96 whitespace-pre p-3 text-xs"
          >
            {jsonText}
          </CodeBlock>
        </CardContent>
      </Card>

      <Card className="gap-3 py-5">
        <CardHeader className="px-5">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <div className="flex items-center gap-2">
              <Terminal className="size-4 text-muted-foreground" />
              <CardTitle className="text-sm">
                {hasCustomWasm ? 'CLI & Runtime Scope' : 'Moonwater CLI Command'}
              </CardTitle>
            </div>
            {!hasCustomWasm ? (
              <Button
                type="button"
                variant="outline"
                size="sm"
                onClick={() => void copyText(cliCommand, setCopiedCli)}
              >
                {copiedCli ? <Check className="size-3.5" /> : <Copy className="size-3.5" />}
                {copiedCli ? 'Copied CLI' : 'Copy command'}
              </Button>
            ) : null}
          </div>
          <CardDescription className="text-xs">
            {hasCustomWasm
              ? 'CLI moonwater run-recipe only runs sealed catalog tools. Recipes with user-supplied BYO-WASM steps execute locally in the browser or via @moonwater/wasm.'
              : 'Run this exported recipe offline on large local files with bounded streaming/DAG execution and an ADR-0008 SHA-256 provenance receipt.'}
          </CardDescription>
        </CardHeader>
        <CardContent className="space-y-3 px-5">
          {hasCustomWasm ? (
            <>
              <Alert variant="warning" data-testid="composer-export-byo-cli-notice">
                <AlertTriangle />
                <AlertDescription className="text-xs">
                  <strong className="font-medium text-foreground">
                    CLI <Mono>moonwater run-recipe</Mono> only runs sealed catalog tools.
                  </strong>{' '}
                  This recipe contains user-supplied BYO-WASM step(s) pinned by local SHA-256. Execute it locally in this browser composer (re-selecting the matching <Mono>.wasm</Mono> file on import) or programmatically via <Mono>@moonwater/wasm</Mono>.
                </AlertDescription>
              </Alert>
              <div className="space-y-1.5 rounded-lg border bg-muted/25 p-3 text-xs text-muted-foreground">
                <p className="font-medium text-foreground">Reproducibility boundary:</p>
                <p>
                  Exported JSON records each custom module&apos;s <Mono>sha256</Mono>, detected{' '}
                  <Mono>abi</Mono>, and <Mono>source: &quot;user-local&quot;</Mono> without bundling or transmitting binary bytes. When re-imported, Moonwater verifies the selected local{' '}
                  <Mono>.wasm</Mono> SHA-256 fail-closed before running.
                </p>
              </div>
            </>
          ) : (
            <>
              <CodeBlock
                aria-label="Exported CLI command"
                className="whitespace-pre-wrap break-all p-3 text-xs"
              >
                {cliCommand}
              </CodeBlock>
              <div className="space-y-1.5 rounded-lg border bg-muted/25 p-3 text-xs text-muted-foreground">
                <p className="font-medium text-foreground">Verify structure before running:</p>
                <p className="font-mono text-[11px] text-foreground">
                  moonwater check-recipe {filename} --json
                </p>
                <p className="pt-1">
                  {validation.usesExplicitInputs
                    ? 'Multi-port recipes pass one --input-port <name>=<file> flag per external input port (ADR-0011).'
                    : 'Single-input recipes accept --input <file> (or stdin) and optional --decompress gzip.'}
                </p>
              </div>
              <div className="space-y-2 border-t pt-3">
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <p className="text-xs font-medium text-foreground">
                    Compile Standalone Artifact (<Mono>moonwater compile-recipe</Mono>)
                  </p>
                  <Button
                    type="button"
                    variant="outline"
                    size="sm"
                    data-testid="composer-copy-compile-cli"
                    onClick={() => void copyText(compileCliCommand, setCopiedCompileCli)}
                  >
                    {copiedCompileCli ? <Check className="size-3.5" /> : <Copy className="size-3.5" />}
                    {copiedCompileCli ? 'Copied compile CLI' : 'Copy compile CLI'}
                  </Button>
                </div>
                <div
                  role="group"
                  aria-label="Compile target"
                  className="flex flex-wrap items-center gap-1.5"
                >
                  {COMPILE_TARGETS.map((targetOption) => (
                    <Button
                      key={targetOption}
                      type="button"
                      variant={compileTarget === targetOption ? 'default' : 'outline'}
                      size="sm"
                      aria-pressed={compileTarget === targetOption}
                      className="h-7 px-2.5 font-mono text-[11px]"
                      onClick={() => setCompileTarget(targetOption)}
                    >
                      {targetOption}
                    </Button>
                  ))}
                  <Button
                    type="button"
                    variant={compileFuse ? 'default' : 'outline'}
                    size="sm"
                    data-testid="composer-compile-fuse-toggle"
                    aria-pressed={compileFuse}
                    className="ml-auto h-7 px-2.5 font-mono text-[11px]"
                    onClick={() => setCompileFuse((prev) => !prev)}
                  >
                    {compileFuse ? 'fused' : '--no-fuse'}
                  </Button>
                </div>
                <CodeBlock
                  data-testid="composer-compile-cli-preview"
                  aria-label="Exported compile-recipe CLI command"
                  className="whitespace-pre-wrap break-all p-3 text-xs"
                >
                  <code>{compileCliCommand}</code>
                </CodeBlock>
              </div>
            </>
          )}
        </CardContent>
      </Card>
    </div>
  );
}

export function ComposerImportPanel({
  catalog,
  onImportGraph,
}: {
  catalog: Catalog;
  onImportGraph: (graph: ComposerGraph) => void;
}) {
  const [draft, setDraft] = useState('');
  const [error, setError] = useState<string | null>(null);
  const [successMsg, setSuccessMsg] = useState<string | null>(null);
  const fileRef = useRef<HTMLInputElement | null>(null);

  function applyJson(rawText: string) {
    const result = parseRecipeJson(catalog, rawText);
    if (!result.ok) {
      setError(result.error);
      setSuccessMsg(null);
      return;
    }
    setError(null);
    const customCount = result.graph.steps.filter((s) => Boolean(s.customArtifact)).length;
    setSuccessMsg(
      customCount > 0
        ? `Loaded "${result.graph.meta.name}" (${result.graph.steps.length} steps, including ${customCount} BYO-WASM ${customCount === 1 ? 'step' : 'steps'}). Select the matching local .wasm file(s) to run.`
        : `Loaded "${result.graph.meta.name}" (${result.graph.steps.length} steps) onto the canvas.`,
    );
    onImportGraph(result.graph);
  }

  async function handleFileLoad(file: File | undefined) {
    if (!file) return;
    try {
      const text = await file.text();
      setDraft(text);
      applyJson(text);
    } catch {
      setError(`Could not read file "${file.name}".`);
    }
  }

  return (
    <Card className="gap-4 py-5">
      <CardHeader className="px-5">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div>
            <CardTitle className="text-sm">Import Recipe JSON</CardTitle>
            <CardDescription className="text-xs">
              Paste any Moonwater recipe JSON or load a <Mono>.json</Mono> file from disk to visualize, inspect, and edit it offline.
            </CardDescription>
          </div>
          <div>
            <input
              ref={fileRef}
              type="file"
              accept=".json,application/json"
              aria-label="Import recipe JSON file"
              className="hidden"
              onChange={(event) => {
                void handleFileLoad(event.target.files?.[0]);
                event.target.value = '';
              }}
            />
            <Button
              type="button"
              variant="outline"
              size="sm"
              onClick={() => fileRef.current?.click()}
            >
              <FolderOpen className="size-3.5" /> Select .json file
            </Button>
          </div>
        </div>
      </CardHeader>
      <CardContent className="space-y-3 px-5">
        <textarea
          aria-label="Import recipe JSON text"
          rows={8}
          spellCheck={false}
          value={draft}
          onChange={(event) => setDraft(event.target.value)}
          placeholder='Paste a Moonwater recipe JSON object ({"ref": {"id": "...", "version": "0.1.0"}, "steps": [...], "edges": [...]})…'
          className="w-full rounded-md border border-input bg-background p-3 font-mono text-xs leading-relaxed text-foreground shadow-xs outline-none placeholder:text-muted-foreground focus-visible:border-ring focus-visible:ring-[3px] focus-visible:ring-ring/50"
        />

        {error ? (
          <Alert variant="destructive">
            <AlertTriangle />
            <AlertDescription className="text-xs">{error}</AlertDescription>
          </Alert>
        ) : null}

        {successMsg ? (
          <Alert variant="muted">
            <Check />
            <AlertDescription className="text-xs">{successMsg}</AlertDescription>
          </Alert>
        ) : null}

        <Button
          type="button"
          disabled={!draft.trim()}
          onClick={() => applyJson(draft)}
        >
          Load onto canvas
        </Button>
      </CardContent>
    </Card>
  );
}
