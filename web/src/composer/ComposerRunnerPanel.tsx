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
  Trash2,
} from 'lucide-react';
import { fetchCatalogAsset } from '../catalog/assets.ts';
import { canonicalJson, sha256Hex } from '../catalog/hash.ts';
import type { Catalog, Recipe } from '../catalog/types.ts';
import { downloadBlob, downloadBytes } from '../components/download.ts';
import { CodeBlock, Field, Hash, Mono, StatusBadge, type BadgeKind } from '../components/design.tsx';
import { Alert, AlertDescription } from '../components/ui/alert.tsx';
import { Badge } from '../components/ui/badge.tsx';
import { Button } from '../components/ui/button.tsx';
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from '../components/ui/card.tsx';
import { Checkbox } from '../components/ui/checkbox.tsx';
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from '../components/ui/collapsible.tsx';
import { NativeSelect } from '../components/ui/native-select.tsx';
import type { StreamInputSource } from '../workbench/adapter.ts';
import { hasSaveFilePickerSupport, pickSaveFileSink } from '../workbench/diskSink.ts';
import { formatStreamingBadge } from '../workbench/environment.ts';
import {
  GZIP_DECOMPRESS_TOOL_ID,
  findGzipDecompressArtifact,
  formatGzipDecompressionNotice,
  hasGzipMagic,
  isBinaryUpload,
} from '../workbench/gzipBoundary.ts';
import {
  clearBrowserOpfsCheckpoints,
  hasBrowserOpfsSupport,
} from '../workbench/opfsStageStore.ts';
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
import type { OutputWritableSink } from '../workbench/useWorkbench.ts';
import {
  buildCustomRunReport,
  type ByoWasmModule,
  type CustomRunReportArtifact,
} from './byoWasm.ts';
import { hasCustomWasmSteps, resolveComposerPipeline } from './model.ts';
import type { ComposerGraph, ComposerStepNode, ComposerValidationResult } from './types.ts';
import { useMixedComposerRunner } from './useMixedComposerRunner.ts';

type PortBuffer = {
  bytes: Uint8Array;
  file: File | null;
  text: string;
  isBinary: boolean;
  tooLargeForEditor: boolean;
  sourceLabel: string;
  selectedPresetId: string;
  loadedPresetKey: string | null;
  error: string | null;
};

type ActiveRunnerHandle = ReturnType<typeof useRecipeRunner>;

async function inspectComposerLocalFile(file: File): Promise<{
  bytes: Uint8Array;
  file: File | null;
  text: string;
  isBinary: boolean;
  tooLargeForEditor: boolean;
}> {
  const headLen = Math.min(file.size, 4);
  const headBytes = headLen > 0
    ? new Uint8Array(await file.slice(0, headLen).arrayBuffer())
    : new Uint8Array(0);
  const headBinary = isBinaryUpload(file.name, headBytes) || hasGzipMagic(headBytes) || /\.bam$/i.test(file.name);

  if (headBinary || file.size > sitePolicy.previewBudgetBytes) {
    return {
      bytes: new Uint8Array(0),
      file,
      text: '',
      isBinary: headBinary,
      tooLargeForEditor: !headBinary,
    };
  }

  const bytes = new Uint8Array(await file.arrayBuffer());
  const binary = isBinaryUpload(file.name, bytes);
  if (binary) {
    return {
      bytes: new Uint8Array(0),
      file,
      text: '',
      isBinary: true,
      tooLargeForEditor: false,
    };
  }
  return {
    bytes,
    file: null,
    text: new TextDecoder().decode(bytes),
    isBinary: false,
    tooLargeForEditor: false,
  };
}

function stepBadgeKind(status: StepStatus): BadgeKind {
  if (status === 'ok') return 'pass';
  if (status === 'error') return 'fail';
  if (status === 'running') return 'warn';
  return 'quiet';
}

export function ComposerRunnerPanel({
  catalog,
  graph,
  recipe,
  validation,
  byoModules,
  onAttachByoWasm,
  onRunStateChange,
}: {
  catalog: Catalog;
  graph: ComposerGraph;
  recipe: Recipe;
  validation: ComposerValidationResult;
  byoModules: ReadonlyMap<string, ByoWasmModule>;
  onAttachByoWasm?: (stepId: string, file: File) => Promise<string | null>;
  onRunStateChange?: (info: { running: boolean; activeStepId: string | null }) => void;
}) {
  const hasCustomWasm = hasCustomWasmSteps(graph);
  const customSteps = useMemo(
    () => graph.steps.filter((step) => Boolean(step.customArtifact)),
    [graph.steps],
  );
  const missingCustomSteps = useMemo(
    () =>
      customSteps.filter(
        (step) => step.customArtifact && !byoModules.has(step.customArtifact.sha256),
      ),
    [customSteps, byoModules],
  );

  const plan = useMemo(
    () =>
      hasCustomWasm
        ? resolveComposerPipeline(catalog, graph, validation, byoModules)
        : resolveRecipePipeline(catalog, recipe),
    [byoModules, catalog, graph, hasCustomWasm, recipe, validation],
  );

  const loadedByoSignature = useMemo(
    () =>
      customSteps
        .map((s) => `${s.id}:${s.customArtifact?.sha256 ?? ''}:${byoModules.has(s.customArtifact?.sha256 ?? '') ? '1' : '0'}`)
        .join('|'),
    [byoModules, customSteps],
  );
  const planSignature = useMemo(
    () => `${canonicalJson(recipe)}::${loadedByoSignature}`,
    [loadedByoSignature, recipe],
  );

  const blocked =
    validation.composition !== 'compatible'
    || (hasCustomWasm && missingCustomSteps.length > 0)
    || !plan.ok;

  useEffect(() => {
    if (blocked) {
      onRunStateChange?.({ running: false, activeStepId: null });
    }
  }, [blocked, onRunStateChange]);

  if (validation.composition !== 'compatible') {
    return (
      <Alert variant="muted" data-testid="composer-runner-blocked">
        <Info />
        <AlertDescription>
          Live local WASM execution is disabled until the composed graph is structurally compatible.{' '}
          {validation.errors[0]?.message ?? ''}
        </AlertDescription>
      </Alert>
    );
  }

  if (hasCustomWasm && missingCustomSteps.length > 0) {
    return (
      <MissingByoBinariesCard
        missingSteps={missingCustomSteps}
        onAttachByoWasm={onAttachByoWasm}
      />
    );
  }

  if (!plan.ok) {
    return (
      <Alert variant="muted" data-testid="composer-runner-blocked">
        <Info />
        <AlertDescription>
          Live local WASM execution is unavailable for this graph. {plan.reason}
        </AlertDescription>
      </Alert>
    );
  }

  if (hasCustomWasm) {
    return (
      <ByoComposerRunner
        key={planSignature}
        catalog={catalog}
        recipe={recipe}
        steps={plan.steps}
        recipeInputs={plan.recipeInputs}
        hasExplicitInputs={plan.hasExplicitInputs}
        sinkStepIds={plan.sinkStepIds}
        customSteps={customSteps}
        byoModules={byoModules}
        onRunStateChange={onRunStateChange}
      />
    );
  }

  return (
    <CatalogComposerRunner
      key={planSignature}
      catalog={catalog}
      recipe={recipe}
      steps={plan.steps}
      recipeInputs={plan.recipeInputs}
      hasExplicitInputs={plan.hasExplicitInputs}
      sinkStepIds={plan.sinkStepIds}
      onRunStateChange={onRunStateChange}
    />
  );
}

function MissingByoBinariesCard({
  missingSteps,
  onAttachByoWasm,
}: {
  missingSteps: readonly ComposerStepNode[];
  onAttachByoWasm?: (stepId: string, file: File) => Promise<string | null>;
}) {
  const inputRefs = useRef<Record<string, HTMLInputElement | null>>({});
  const [errorsByStep, setErrorsByStep] = useState<Record<string, string>>({});

  async function handleSelectWasm(stepId: string, file: File | undefined) {
    if (!file || !onAttachByoWasm) return;
    const err = await onAttachByoWasm(stepId, file);
    if (err) {
      setErrorsByStep((prev) => ({ ...prev, [stepId]: err }));
    } else {
      setErrorsByStep((prev) => {
        const next = { ...prev };
        delete next[stepId];
        return next;
      });
    }
  }

  return (
    <Card data-testid="composer-byo-missing-binaries" className="gap-4 py-5">
      <CardHeader className="px-5">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <CardTitle className="text-sm">
            Select matching local .wasm module(s) to run
          </CardTitle>
          <Badge variant="warning">User-supplied WASM · unverified</Badge>
        </div>
        <CardDescription className="text-xs">
          Imported BYO-WASM recipes store only SHA-256 descriptors (never binary bytes). Re-select each matching <Mono>.wasm</Mono> file locally; Moonwater verifies zero host imports and exact SHA-256 match fail-closed before execution.
        </CardDescription>
      </CardHeader>
      <CardContent className="space-y-3 px-5">
        {missingSteps.map((step) => {
          const custom = step.customArtifact!;
          const err = errorsByStep[step.id];
          return (
            <div
              key={step.id}
              data-testid={`composer-byo-attach-${step.id}`}
              className="space-y-2 rounded-lg border border-warning/40 bg-warning/5 p-3 text-xs"
            >
              <div className="flex flex-wrap items-center justify-between gap-2">
                <div className="space-y-0.5">
                  <p className="font-mono font-semibold text-foreground">
                    {step.id}{' '}
                    <span className="font-normal text-muted-foreground">
                      ({step.toolRef.id}@{step.toolRef.version} · {custom.abi})
                    </span>
                  </p>
                  <p className="break-all font-mono text-[11px] text-muted-foreground">
                    Expected SHA-256: <span className="text-foreground">{custom.sha256}</span>
                  </p>
                </div>
                <div>
                  <input
                    ref={(el) => {
                      inputRefs.current[step.id] = el;
                    }}
                    type="file"
                    accept=".wasm,application/wasm"
                    aria-label={`Select matching WASM file for ${step.id}`}
                    className="hidden"
                    onChange={(event) => {
                      void handleSelectWasm(step.id, event.target.files?.[0]);
                      event.target.value = '';
                    }}
                  />
                  <Button
                    type="button"
                    variant="outline"
                    size="sm"
                    className="h-8"
                    onClick={() => inputRefs.current[step.id]?.click()}
                  >
                    <FolderOpen className="size-3.5" /> Select .wasm module
                  </Button>
                </div>
              </div>
              {err ? (
                <Alert variant="destructive">
                  <AlertTriangle />
                  <AlertDescription className="text-xs">{err}</AlertDescription>
                </Alert>
              ) : null}
            </div>
          );
        })}
      </CardContent>
    </Card>
  );
}

function CatalogComposerRunner(props: {
  catalog: Catalog;
  recipe: Recipe;
  steps: readonly ResolvedRecipeStep[];
  recipeInputs: readonly ResolvedRecipeInput[];
  hasExplicitInputs: boolean;
  sinkStepIds: readonly string[];
  onRunStateChange?: (info: { running: boolean; activeStepId: string | null }) => void;
}) {
  const runner = useRecipeRunner(props.steps, props.recipe.ref);
  return <ComposerRunnerActive {...props} runner={runner} customSteps={[]} />;
}

function ByoComposerRunner(props: {
  catalog: Catalog;
  recipe: Recipe;
  steps: readonly ResolvedRecipeStep[];
  recipeInputs: readonly ResolvedRecipeInput[];
  hasExplicitInputs: boolean;
  sinkStepIds: readonly string[];
  customSteps: readonly ComposerStepNode[];
  byoModules: ReadonlyMap<string, ByoWasmModule>;
  onRunStateChange?: (info: { running: boolean; activeStepId: string | null }) => void;
}) {
  const runner = useMixedComposerRunner(props.steps, props.recipe.ref, props.byoModules);
  return (
    <ComposerRunnerActive
      catalog={props.catalog}
      recipe={props.recipe}
      steps={props.steps}
      recipeInputs={props.recipeInputs}
      hasExplicitInputs={props.hasExplicitInputs}
      sinkStepIds={props.sinkStepIds}
      customSteps={props.customSteps}
      runner={runner}
      onRunStateChange={props.onRunStateChange}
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
  customSteps,
  runner,
  onRunStateChange,
}: {
  catalog: Catalog;
  recipe: Recipe;
  steps: readonly ResolvedRecipeStep[];
  recipeInputs: readonly ResolvedRecipeInput[];
  hasExplicitInputs: boolean;
  sinkStepIds: readonly string[];
  customSteps: readonly ComposerStepNode[];
  runner: ActiveRunnerHandle;
  onRunStateChange?: (info: { running: boolean; activeStepId: string | null }) => void;
}) {
  const hasCustomWasm = customSteps.length > 0;
  const gzipArtifact = useMemo(() => findGzipDecompressArtifact(catalog), [catalog]);
  const canOptInGzip = Boolean(
    !hasExplicitInputs
    && gzipArtifact
    && steps[0]?.tool.ref.id !== GZIP_DECOMPRESS_TOOL_ID,
  );
  const [decompressGzip, setDecompressGzip] = useState(false);
  const [prettyOutput, setPrettyOutput] = useState(false);
  const [copyState, setCopyState] = useState<'idle' | 'copied' | 'failed'>('idle');
  const [enableOpfsCheckpoints, setEnableOpfsCheckpoints] = useState(false);
  const [opfsClearNotice, setOpfsClearNotice] = useState<string | null>(null);
  const [streamedFilename, setStreamedFilename] = useState<string | null>(null);
  const opfsSupported = hasBrowserOpfsSupport();
  const diskSinkSupported = hasSaveFilePickerSupport();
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
        file: null,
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
                file: null,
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
  const liveActiveStepId =
    runner.state.activeStepIndex !== undefined
      ? (steps[runner.state.activeStepIndex]?.stepId ?? null)
      : null;

  useEffect(() => {
    onRunStateChange?.({ running: busy, activeStepId: liveActiveStepId });
  }, [busy, liveActiveStepId, onRunStateChange]);

  const presetLoading = pendingPresets.length > 0;

  const inputError = useMemo(() => {
    for (const binding of recipeInputs) {
      const buf = portBuffers[binding.name];
      if (buf?.error) return `Port "${binding.name}": ${buf.error}`;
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
          file: null,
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
    setPortBuffers((prev) => {
      const existing = prev[portName];
      if (!existing) return prev;
      return {
        ...prev,
        [portName]: {
          ...existing,
          bytes: encoded,
          file: null,
          text: nextText,
          isBinary: false,
          tooLargeForEditor: false,
          sourceLabel: 'Custom text',
          selectedPresetId: '',
          loadedPresetKey: null,
          error: null,
        },
      };
    });
  }

  async function handleFileUpload(portName: string, file: File | undefined) {
    if (!file) return;
    try {
      const inspected = await inspectComposerLocalFile(file);
      setPortBuffers((prev) => {
        const existing = prev[portName];
        if (!existing) return prev;
        return {
          ...prev,
          [portName]: {
            ...existing,
            bytes: inspected.bytes,
            file: inspected.file,
            isBinary: inspected.isBinary,
            tooLargeForEditor: inspected.tooLargeForEditor,
            text: inspected.text,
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

  function suggestedOutputFilename(): string {
    const outType = sinkStepIds.length === 1
      ? (steps.find((s) => s.stepId === sinkStepIds[0])?.tool.outputs[0]?.type.id ?? '')
      : '';
    const ext = sinkStepIds.length >= 2 || outType.includes('json') ? 'json' : 'out';
    return `${recipe.ref.id}-${recipe.ref.version}-output.${ext}`;
  }

  function startComposerRun(outputSink?: OutputWritableSink) {
    if (busy || presetLoading || inputError) return;
    setCopyState('idle');
    setPrettyOutput(false);
    setOpfsClearNotice(null);
    setStreamedFilename(outputSink?.filename ?? null);
    if (hasExplicitInputs) {
      const portMap: Record<string, StreamInputSource> = {};
      for (const binding of recipeInputs) {
        const buf = portBuffers[binding.name];
        portMap[binding.name] = buf?.file ?? buf?.bytes ?? new Uint8Array(0);
      }
      void runner.run(portMap, {
        outputSink,
        enableOpfsCheckpoints,
        resumeFromCheckpoints: enableOpfsCheckpoints,
      });
    } else {
      const primaryName = recipeInputs[0]?.name ?? 'input';
      const buf = portBuffers[primaryName];
      const source: StreamInputSource = buf?.file ?? buf?.bytes ?? new Uint8Array(0);
      void runner.run(source, {
        gzipDecompressArtifact: decompressGzip && canOptInGzip ? gzipArtifact : undefined,
        outputSink,
        enableOpfsCheckpoints,
        resumeFromCheckpoints: enableOpfsCheckpoints,
      });
    }
  }

  function handleRun() {
    startComposerRun();
  }

  async function handleStreamToDisk() {
    if (busy || presetLoading || inputError) return;
    const sink = await pickSaveFileSink(suggestedOutputFilename());
    if (!sink) return;
    startComposerRun(sink);
  }

  async function handleClearOpfsCheckpoints() {
    const removed = await clearBrowserOpfsCheckpoints();
    setOpfsClearNotice(
      removed > 0
        ? `Cleared ${removed} OPFS checkpoint ${removed === 1 ? 'file' : 'files'}.`
        : 'OPFS checkpoints cleared (0 files present).',
    );
  }

  const finalText = runner.state.finalPreview ?? '';
  const formattedJson = useMemo(() => {
    if (runner.state.phase !== 'completed' || runner.state.finalPreviewTruncated) return null;
    return tryFormatJson(finalText);
  }, [finalText, runner.state.phase, runner.state.finalPreviewTruncated]);
  const displayedOutput = prettyOutput && formattedJson !== null ? formattedJson : finalText;
  const hasFinalOutput = Boolean(
    runner.state.finalOutputBytes || runner.state.finalOutputBlob || runner.state.streamedToSink,
  );
  const finalOutputByteLength =
    runner.state.finalOutputByteLength
    ?? runner.state.finalOutputBytes?.byteLength
    ?? runner.state.finalOutputBlob?.size;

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
    const ext = formattedJson !== null ? 'json' : 'txt';
    const media = formattedJson !== null ? 'application/json' : 'text/plain;charset=utf-8';
    const filename = `${recipe.ref.id}-${recipe.ref.version}-output.${ext}`;
    if (runner.state.finalOutputBlob) {
      downloadBlob(filename, runner.state.finalOutputBlob);
      return;
    }
    if (runner.state.finalOutputBytes) {
      downloadBytes(filename, runner.state.finalOutputBytes, media);
    }
  }

  async function handleDownloadReceipt() {
    if (
      hasCustomWasm
      || runner.state.phase !== 'completed'
      || finalOutputByteLength === undefined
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
        bytes: finalOutputByteLength,
        sha256: runner.state.finalOutputSha256,
      },
    });
    downloadBytes(
      `${recipe.ref.id}-${recipe.ref.version}.receipt.json`,
      new TextEncoder().encode(receiptText),
      'application/json',
    );
  }

  async function handleDownloadCustomReport() {
    if (
      !hasCustomWasm
      || runner.state.phase !== 'completed'
      || finalOutputByteLength === undefined
      || !runner.state.finalOutputSha256
      || !runner.state.inputDigests
    ) {
      return;
    }
    const recipeSha256 = await sha256Hex(new TextEncoder().encode(canonicalJson(recipe)));
    const customArtifacts: CustomRunReportArtifact[] = customSteps
      .filter((s) => Boolean(s.customArtifact))
      .map((s) => ({
        stepId: s.id,
        toolId: s.toolRef.id,
        sha256: s.customArtifact!.sha256,
        abi: s.customArtifact!.abi,
        source: 'user-local',
      }));
    const reportText = buildCustomRunReport({
      recipe: {
        id: recipe.ref.id,
        version: recipe.ref.version,
        sha256: recipeSha256,
      },
      customArtifacts,
      inputs: runner.state.inputDigests,
      output: {
        bytes: finalOutputByteLength,
        sha256: runner.state.finalOutputSha256,
      },
    });
    downloadBytes(
      `${recipe.ref.id}-${recipe.ref.version}.byo-run-report.json`,
      new TextEncoder().encode(reportText),
      'application/json',
    );
  }

  return (
    <div className="space-y-4">
      {hasCustomWasm ? (
        <Alert variant="warning" data-testid="composer-byo-provenance-banner">
          <AlertTriangle />
          <AlertDescription className="text-xs">
            <strong className="font-medium text-foreground">
              Custom BYO-WASM run — user-supplied module(s) are unverified by the Moonwater catalog;
            </strong>{' '}
            catalog ADR-0008 CLI receipts are disabled for unverified steps. Download the browser BYO run report instead for SHA-256 digests of inputs, outputs, and local custom modules.
          </AlertDescription>
        </Alert>
      ) : null}

      <Card className="gap-4 py-5">
        <CardHeader className="px-5">
          <CardTitle className="text-sm">
            Run composed recipe locally in browser WASM (offline)
          </CardTitle>
          <CardDescription>
            Executes each step in deterministic topological order locally in your browser. Streaming-capable modules chunk large local files in bounded RAM without transmitting data.
          </CardDescription>
        </CardHeader>
        <CardContent className="space-y-4 px-5">
          <div className="space-y-3">
            {recipeInputs.map((binding) => {
              const buf = portBuffers[binding.name];
              const bufSize = buf?.file ? buf.file.size : (buf?.bytes.byteLength ?? 0);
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
                      {formatByteCount(bufSize)} ({bufSize} bytes)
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
                      Binary file loaded ({formatByteCount(bufSize)}
                      {buf.file ? ' — kept as a local file handle; preview disabled above 1 MiB' : ''}).
                    </div>
                  ) : buf?.tooLargeForEditor ? (
                    <div className="rounded-md border bg-muted/30 p-2.5 text-xs text-muted-foreground">
                      Selected {formatByteCount(bufSize)} ({bufSize} bytes) — kept as a local file handle (preview disabled above 1 MiB).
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

          {opfsSupported ? (
            <div className="flex flex-wrap items-center justify-between gap-2 rounded-lg border bg-muted/20 px-2.5 py-2 text-xs">
              <label htmlFor="composer-opfs-checkpoints-toggle" className="flex cursor-pointer items-center gap-2">
                <Checkbox
                  id="composer-opfs-checkpoints-toggle"
                  data-testid="recipe-opfs-checkpoints-toggle"
                  checked={enableOpfsCheckpoints}
                  disabled={busy}
                  onCheckedChange={(checked) => {
                    setEnableOpfsCheckpoints(checked === true);
                    setOpfsClearNotice(null);
                  }}
                />
                <span>
                  <span className="font-medium text-foreground">OPFS StageCut Checkpoints (Crash-Resumable)</span>
                </span>
              </label>
              <div className="flex flex-wrap items-center gap-2">
                {opfsClearNotice ? (
                  <span className="text-[11px] text-muted-foreground">{opfsClearNotice}</span>
                ) : null}
                <Button
                  type="button"
                  variant="ghost"
                  size="sm"
                  className="h-7 px-2 text-[11px]"
                  data-testid="recipe-clear-opfs-checkpoints"
                  disabled={busy}
                  onClick={() => void handleClearOpfsCheckpoints()}
                >
                  <Trash2 className="size-3" /> Clear OPFS checkpoints
                </Button>
              </div>
            </div>
          ) : null}

          <div className="flex flex-wrap items-center gap-2">
            <Button
              type="button"
              disabled={busy || presetLoading || Boolean(inputError)}
              onClick={handleRun}
            >
              <Play /> Run composed recipe
            </Button>
            {diskSinkSupported ? (
              <Button
                type="button"
                variant="outline"
                data-testid="recipe-stream-to-disk"
                disabled={busy || presetLoading || Boolean(inputError)}
                onClick={() => void handleStreamToDisk()}
              >
                <Download /> Stream output to disk
              </Button>
            ) : null}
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
          {runner.state.streaming ? (
            <div
              data-testid="recipe-streaming-status"
              className="space-y-1.5 rounded-lg border bg-muted/30 px-3 py-2 text-xs text-muted-foreground"
            >
              <div className="flex flex-wrap items-center justify-between gap-2">
                <div className="flex flex-wrap items-center gap-2">
                  <Badge variant="secondary" className="font-mono text-[0.7rem]">
                    {formatStreamingBadge(runner.state.streaming.chunkBytes)}
                  </Badge>
                  <span className="text-foreground">
                    step <Mono>{runner.state.streaming.stepId}</Mono> · port <Mono>{runner.state.streaming.port}</Mono> ·{' '}
                    <Mono>{formatByteCount(runner.state.streaming.bytesProcessed)}</Mono>
                    {' / '}
                    <Mono>{formatByteCount(runner.state.streaming.totalBytes)}</Mono>
                    {runner.state.streaming.totalBytes > 0
                      ? ` (${Math.min(100, Math.round((runner.state.streaming.bytesProcessed / runner.state.streaming.totalBytes) * 100))}%)`
                      : ''}
                  </span>
                </div>
                {runner.state.streamingStepIds.length > 0 ? (
                  <span className="font-mono text-[0.7rem]">
                    {runner.state.streamingStepIds.length}{' '}
                    {runner.state.streamingStepIds.length === 1 ? 'step' : 'steps'} streamed
                  </span>
                ) : null}
              </div>
              {runner.state.streaming.active && runner.state.streaming.totalBytes > 0 ? (
                <div
                  role="progressbar"
                  aria-label={`Streaming progress for step ${runner.state.streaming.stepId} port ${runner.state.streaming.port}`}
                  aria-valuemin={0}
                  aria-valuemax={runner.state.streaming.totalBytes}
                  aria-valuenow={runner.state.streaming.bytesProcessed}
                  className="h-1.5 w-full overflow-hidden rounded-full bg-muted"
                >
                  <div
                    className="h-full bg-foreground transition-[width] duration-150"
                    style={{
                      width: `${Math.min(100, Math.round((runner.state.streaming.bytesProcessed / runner.state.streaming.totalBytes) * 100))}%`,
                    }}
                  />
                </div>
              ) : null}
              <p className="text-[0.7rem] text-muted-foreground">{runner.state.streaming.note}</p>
            </div>
          ) : null}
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
      {runner.state.phase === 'completed' && hasFinalOutput && finalOutputByteLength !== undefined ? (
        <Card className="gap-3 py-5">
          <CardHeader className="px-5">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <div>
                <CardTitle className="text-sm">Composed recipe output</CardTitle>
                <CardDescription className="text-xs">
                  {sinkStepIds.length >= 2
                    ? `Fan-out JSON bundle from ${sinkStepIds.join(', ')}`
                    : `Terminal sink: ${sinkStepIds[0] ?? steps[steps.length - 1]?.stepId}`}{' '}
                  · {formatByteCount(finalOutputByteLength)}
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
                <Button
                  type="button"
                  variant="outline"
                  size="sm"
                  disabled={!runner.state.finalOutputBytes}
                  onClick={() => void handleCopyOutput()}
                >
                  {copyState === 'copied' ? <Check /> : <Copy />}
                  {copyState === 'copied' ? 'Copied' : 'Copy output'}
                </Button>
                <Button
                  type="button"
                  variant="outline"
                  size="sm"
                  disabled={Boolean(runner.state.streamedToSink)}
                  onClick={handleDownloadOutput}
                >
                  <Download /> Output
                </Button>
                {runner.state.inputDigests && runner.state.finalOutputSha256 ? (
                  hasCustomWasm ? (
                    <>
                      <Button
                        type="button"
                        variant="outline"
                        size="sm"
                        disabled
                        title="Catalog ADR-0008 CLI receipts are disabled for runs containing unverified user-supplied WASM steps."
                      >
                        <ShieldCheck /> Download receipt (.json)
                      </Button>
                      <Button
                        type="button"
                        variant="outline"
                        size="sm"
                        data-testid="composer-download-byo-report"
                        onClick={() => void handleDownloadCustomReport()}
                      >
                        <Download /> Download custom run report (.json)
                      </Button>
                    </>
                  ) : (
                    <Button
                      type="button"
                      variant="outline"
                      size="sm"
                      onClick={() => void handleDownloadReceipt()}
                    >
                      <ShieldCheck /> Download receipt (.json)
                    </Button>
                  )
                ) : null}
              </div>
            </div>
          </CardHeader>
          <CardContent className="space-y-3 px-5">
            {runner.state.streamedToSink ? (
              <div
                data-testid="recipe-streamed-to-disk-notice"
                className="flex flex-wrap items-center gap-2 rounded-lg border bg-muted/30 px-3 py-2 text-xs text-muted-foreground"
              >
                <StatusBadge kind="pass">Disk sink</StatusBadge>
                <span>
                  Streamed directly to{' '}
                  <Mono className="text-foreground">{streamedFilename ?? 'selected file'}</Mono> without buffering the full terminal output in JS heap RAM.
                </span>
              </div>
            ) : null}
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
              {hasCustomWasm ? (
                <p>
                  Browser-observed output from local mixed BYO-WASM execution (<Mono>provenance: browser-byo-wasm</Mono>,{' '}
                  <Mono>unverifiedByCatalog: true</Mono>). User-supplied modules are unverified by the Moonwater catalog and do not emit sealed ADR-0008 CLI receipts.
                </p>
              ) : (
                <p>
                  Browser-observed output from local WebAssembly execution (<Mono>composition: compatible</Mono>,{' '}
                  <Mono>scientificValidation: not-provided</Mono>). Structural contract checks do not replace whole-workflow scientific validation.
                </p>
              )}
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
    resumedFromCheckpoint?: boolean;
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
        <div className="flex items-center gap-1.5">
          {trace.resumedFromCheckpoint ? (
            <Badge variant="secondary" className="font-mono text-[10px]">Resumed (OPFS)</Badge>
          ) : null}
          <StatusBadge kind={stepBadgeKind(trace.status)}>{trace.status}</StatusBadge>
        </div>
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
