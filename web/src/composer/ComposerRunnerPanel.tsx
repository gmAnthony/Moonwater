import { useEffect, useMemo, useRef, useState } from 'react';
import {
  AlertTriangle,
  Check,
  ChevronDown,
  ChevronRight,
  Copy,
  Download,
  FolderOpen,
  Info,
  Play,
  ShieldCheck,
  Square,
} from 'lucide-react';
import { fetchCatalogAsset } from '../catalog/assets.ts';
import { canonicalJson, sha256Hex } from '../catalog/hash.ts';
import type { Catalog, Recipe } from '../catalog/types.ts';
import { downloadBytes } from '../components/download.ts';
import { CodeBlock, Field, Hash, Mono, StatusBadge, type BadgeKind } from '../components/design.tsx';
import { Alert, AlertDescription } from '../components/ui/alert.tsx';
import { Badge } from '../components/ui/badge.tsx';
import { Button } from '../components/ui/button.tsx';
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from '../components/ui/card.tsx';
import { Checkbox } from '../components/ui/checkbox.tsx';
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from '../components/ui/collapsible.tsx';
import { NativeSelect } from '../components/ui/native-select.tsx';
import {
  GZIP_DECOMPRESS_TOOL_ID,
  findGzipDecompressArtifact,
  formatGzipDecompressionNotice,
  isBinaryUpload,
} from '../workbench/gzipBoundary.ts';
import { sitePolicy } from '../workbench/policy.ts';
import { buildRecipeReceipt } from '../workbench/receipt.ts';
import {
  formatByteCount,
  formatDurationMs,
  recipeInputPresetsForPort,
  resolveRecipePipeline,
  tryFormatJson,
  type RecipeInputPreset,
  type ResolvedRecipeInput,
  type ResolvedRecipeStep,
  type StepStatus,
} from '../workbench/recipeRunner.ts';
import { useRecipeRunner } from '../workbench/useRecipeRunner.ts';
import type { ComposerValidationResult } from './types.ts';

type PortBuffer = {
  bytes: Uint8Array;
  text: string;
  isBinary: boolean;
  tooLargeForEditor: boolean;
  sourceLabel: string;
  selectedPresetId: string;
  loadedPresetKey: string | null;
  error: string | null;
};

function stepBadgeKind(status: StepStatus): BadgeKind {
  if (status === 'ok') return 'pass';
  if (status === 'error') return 'fail';
  if (status === 'running') return 'warn';
  return 'quiet';
}

export function ComposerRunnerPanel({
  catalog,
  recipe,
  validation,
}: {
  catalog: Catalog;
  recipe: Recipe;
  validation: ComposerValidationResult;
}) {
  const plan = useMemo(() => resolveRecipePipeline(catalog, recipe), [catalog, recipe]);
  const planSignature = useMemo(() => canonicalJson(recipe), [recipe]);

  if (validation.composition !== 'compatible' || !plan.ok) {
    return (
      <Alert variant="muted" data-testid="composer-runner-blocked">
        <Info />
        <AlertDescription>
          Live local WASM execution is disabled until the composed graph is structurally compatible.{' '}
          {validation.errors[0]?.message ?? (!plan.ok ? plan.reason : '')}
        </AlertDescription>
      </Alert>
    );
  }

  return (
    <ComposerRunnerActive
      key={planSignature}
      catalog={catalog}
      recipe={recipe}
      steps={plan.steps}
      recipeInputs={plan.recipeInputs}
      hasExplicitInputs={plan.hasExplicitInputs}
      sinkStepIds={plan.sinkStepIds}
    />
  );
}

function ComposerRunnerActive({
  catalog,
  recipe,
  steps,
  recipeInputs,
  hasExplicitInputs,
  sinkStepIds,
}: {
  catalog: Catalog;
  recipe: Recipe;
  steps: readonly ResolvedRecipeStep[];
  recipeInputs: readonly ResolvedRecipeInput[];
  hasExplicitInputs: boolean;
  sinkStepIds: readonly string[];
}) {
  const runner = useRecipeRunner(steps, recipe.ref);
  const gzipArtifact = useMemo(() => findGzipDecompressArtifact(catalog), [catalog]);
  const canOptInGzip = Boolean(
    !hasExplicitInputs
    && gzipArtifact
    && steps[0]?.tool.ref.id !== GZIP_DECOMPRESS_TOOL_ID,
  );
  const [decompressGzip, setDecompressGzip] = useState(false);
  const [prettyOutput, setPrettyOutput] = useState(false);
  const [copyState, setCopyState] = useState<'idle' | 'copied' | 'failed'>('idle');
  const fileRefs = useRef<Record<string, HTMLInputElement | null>>({});

  const presetsByPort = useMemo(() => {
    const map = new Map<string, RecipeInputPreset[]>();
    const stepById = new Map(steps.map((s) => [s.stepId, s]));
    for (const binding of recipeInputs) {
      map.set(
        binding.name,
        recipeInputPresetsForPort(catalog, stepById.get(binding.toStep), binding.toPort),
      );
    }
    return map;
  }, [catalog, recipeInputs, steps]);

  const [portBuffers, setPortBuffers] = useState<Record<string, PortBuffer>>(() => {
    const init: Record<string, PortBuffer> = {};
    for (const binding of recipeInputs) {
      const presets = presetsByPort.get(binding.name) ?? [];
      const first = presets[0];
      init[binding.name] = {
        bytes: new Uint8Array(0),
        text: '',
        isBinary: false,
        tooLargeForEditor: false,
        sourceLabel: first ? `Catalog fixture (${first.label})` : 'Custom text',
        selectedPresetId: first?.exampleId ?? '',
        loadedPresetKey: null,
        error: null,
      };
    }
    return init;
  });

  // Load any selected preset fixtures that haven't been loaded yet.
  const pendingPresets = useMemo(() => {
    const list: { portName: string; preset: RecipeInputPreset; key: string }[] = [];
    for (const binding of recipeInputs) {
      const buf = portBuffers[binding.name];
      if (!buf || !buf.selectedPresetId) continue;
      const preset = (presetsByPort.get(binding.name) ?? []).find(
        (item) => item.exampleId === buf.selectedPresetId,
      );
      if (!preset) continue;
      const key = `${binding.name}:${preset.exampleId}`;
      if (buf.loadedPresetKey !== key) {
        list.push({ portName: binding.name, preset, key });
      }
    }
    return list;
  }, [portBuffers, presetsByPort, recipeInputs]);

  useEffect(() => {
    if (pendingPresets.length === 0) return;
    const controller = new AbortController();
    for (const req of pendingPresets) {
      void fetchCatalogAsset(req.preset.asset, controller.signal)
        .then((bytes) => {
          if (controller.signal.aborted) return;
          const label = req.preset.asset.path.split('/').pop() ?? req.preset.label;
          const binary = isBinaryUpload(label, bytes);
          const tooLarge = !binary && bytes.byteLength > sitePolicy.previewBudgetBytes;
          setPortBuffers((prev) => {
            const existing = prev[req.portName];
            if (!existing) return prev;
            return {
              ...prev,
              [req.portName]: {
                ...existing,
                bytes,
                isBinary: binary,
                tooLargeForEditor: tooLarge,
                text: binary || tooLarge ? '' : new TextDecoder().decode(bytes),
                sourceLabel: `Catalog fixture (${label})`,
                loadedPresetKey: req.key,
                error: null,
              },
            };
          });
        })
        .catch((err: unknown) => {
          if (controller.signal.aborted) return;
          const message = err instanceof Error ? err.message : 'Failed to load fixture.';
          setPortBuffers((prev) => {
            const existing = prev[req.portName];
            if (!existing) return prev;
            return {
              ...prev,
              [req.portName]: {
                ...existing,
                loadedPresetKey: req.key,
                error: message,
              },
            };
          });
        });
    }
    return () => controller.abort();
  }, [pendingPresets]);

  const busy = runner.state.phase === 'preparing' || runner.state.phase === 'running';
  const presetLoading = pendingPresets.length > 0;

  const inputError = useMemo(() => {
    let total = 0;
    for (const binding of recipeInputs) {
      const buf = portBuffers[binding.name];
      if (buf?.error) return `Port "${binding.name}": ${buf.error}`;
      total += buf?.bytes.byteLength ?? 0;
    }
    if (total > sitePolicy.maxInputBytes) {
      return `Combined inputs (${formatByteCount(total)}) exceed the ${formatByteCount(sitePolicy.maxInputBytes)} browser policy limit.`;
    }
    return null;
  }, [portBuffers, recipeInputs]);

  function handlePresetSelect(portName: string, exampleId: string) {
    setPortBuffers((prev) => {
      const existing = prev[portName];
      if (!existing) return prev;
      return {
        ...prev,
        [portName]: {
          ...existing,
          selectedPresetId: exampleId,
          loadedPresetKey: null,
          isBinary: false,
          error: null,
        },
      };
    });
    runner.reset();
  }

  function handleTextChange(portName: string, nextText: string) {
    const encoded = new TextEncoder().encode(nextText);
    const err =
      encoded.byteLength > sitePolicy.maxInputBytes
        ? `Input exceeds the ${formatByteCount(sitePolicy.maxInputBytes)} browser policy limit.`
        : null;
    setPortBuffers((prev) => {
      const existing = prev[portName];
      if (!existing) return prev;
      return {
        ...prev,
        [portName]: {
          ...existing,
          bytes: encoded,
          text: nextText,
          isBinary: false,
          tooLargeForEditor: false,
          sourceLabel: 'Custom text',
          selectedPresetId: '',
          loadedPresetKey: null,
          error: err,
        },
      };
    });
  }

  async function handleFileUpload(portName: string, file: File | undefined) {
    if (!file) return;
    if (file.size > sitePolicy.maxInputBytes) {
      setPortBuffers((prev) => {
        const existing = prev[portName];
        if (!existing) return prev;
        return {
          ...prev,
          [portName]: {
            ...existing,
            error: `File "${file.name}" (${formatByteCount(file.size)}) exceeds the 5 MiB browser policy limit.`,
          },
        };
      });
      return;
    }
    try {
      const buffer = await file.arrayBuffer();
      const bytes = new Uint8Array(buffer);
      const binary = isBinaryUpload(file.name, bytes);
      const tooLarge = !binary && bytes.byteLength > sitePolicy.previewBudgetBytes;
      setPortBuffers((prev) => {
        const existing = prev[portName];
        if (!existing) return prev;
        return {
          ...prev,
          [portName]: {
            ...existing,
            bytes,
            isBinary: binary,
            tooLargeForEditor: tooLarge,
            text: binary || tooLarge ? '' : new TextDecoder().decode(bytes),
            sourceLabel: `Local file (${file.name})`,
            selectedPresetId: '',
            loadedPresetKey: null,
            error: null,
          },
        };
      });
      runner.reset();
    } catch {
      setPortBuffers((prev) => {
        const existing = prev[portName];
        if (!existing) return prev;
        return {
          ...prev,
          [portName]: { ...existing, error: `Could not read local file "${file.name}".` },
        };
      });
    }
  }

  function handleRun() {
    if (busy || presetLoading || inputError) return;
    setCopyState('idle');
    setPrettyOutput(false);
    if (hasExplicitInputs) {
      const portMap: Record<string, Uint8Array> = {};
      for (const binding of recipeInputs) {
        portMap[binding.name] = portBuffers[binding.name]?.bytes ?? new Uint8Array(0);
      }
      void runner.run(portMap);
    } else {
      const primaryName = recipeInputs[0]?.name ?? 'input';
      const bytes = portBuffers[primaryName]?.bytes ?? new Uint8Array(0);
      void runner.run(bytes, {
        gzipDecompressArtifact: decompressGzip && canOptInGzip ? gzipArtifact : undefined,
      });
    }
  }

  const finalText = runner.state.finalPreview ?? '';
  const formattedJson = useMemo(() => {
    if (runner.state.phase !== 'completed' || runner.state.finalPreviewTruncated) return null;
    return tryFormatJson(finalText);
  }, [finalText, runner.state.phase, runner.state.finalPreviewTruncated]);
  const displayedOutput = prettyOutput && formattedJson !== null ? formattedJson : finalText;

  async function handleCopyOutput() {
    if (!runner.state.finalOutputBytes) return;
    try {
      await navigator.clipboard.writeText(new TextDecoder().decode(runner.state.finalOutputBytes));
      setCopyState('copied');
    } catch {
      setCopyState('failed');
    }
  }

  function handleDownloadOutput() {
    if (!runner.state.finalOutputBytes) return;
    const ext = formattedJson !== null ? 'json' : 'txt';
    const media = formattedJson !== null ? 'application/json' : 'text/plain;charset=utf-8';
    downloadBytes(`${recipe.ref.id}-${recipe.ref.version}-output.${ext}`, runner.state.finalOutputBytes, media);
  }

  async function handleDownloadReceipt() {
    if (
      runner.state.phase !== 'completed'
      || !runner.state.finalOutputBytes
      || !runner.state.finalOutputSha256
      || !runner.state.inputDigests
    ) {
      return;
    }
    const recipeSha256 = await sha256Hex(new TextEncoder().encode(canonicalJson(recipe)));
    const receiptText = buildRecipeReceipt({
      recipe: {
        id: recipe.ref.id,
        version: recipe.ref.version,
        sha256: recipeSha256,
      },
      decompress: runner.state.decompression ? 'gzip' : null,
      inputs: runner.state.inputDigests,
      output: {
        bytes: runner.state.finalOutputBytes.byteLength,
        sha256: runner.state.finalOutputSha256,
      },
    });
    downloadBytes(
      `${recipe.ref.id}-${recipe.ref.version}.receipt.json`,
      new TextEncoder().encode(receiptText),
      'application/json',
    );
  }

  return (
    <div className="space-y-4">
      <Card className="gap-4 py-5">
        <CardHeader className="px-5">
          <CardTitle className="text-sm">
            Run composed recipe locally in browser WASM (zero uploads)
          </CardTitle>
          <CardDescription>
            Executes each pinned step in deterministic topological order inside an isolated local Web Worker. Files stay on your machine.
          </CardDescription>
        </CardHeader>
        <CardContent className="space-y-4 px-5">
          <div className="space-y-3">
            {recipeInputs.map((binding) => {
              const buf = portBuffers[binding.name];
              const presets = presetsByPort.get(binding.name) ?? [];
              const loadingThis = pendingPresets.some((p) => p.portName === binding.name);
              return (
                <div
                  key={binding.name}
                  data-testid={`composer-run-port-${binding.name}`}
                  className="space-y-2.5 rounded-lg border bg-muted/15 p-3.5"
                >
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <div className="flex flex-wrap items-center gap-2 text-xs">
                      <Mono className="font-semibold text-foreground">{binding.name}</Mono>
                      <span className="text-muted-foreground">
                        → <Mono>{binding.toStep}.{binding.toPort}</Mono> ({binding.tool.name})
                      </span>
                    </div>
                    <span className="font-mono text-xs text-muted-foreground">
                      {formatByteCount(buf?.bytes.byteLength ?? 0)} ({buf?.bytes.byteLength ?? 0} bytes)
                    </span>
                  </div>

                  <div className="flex flex-wrap items-end gap-2">
                    {presets.length > 0 ? (
                      <div className="min-w-[14rem] flex-1">
                        <Field label={`Sample fixture (${binding.name})`} htmlFor={`composer-preset-${binding.name}`}>
                          <NativeSelect
                            id={`composer-preset-${binding.name}`}
                            className="h-8 bg-background text-xs"
                            value={buf?.selectedPresetId ?? ''}
                            disabled={busy}
                            onChange={(event) => handlePresetSelect(binding.name, event.target.value)}
                          >
                            <option value="">Custom input</option>
                            {presets.map((preset) => (
                              <option key={preset.exampleId} value={preset.exampleId}>
                                {preset.label}
                              </option>
                            ))}
                          </NativeSelect>
                        </Field>
                      </div>
                    ) : null}

                    <div>
                      <input
                        ref={(el) => {
                          fileRefs.current[binding.name] = el;
                        }}
                        type="file"
                        aria-label={`Select local file for ${binding.name}`}
                        data-testid={`composer-file-${binding.name}`}
                        className="hidden"
                        onChange={(event) => {
                          void handleFileUpload(binding.name, event.target.files?.[0]);
                          event.target.value = '';
                        }}
                      />
                      <Button
                        type="button"
                        variant="outline"
                        size="sm"
                        className="h-8"
                        disabled={busy}
                        onClick={() => fileRefs.current[binding.name]?.click()}
                      >
                        <FolderOpen className="size-3.5" /> Select file
                      </Button>
                    </div>
                  </div>

                  {buf?.isBinary ? (
                    <div className="rounded-md border bg-muted/30 p-2.5 text-xs text-muted-foreground">
                      Binary file loaded ({formatByteCount(buf.bytes.byteLength)}).
                    </div>
                  ) : buf?.tooLargeForEditor ? (
                    <div className="rounded-md border bg-muted/30 p-2.5 text-xs text-muted-foreground">
                      Loaded {formatByteCount(buf.bytes.byteLength)} into memory (inline editing disabled above 1 MiB).
                    </div>
                  ) : (
                    <textarea
                      id={`composer-input-${binding.name}`}
                      aria-label={`Composer input ${binding.name}`}
                      rows={5}
                      spellCheck={false}
                      disabled={busy || loadingThis}
                      value={loadingThis ? 'Loading verified catalog fixture…' : (buf?.text ?? '')}
                      onChange={(event) => handleTextChange(binding.name, event.target.value)}
                      placeholder={`Paste plain-text input for "${binding.name}"…`}
                      className="w-full rounded-md border border-input bg-background p-2.5 font-mono text-xs leading-relaxed text-foreground shadow-xs outline-none placeholder:text-muted-foreground focus-visible:border-ring focus-visible:ring-[3px] focus-visible:ring-ring/50 disabled:opacity-60"
                    />
                  )}
                  <p className="text-[11px] text-muted-foreground">
                    Source: <Mono className="text-foreground">{buf?.sourceLabel ?? 'Custom text'}</Mono>
                  </p>
                </div>
              );
            })}
          </div>

          {canOptInGzip ? (
            <label
              htmlFor="composer-decompress-gzip"
              className="flex cursor-pointer items-center gap-2 rounded-lg border bg-muted/20 p-2.5 text-xs"
            >
              <Checkbox
                id="composer-decompress-gzip"
                checked={decompressGzip}
                disabled={busy}
                onCheckedChange={(checked) => setDecompressGzip(checked === true)}
              />
              <span>
                Input is gzip / BGZF (opt-in decompression via <Mono>moonwater.gzip-decompress</Mono>)
              </span>
            </label>
          ) : null}

          {inputError ? (
            <Alert variant="destructive">
              <AlertTriangle />
              <AlertDescription className="text-xs">{inputError}</AlertDescription>
            </Alert>
          ) : null}

          <div className="flex flex-wrap items-center gap-2">
            <Button
              type="button"
              disabled={busy || presetLoading || Boolean(inputError)}
              onClick={handleRun}
            >
              <Play /> Run composed recipe
            </Button>
            <Button type="button" variant="outline" disabled={!busy} onClick={runner.cancel}>
              <Square /> Cancel
            </Button>
            <p role="status" data-testid="composer-run-status" className="ml-1 text-xs text-muted-foreground">
              {presetLoading ? 'Loading sample fixture…' : runner.state.summary}
            </p>
          </div>
        </CardContent>
      </Card>

      {/* Step execution traces */}
      {runner.state.phase !== 'idle' ? (
        <div className="space-y-2">
          {runner.state.decompression ? (
            <div className="flex flex-wrap items-center justify-between gap-2 rounded-lg border bg-muted/30 px-3 py-2 text-xs">
              <span>{formatGzipDecompressionNotice(runner.state.decompression)}</span>
            </div>
          ) : null}
          <div className="grid gap-2 sm:grid-cols-2 lg:grid-cols-3">
            {runner.state.steps.map((trace) => (
              <StepTraceCard key={trace.stepId} trace={trace} />
            ))}
          </div>
        </div>
      ) : null}

      {/* Final output + ADR-0008 Receipt */}
      {runner.state.phase === 'completed' && runner.state.finalOutputBytes ? (
        <Card className="gap-3 py-5">
          <CardHeader className="px-5">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <div>
                <CardTitle className="text-sm">Composed recipe output</CardTitle>
                <CardDescription className="text-xs">
                  {sinkStepIds.length >= 2
                    ? `Fan-out JSON bundle from ${sinkStepIds.join(', ')}`
                    : `Terminal sink: ${sinkStepIds[0] ?? steps[steps.length - 1]?.stepId}`}{' '}
                  · {formatByteCount(runner.state.finalOutputBytes.byteLength)}
                  {runner.state.totalElapsedMs !== undefined
                    ? ` · ${formatDurationMs(runner.state.totalElapsedMs)}`
                    : ''}
                </CardDescription>
              </div>
              <div className="flex flex-wrap items-center gap-1.5">
                {formattedJson !== null ? (
                  <Button
                    type="button"
                    variant="ghost"
                    size="sm"
                    onClick={() => setPrettyOutput((v) => !v)}
                  >
                    {prettyOutput ? 'Canonical' : 'Pretty JSON'}
                  </Button>
                ) : null}
                <Button type="button" variant="outline" size="sm" onClick={() => void handleCopyOutput()}>
                  {copyState === 'copied' ? <Check /> : <Copy />}
                  {copyState === 'copied' ? 'Copied' : 'Copy output'}
                </Button>
                <Button type="button" variant="outline" size="sm" onClick={handleDownloadOutput}>
                  <Download /> Output
                </Button>
                {runner.state.inputDigests && runner.state.finalOutputSha256 ? (
                  <Button
                    type="button"
                    variant="outline"
                    size="sm"
                    onClick={() => void handleDownloadReceipt()}
                  >
                    <ShieldCheck /> Download receipt (.json)
                  </Button>
                ) : null}
              </div>
            </div>
          </CardHeader>
          <CardContent className="space-y-3 px-5">
            <CodeBlock
              aria-label="Composer final output"
              className="max-h-80 min-h-20 whitespace-pre-wrap break-all"
            >
              {displayedOutput || <span className="text-muted-foreground">(empty output — 0 bytes)</span>}
            </CodeBlock>
            <div className="space-y-1 rounded-lg border bg-muted/30 p-3 text-xs text-muted-foreground">
              {runner.state.finalOutputSha256 ? (
                <p>
                  Output SHA-256: <Hash value={runner.state.finalOutputSha256} />
                </p>
              ) : null}
              <p>
                Browser-observed output from local WebAssembly execution (<Mono>composition: compatible</Mono>,{' '}
                <Mono>scientificValidation: not-provided</Mono>). Structural contract checks do not replace whole-workflow scientific validation.
              </p>
            </div>
          </CardContent>
        </Card>
      ) : null}
    </div>
  );
}

function StepTraceCard({
  trace,
}: {
  trace: {
    stepId: string;
    toolName: string;
    status: StepStatus;
    elapsedMs?: number;
    outputBytes?: number;
    preview?: string;
    errorMessage?: string;
  };
}) {
  const [open, setOpen] = useState(false);
  return (
    <div className="rounded-lg border bg-card p-3 text-xs space-y-1.5">
      <div className="flex items-center justify-between gap-2">
        <span className="truncate font-mono font-medium text-foreground">{trace.stepId}</span>
        <StatusBadge kind={stepBadgeKind(trace.status)}>{trace.status}</StatusBadge>
      </div>
      <div className="flex items-center justify-between gap-2 text-muted-foreground">
        <span className="truncate">{trace.toolName}</span>
        <span className="shrink-0 font-mono">
          {trace.elapsedMs !== undefined ? formatDurationMs(trace.elapsedMs) : '—'}
        </span>
      </div>
      {trace.errorMessage ? (
        <p className="text-destructive">{trace.errorMessage}</p>
      ) : null}
      {trace.status === 'ok' && trace.preview !== undefined ? (
        <Collapsible open={open} onOpenChange={setOpen}>
          <CollapsibleTrigger asChild>
            <Button type="button" variant="ghost" size="sm" className="-ml-2 h-6 px-2 text-[11px]">
              {open ? <ChevronDown className="size-3" /> : <ChevronRight className="size-3" />}
              {open ? 'Hide output' : `Inspect (${formatByteCount(trace.outputBytes ?? 0)})`}
            </Button>
          </CollapsibleTrigger>
          <CollapsibleContent className="mt-1">
            <CodeBlock className="max-h-36 whitespace-pre-wrap break-all p-2 text-[11px]">
              {trace.preview || '(empty)'}
            </CodeBlock>
          </CollapsibleContent>
        </Collapsible>
      ) : null}
      <div className="hidden">
        <Badge variant="outline">{trace.stepId}</Badge>
      </div>
    </div>
  );
}
