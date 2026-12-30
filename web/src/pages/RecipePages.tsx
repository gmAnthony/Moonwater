import { useEffect, useMemo, useRef, useState } from 'react';
import { Link, useParams, useSearchParams } from 'react-router';
import {
  AlertTriangle,
  ArrowDown,
  ArrowUp,
  ArrowUpDown,
  Check,
  ChevronDown,
  ChevronRight,
  Copy,
  Download,
  FolderOpen,
  Info,
  Play,
  RotateCcw,
  ShieldCheck,
  Square,
  Trash2,
  Workflow,
  X,
} from 'lucide-react';
import { fetchCatalogAsset } from '../catalog/assets.ts';
import { useCatalog } from '../catalog/catalog-context.ts';
import { canonicalJson, sha256Hex } from '../catalog/hash.ts';
import { findTool, refKey } from '../catalog/model.ts';
import type { Catalog, Recipe } from '../catalog/types.ts';
import { CliCommandSnippet } from '../components/CliCommandSnippet.tsx';
import { buildRecipeCliCommand } from '../components/cli-command-model.ts';
import { QcSummaryCard } from '../components/QcSummaryCard.tsx';
import { extractQcSummary, tryParseJsonObject, tryParseStructuredOutput } from '../components/qc-summary-model.ts';
import { downloadBlob, downloadBytes, downloadJson } from '../components/download.ts';
import {
  CodeBlock,
  DefinitionList,
  Field,
  Hash,
  Highlight,
  Mono,
  PageHeader,
  SectionHeading,
  StatusBadge,
  type BadgeKind,
} from '../components/design.tsx';
import { maturityKind } from '../components/status.ts';
import { Alert, AlertDescription } from '../components/ui/alert.tsx';
import { Badge } from '../components/ui/badge.tsx';
import { Button } from '../components/ui/button.tsx';
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from '../components/ui/card.tsx';
import { Checkbox } from '../components/ui/checkbox.tsx';
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from '../components/ui/collapsible.tsx';
import { Empty, EmptyDescription, EmptyMedia, EmptyTitle } from '../components/ui/empty.tsx';
import { NativeSelect } from '../components/ui/native-select.tsx';
import { configuredBuildService } from '../future/boundaries.ts';
import type { StreamInputSource } from '../workbench/adapter.ts';
import { hasSaveFilePickerSupport, pickSaveFileSink } from '../workbench/diskSink.ts';
import { formatStreamingBadge } from '../workbench/environment.ts';
import {
  GZIP_DECOMPRESS_TOOL_ID,
  findGzipDecompressArtifact,
  formatGzipDecompressionNotice,
  hasGzipExtension,
  hasGzipMagic,
  isBinaryUpload,
} from '../workbench/gzipBoundary.ts';
import {
  clearBrowserOpfsCheckpoints,
  hasBrowserOpfsSupport,
} from '../workbench/opfsStageStore.ts';
import { sitePolicy } from '../workbench/policy.ts';
import { buildRecipeReceipt, type StreamDigest } from '../workbench/receipt.ts';
import {
  formatByteCount,
  formatDurationMs,
  recipeInputPresets,
  recipeInputPresetsForPort,
  resolveRecipePipeline,
  tryFormatJson,
  type BrowserNamedRecipeOutput,
  type RecipeInitialInputValue,
  type RecipeInputPreset,
  type RecipeStepTrace,
  type ResolvedRecipeInput,
  type ResolvedRecipeOutput,
  type ResolvedRecipeStep,
  type StepStatus,
} from '../workbench/recipeRunner.ts';
import { graphFromRecipe } from '../composer/model.ts';
import { planComposerDataFlow } from '../composer/dataFlowPlan.ts';
import { useRecipeRunner } from '../workbench/useRecipeRunner.ts';
import type { OutputWritableSink } from '../workbench/useWorkbench.ts';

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
        description="Curated chains of Moonwater tools. Ones marked browser runnable run in this tab on small inputs. Compatible types are not scientific validation."
      >
        <div className="pt-2">
          <Button asChild size="sm">
            <Link to="/recipes/composer">
              <Workflow /> Open Visual Composer
            </Link>
          </Button>
        </div>
      </PageHeader>
      {recipes.length === 0 ? (
        <Empty>
          <EmptyMedia><Workflow /></EmptyMedia>
          <EmptyTitle>No recipes yet</EmptyTitle>
          <EmptyDescription>This snapshot has no recipes.</EmptyDescription>
        </Empty>
      ) : (
        <ul className="mw-rule divide-y">
          {recipes.map((recipe) => {
            const plan = resolveRecipePipeline(state.catalog, recipe);
            const inputPorts = recipe.inputs ? new Set(recipe.inputs.map((b) => b.name)).size : 0;
            return (
              <li key={refKey(recipe.ref)}>
                <Link
                  to={`/recipes/${recipe.ref.id}/versions/${recipe.ref.version}`}
                  className="group grid gap-x-8 gap-y-1.5 py-4 outline-none focus-visible:ring-[3px] focus-visible:ring-ring/50 md:grid-cols-[minmax(0,1fr)_15rem]"
                >
                  <div className="min-w-0 space-y-1">
                    <p className="font-medium text-balance group-hover:underline group-hover:underline-offset-4">
                      <Highlight text={recipe.name} query={query} />
                    </p>
                    <p className="line-clamp-2 max-w-3xl text-sm text-muted-foreground" title={recipe.summary}>{recipe.summary}</p>
                  </div>
                  <div className="flex flex-wrap content-start items-center gap-x-2 gap-y-1 font-mono text-xs text-muted-foreground md:justify-end">
                    <span>{recipe.ref.version}</span>
                    <span>· {recipe.steps.length} {recipe.steps.length === 1 ? 'step' : 'steps'}</span>
                    {inputPorts > 1 ? <span>· {inputPorts} input ports</span> : null}
                    {recipe.outputs && recipe.outputs.length > 0 ? (
                      <span>· {recipe.outputs.length} named {recipe.outputs.length === 1 ? 'output' : 'outputs'}</span>
                    ) : null}
                    {plan.ok ? <Badge variant="secondary" className="font-sans">Browser runnable</Badge> : null}
                  </div>
                </Link>
              </li>
            );
          })}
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
  return (
    <RecipeDetailPage
      key={refKey(recipe.ref)}
      catalog={state.catalog}
      recipe={recipe}
      pinned={Boolean(params.version)}
    />
  );
}

type InputSource =
  | { kind: 'preset'; label: string; exampleId: string }
  | { kind: 'file'; filename: string }
  | { kind: 'custom' };

type VariadicFileItem = {
  filename: string;
  size: number;
  source: StreamInputSource;
};

type PortInputState = {
  bytes: Uint8Array;
  file: File | null;
  variadicFiles: VariadicFileItem[];
  text: string;
  isBinary: boolean;
  tooLargeForEditor: boolean;
  source: InputSource;
  selectedPresetId: string;
  presetReloadSeq: number;
  loadedPresetKey: string | null;
  error: string | null;
};

function compareUtf8Filenames(left: string, right: string): number {
  return left < right ? -1 : left > right ? 1 : 0;
}

function suggestedNamedOutputFilename(
  recipeId: string,
  binding: ResolvedRecipeOutput,
  steps: readonly ResolvedRecipeStep[],
): string {
  const stem = recipeId.replace(/^moonwater\./, '');
  const semantic = binding.port.semanticContractRef;
  if (semantic === 'semantic.alignments.binary-bam') {
    return `${stem}-${binding.name}.bam`;
  }
  if (semantic === 'semantic.alignments.binary-bam-index') {
    const step = steps.find((s) => s.stepId === binding.fromStep);
    const fmt = typeof step?.config.indexFormat === 'string' ? step.config.indexFormat : 'bai';
    const ext = fmt === 'csi' ? 'bam.csi' : 'bam.bai';
    return `${stem}.${ext}`;
  }
  if (binding.port.type.id.includes('json')) {
    return `${stem}-${binding.name}.json`;
  }
  return `${stem}-${binding.name}.out`;
}

async function inspectLocalFileForRecipe(file: File): Promise<{
  bytes: Uint8Array;
  file: File | null;
  text: string;
  isBinary: boolean;
  isGzipMagic: boolean;
  tooLargeForEditor: boolean;
}> {
  const headLen = Math.min(file.size, 4);
  const headBytes = headLen > 0
    ? new Uint8Array(await file.slice(0, headLen).arrayBuffer())
    : new Uint8Array(0);
  const gzipMagic = hasGzipMagic(headBytes);
  const headBinary = isBinaryUpload(file.name, headBytes) || /\.bam$/i.test(file.name);

  // Never eagerly materialize files larger than the 1 MiB inline editor budget (or binary files).
  if (headBinary || file.size > sitePolicy.previewBudgetBytes) {
    return {
      bytes: new Uint8Array(0),
      file,
      text: '',
      isBinary: headBinary,
      isGzipMagic: gzipMagic,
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
      isGzipMagic: gzipMagic || hasGzipMagic(bytes),
      tooLargeForEditor: false,
    };
  }
  return {
    bytes,
    file: null,
    text: new TextDecoder().decode(bytes),
    isBinary: false,
    isGzipMagic: false,
    tooLargeForEditor: false,
  };
}

function RecipeDetailPage({
  catalog,
  recipe,
  pinned,
}: {
  catalog: Catalog;
  recipe: Recipe;
  pinned: boolean;
}) {
  const plan = useMemo(() => resolveRecipePipeline(catalog, recipe), [catalog, recipe]);
  const flowGraph = useMemo(() => graphFromRecipe(catalog, recipe), [catalog, recipe]);
  const flowPlan = useMemo(() => planComposerDataFlow(catalog, flowGraph), [catalog, flowGraph]);
  const resolvedSteps = useMemo(() => (plan.ok ? plan.steps : []), [plan]);
  const isMultiPort = Boolean(plan.ok && plan.hasExplicitInputs);
  const hasExplicitOutputs = Boolean(plan.ok && plan.hasExplicitOutputs);
  const recipeInputs = useMemo<ResolvedRecipeInput[]>(
    () => (plan.ok ? plan.recipeInputs : []),
    [plan],
  );
  const recipeOutputs = useMemo<ResolvedRecipeOutput[]>(
    () => (plan.ok && plan.recipeOutputs ? plan.recipeOutputs : []),
    [plan],
  );
  const presets = useMemo(
    () => (plan.ok && !plan.hasExplicitInputs ? recipeInputPresets(catalog, plan.steps) : []),
    [catalog, plan],
  );
  const presetsByPort = useMemo(() => {
    const map = new Map<string, RecipeInputPreset[]>();
    if (!plan.ok || !plan.hasExplicitInputs) return map;
    const stepById = new Map(plan.steps.map((s) => [s.stepId, s]));
    for (const binding of plan.recipeInputs) {
      map.set(binding.name, recipeInputPresetsForPort(catalog, stepById.get(binding.toStep), binding.toPort));
    }
    return map;
  }, [catalog, plan]);

  const gzipArtifact = useMemo(() => findGzipDecompressArtifact(catalog), [catalog]);
  const canOptInGzip = Boolean(
    plan.ok
    && !plan.hasExplicitInputs
    && gzipArtifact
    && resolvedSteps[0]?.tool.ref.id !== GZIP_DECOMPRESS_TOOL_ID,
  );
  const runner = useRecipeRunner(resolvedSteps, recipe.ref);

  // Single-input state (100% backwards compatible for legacy single-input recipes).
  const [selectedPresetId, setSelectedPresetId] = useState<string>(() => presets[0]?.exampleId ?? '');
  const [presetReloadSeq, setPresetReloadSeq] = useState(0);
  const [loadedPresetKey, setLoadedPresetKey] = useState<string | null>(null);
  const [inputBytes, setInputBytes] = useState<Uint8Array>(() => new Uint8Array(0));
  const [inputFile, setInputFile] = useState<File | null>(null);
  const [inputText, setInputText] = useState('');
  const [inputIsBinary, setInputIsBinary] = useState(false);
  const [inputIsGzipMagic, setInputIsGzipMagic] = useState(false);
  const [inputTooLargeForEditor, setInputTooLargeForEditor] = useState(false);
  const [decompressGzip, setDecompressGzip] = useState(false);
  const [inputSource, setInputSource] = useState<InputSource>(() =>
    presets[0]
      ? { kind: 'preset', label: presets[0].asset.path.split('/').pop() ?? presets[0].label, exampleId: presets[0].exampleId }
      : { kind: 'custom' },
  );
  const [inputError, setInputError] = useState<string | null>(null);
  const fileInputRef = useRef<HTMLInputElement | null>(null);

  // Multi-port input state keyed by external recipe input name (ADR-0011 / ADR-0026).
  const [portStates, setPortStates] = useState<Record<string, PortInputState>>(() => {
    const init: Record<string, PortInputState> = {};
    for (const binding of recipeInputs) {
      if (binding.implicit) continue;
      const portPresets = presetsByPort.get(binding.name) ?? [];
      const first = portPresets[0];
      init[binding.name] = {
        bytes: new Uint8Array(0),
        file: null,
        variadicFiles: [],
        text: '',
        isBinary: binding.port.variadic === true,
        tooLargeForEditor: false,
        source: first
          ? { kind: 'preset', label: first.asset.path.split('/').pop() ?? first.label, exampleId: first.exampleId }
          : { kind: 'custom' },
        selectedPresetId: first?.exampleId ?? '',
        presetReloadSeq: 0,
        loadedPresetKey: null,
        error: null,
      };
    }
    return init;
  });
  const portFileInputRefs = useRef<Record<string, HTMLInputElement | null>>({});

  const [prettyOutput, setPrettyOutput] = useState(false);
  const [copyState, setCopyState] = useState<'idle' | 'copied' | 'failed'>('idle');
  const [enableOpfsCheckpoints, setEnableOpfsCheckpoints] = useState(false);
  const [opfsClearNotice, setOpfsClearNotice] = useState<string | null>(null);
  const [streamedFilename, setStreamedFilename] = useState<string | null>(null);
  const [streamedPortFilenames, setStreamedPortFilenames] = useState<Record<string, string>>({});
  const opfsSupported = hasBrowserOpfsSupport();
  const diskSinkSupported = hasSaveFilePickerSupport();

  const selectedPreset = useMemo<RecipeInputPreset | undefined>(
    () => presets.find((item) => item.exampleId === selectedPresetId),
    [presets, selectedPresetId],
  );
  const activePresetKey = plan.ok && !isMultiPort && selectedPreset ? `${selectedPreset.exampleId}:${presetReloadSeq}` : null;
  const singlePresetLoading = activePresetKey !== null && loadedPresetKey !== activePresetKey;

  useEffect(() => {
    if (!activePresetKey || !selectedPreset) return;
    const controller = new AbortController();
    void fetchCatalogAsset(selectedPreset.asset, controller.signal)
      .then((bytes) => {
        if (controller.signal.aborted) return;
        const label = selectedPreset.asset.path.split('/').pop() ?? selectedPreset.label;
        const binary = isBinaryUpload(label, bytes);
        const tooLarge = !binary && bytes.byteLength > sitePolicy.previewBudgetBytes;
        setInputBytes(bytes);
        setInputFile(null);
        setInputIsBinary(binary);
        setInputIsGzipMagic(hasGzipMagic(bytes));
        setInputTooLargeForEditor(tooLarge);
        setInputText(binary || tooLarge ? '' : new TextDecoder().decode(bytes));
        setInputSource({
          kind: 'preset',
          label,
          exampleId: selectedPreset.exampleId,
        });
        setInputError(null);
        setLoadedPresetKey(activePresetKey);
      })
      .catch((error: unknown) => {
        if (controller.signal.aborted) return;
        const message = error instanceof Error ? error.message : 'Failed to load catalog preset fixture.';
        setInputError(message);
        setLoadedPresetKey(activePresetKey);
      });
    return () => controller.abort();
  }, [activePresetKey, selectedPreset]);

  // Load selected presets for multi-port recipe inputs.
  const multiPortLoadRequests = useMemo(() => {
    if (!isMultiPort) return [];
    const reqs: { portName: string; preset: RecipeInputPreset; key: string; isVariadic: boolean }[] = [];
    for (const binding of recipeInputs) {
      const ps = portStates[binding.name];
      if (!ps || !ps.selectedPresetId) continue;
      const preset = (presetsByPort.get(binding.name) ?? []).find((p) => p.exampleId === ps.selectedPresetId);
      if (!preset) continue;
      const key = `${preset.exampleId}:${ps.presetReloadSeq}`;
      if (ps.loadedPresetKey !== key) {
        reqs.push({
          portName: binding.name,
          preset,
          key,
          isVariadic: binding.port.variadic === true,
        });
      }
    }
    return reqs;
  }, [isMultiPort, portStates, presetsByPort, recipeInputs]);

  const multiPresetLoading = multiPortLoadRequests.length > 0;
  const presetLoading = isMultiPort ? multiPresetLoading : singlePresetLoading;

  useEffect(() => {
    if (multiPortLoadRequests.length === 0) return;
    const controller = new AbortController();
    for (const req of multiPortLoadRequests) {
      if (req.isVariadic || (req.preset.assets && req.preset.assets.length > 0)) {
        const assetList = req.preset.assets && req.preset.assets.length > 0
          ? req.preset.assets
          : [req.preset.asset];
        void Promise.all(
          assetList.map(async (asset) => {
            const bytes = await fetchCatalogAsset(asset, controller.signal);
            const filename = asset.path.split('/').pop() ?? req.preset.label;
            return { filename, size: bytes.byteLength, source: bytes } satisfies VariadicFileItem;
          }),
        )
          .then((items) => {
            if (controller.signal.aborted) return;
            const label = items.map((item) => item.filename).join(', ');
            setPortStates((prev) => {
              const existing = prev[req.portName];
              if (!existing) return prev;
              return {
                ...prev,
                [req.portName]: {
                  ...existing,
                  bytes: new Uint8Array(0),
                  file: null,
                  variadicFiles: items,
                  isBinary: true,
                  tooLargeForEditor: false,
                  text: '',
                  source: { kind: 'preset', label, exampleId: req.preset.exampleId },
                  error: null,
                  loadedPresetKey: req.key,
                },
              };
            });
          })
          .catch((error: unknown) => {
            if (controller.signal.aborted) return;
            const message = error instanceof Error ? error.message : 'Failed to load catalog preset fixture.';
            setPortStates((prev) => {
              const existing = prev[req.portName];
              if (!existing) return prev;
              return {
                ...prev,
                [req.portName]: {
                  ...existing,
                  error: message,
                  loadedPresetKey: req.key,
                },
              };
            });
          });
        continue;
      }

      void fetchCatalogAsset(req.preset.asset, controller.signal)
        .then((bytes) => {
          if (controller.signal.aborted) return;
          const label = req.preset.asset.path.split('/').pop() ?? req.preset.label;
          const binary = isBinaryUpload(label, bytes);
          const tooLarge = !binary && bytes.byteLength > sitePolicy.previewBudgetBytes;
          setPortStates((prev) => {
            const existing = prev[req.portName];
            if (!existing) return prev;
            return {
              ...prev,
              [req.portName]: {
                ...existing,
                bytes,
                file: null,
                variadicFiles: [],
                isBinary: binary,
                tooLargeForEditor: tooLarge,
                text: binary || tooLarge ? '' : new TextDecoder().decode(bytes),
                source: { kind: 'preset', label, exampleId: req.preset.exampleId },
                error: null,
                loadedPresetKey: req.key,
              },
            };
          });
        })
        .catch((error: unknown) => {
          if (controller.signal.aborted) return;
          const message = error instanceof Error ? error.message : 'Failed to load catalog preset fixture.';
          setPortStates((prev) => {
            const existing = prev[req.portName];
            if (!existing) return prev;
            return {
              ...prev,
              [req.portName]: {
                ...existing,
                error: message,
                loadedPresetKey: req.key,
              },
            };
          });
        });
    }
    return () => controller.abort();
  }, [multiPortLoadRequests]);

  const buildService = configuredBuildService();
  const isFixture = recipe.ref.id.startsWith('dev.') || recipe.ref.id.startsWith('fixture.');
  const busy = runner.state.phase === 'preparing' || runner.state.phase === 'running';
  const inputSize = inputFile ? inputFile.size : inputBytes.byteLength;

  const multiInputError = useMemo(() => {
    if (!isMultiPort) return null;
    for (const binding of recipeInputs) {
      const ps = portStates[binding.name];
      if (ps?.error) return `Port "${binding.name}": ${ps.error}`;
      if (binding.port.variadic === true && !presetLoading && (ps?.variadicFiles.length ?? 0) < (binding.port.minItems ?? 1)) {
        return `Port "${binding.name}": select at least ${binding.port.minItems ?? 1} input file(s).`;
      }
    }
    return null;
  }, [isMultiPort, portStates, presetLoading, recipeInputs]);

  const effectiveInputError = isMultiPort ? multiInputError : inputError;

  const finalText = runner.state.finalPreview ?? '';
  const formattedFinalJson = useMemo(() => {
    if (runner.state.phase !== 'completed' || runner.state.finalPreviewTruncated) return null;
    return tryFormatJson(finalText);
  }, [finalText, runner.state.phase, runner.state.finalPreviewTruncated]);

  const displayedFinalOutput = prettyOutput && formattedFinalJson !== null ? formattedFinalJson : finalText;
  const finalIsJson = formattedFinalJson !== null;
  const namedOutputsMap = runner.state.namedOutputs;
  const hasNamedOutputsResult = Boolean(namedOutputsMap && Object.keys(namedOutputsMap).length > 0);
  const hasFinalOutput = Boolean(
    hasNamedOutputsResult
    || runner.state.finalOutputBytes
    || runner.state.finalOutputBlob
    || runner.state.streamedToSink,
  );
  const finalOutputByteLength =
    runner.state.finalOutputByteLength
    ?? runner.state.finalOutputBytes?.byteLength
    ?? runner.state.finalOutputBlob?.size;

  const recipeInputFilenames = useMemo<Record<string, string>>(() => {
    if (isMultiPort) {
      const map: Record<string, string> = {};
      for (const binding of recipeInputs) {
        const ps = portStates[binding.name];
        if (binding.port.variadic === true && ps && ps.variadicFiles.length > 0) {
          map[binding.name] = ps.variadicFiles.map((f) => f.filename).join(', ');
        } else {
          map[binding.name] = ps?.source.kind === 'file'
            ? ps.source.filename
            : ps?.source.kind === 'preset'
              ? ps.source.label
              : `${binding.name}.txt`;
        }
      }
      return map;
    }
    const singlePort = resolvedSteps[0]?.tool.inputs[0]?.name ?? 'input';
    const singleFile = inputSource.kind === 'file'
      ? inputSource.filename
      : inputSource.kind === 'preset'
        ? inputSource.label
        : 'input.txt';
    return { [singlePort]: singleFile };
  }, [inputSource, isMultiPort, portStates, recipeInputs, resolvedSteps]);

  const recipeCliCommand = useMemo(() => {
    const ext = finalIsJson ? 'json' : 'out';
    const outputPorts = hasExplicitOutputs && recipeOutputs.length > 0
      ? Object.fromEntries(
          recipeOutputs.map((binding) => [
            binding.name,
            streamedPortFilenames[binding.name] ?? suggestedNamedOutputFilename(recipe.ref.id, binding, resolvedSteps),
          ]),
        )
      : undefined;

    if (isMultiPort) {
      const cliInputPorts: Record<string, string | readonly string[]> = {};
      for (const binding of recipeInputs) {
        const ps = portStates[binding.name];
        if (binding.port.variadic === true) {
          cliInputPorts[binding.name] =
            ps && ps.variadicFiles.length > 0
              ? ps.variadicFiles.map((f) => f.filename)
              : [`${binding.name}_1.bam`, `${binding.name}_2.bam`];
        } else {
          cliInputPorts[binding.name] = recipeInputFilenames[binding.name] ?? `${binding.name}.txt`;
        }
      }
      return buildRecipeCliCommand({
        recipeId: recipe.ref.id,
        recipeFilename: `${recipe.ref.id}.json`,
        inputPorts: cliInputPorts,
        outputFilename: `${recipe.ref.id}.${ext}`,
        ...(outputPorts ? { outputPorts } : {}),
        receiptFilename: 'receipt.json',
      });
    }
    const singleFilename = Object.values(recipeInputFilenames)[0] ?? 'input.txt';
    return buildRecipeCliCommand({
      recipeId: recipe.ref.id,
      recipeFilename: `${recipe.ref.id}.json`,
      inputFilename: singleFilename,
      decompressGzip: Boolean(canOptInGzip && decompressGzip),
      outputFilename: `${recipe.ref.id}.${ext}`,
      ...(outputPorts ? { outputPorts } : {}),
      receiptFilename: 'receipt.json',
    });
  }, [
    canOptInGzip,
    decompressGzip,
    finalIsJson,
    hasExplicitOutputs,
    isMultiPort,
    portStates,
    recipe.ref.id,
    recipeInputFilenames,
    recipeInputs,
    recipeOutputs,
    resolvedSteps,
    streamedPortFilenames,
  ]);

  const recipeQcSummary = useMemo(() => {
    if (
      !plan.ok
      || runner.state.phase !== 'completed'
      || runner.state.finalPreviewTruncated
      || !runner.state.finalOutputSha256
    ) {
      return null;
    }
    const stepById = new Map(resolvedSteps.map((s) => [s.stepId, s]));
    if (plan.sinkStepIds.length >= 2) {
      const parsed = tryParseJsonObject(finalText);
      if (!parsed) return null;
      const recipeSinkTools: Record<string, { id: string; version: string }> = {};
      for (const sinkId of plan.sinkStepIds) {
        const sinkStep = stepById.get(sinkId);
        if (sinkStep) {
          recipeSinkTools[sinkId] = { id: sinkStep.tool.ref.id, version: sinkStep.tool.ref.version };
        }
      }
      return extractQcSummary({
        recipeId: recipe.ref.id,
        recipeVersion: recipe.ref.version,
        recipeSinkTools,
        outputJson: parsed,
        inputFilenames: recipeInputFilenames,
        outputSha256: runner.state.finalOutputSha256,
      });
    }
    const singleSink = stepById.get(plan.sinkStepIds[0] ?? '') ?? resolvedSteps[resolvedSteps.length - 1];
    if (!singleSink) return null;
    const parsedSingle = tryParseStructuredOutput(singleSink.tool.ref.id, finalText);
    if (!parsedSingle) return null;
    return extractQcSummary({
      recipeId: recipe.ref.id,
      recipeVersion: recipe.ref.version,
      toolId: singleSink.tool.ref.id,
      toolVersion: singleSink.tool.ref.version,
      outputJson: parsedSingle,
      inputFilenames: recipeInputFilenames,
      outputSha256: runner.state.finalOutputSha256,
    });
  }, [finalText, plan, recipe.ref.id, recipe.ref.version, recipeInputFilenames, resolvedSteps, runner.state.finalOutputSha256, runner.state.finalPreviewTruncated, runner.state.phase]);

  function handlePresetChange(exampleId: string) {
    setSelectedPresetId(exampleId);
    setPresetReloadSeq((count) => count + 1);
    setInputFile(null);
    setInputIsBinary(false);
    setInputIsGzipMagic(false);
    setDecompressGzip(false);
    setCopyState('idle');
    runner.reset();
  }

  function handleResetPreset() {
    if (!selectedPreset && presets[0]) {
      setSelectedPresetId(presets[0].exampleId);
    }
    setPresetReloadSeq((count) => count + 1);
    setInputFile(null);
    setInputIsBinary(false);
    setInputIsGzipMagic(false);
    setDecompressGzip(false);
    setCopyState('idle');
    runner.reset();
  }

  function handleTextChange(nextText: string) {
    setInputText(nextText);
    setInputFile(null);
    setInputIsBinary(false);
    setInputIsGzipMagic(false);
    setInputTooLargeForEditor(false);
    const encoded = new TextEncoder().encode(nextText);
    setInputBytes(encoded);
    setInputSource({ kind: 'custom' });
    setInputError(null);
  }

  async function handleFileUpload(file: File | undefined) {
    if (!file) return;
    try {
      const inspected = await inspectLocalFileForRecipe(file);
      setInputBytes(inspected.bytes);
      setInputFile(inspected.file);
      setInputIsBinary(inspected.isBinary);
      setInputIsGzipMagic(inspected.isGzipMagic);
      setInputTooLargeForEditor(inspected.tooLargeForEditor);
      setInputText(inspected.text);
      setInputSource({ kind: 'file', filename: file.name });
      setInputError(null);
      setCopyState('idle');
      runner.reset();
    } catch {
      setInputError(`Could not read local file "${file.name}".`);
    }
  }

  function handlePortPresetChange(portName: string, exampleId: string) {
    setPortStates((prev) => {
      const current = prev[portName];
      if (!current) return prev;
      return {
        ...prev,
        [portName]: {
          ...current,
          file: null,
          selectedPresetId: exampleId,
          presetReloadSeq: current.presetReloadSeq + 1,
          isBinary: false,
          error: null,
        },
      };
    });
    setCopyState('idle');
    runner.reset();
  }

  function handlePortTextChange(portName: string, nextText: string) {
    const encoded = new TextEncoder().encode(nextText);
    setPortStates((prev) => {
      const current = prev[portName];
      if (!current) return prev;
      return {
        ...prev,
        [portName]: {
          ...current,
          bytes: encoded,
          file: null,
          text: nextText,
          isBinary: false,
          tooLargeForEditor: false,
          source: { kind: 'custom' },
          error: null,
        },
      };
    });
  }

  async function handlePortFileUpload(portName: string, file: File | undefined) {
    if (!file) return;
    try {
      const inspected = await inspectLocalFileForRecipe(file);
      setPortStates((prev) => {
        const current = prev[portName];
        if (!current) return prev;
        return {
          ...prev,
          [portName]: {
            ...current,
            bytes: inspected.bytes,
            file: inspected.file,
            isBinary: inspected.isBinary,
            tooLargeForEditor: inspected.tooLargeForEditor,
            text: inspected.text,
            source: { kind: 'file', filename: file.name },
            error: null,
          },
        };
      });
      setCopyState('idle');
      runner.reset();
    } catch {
      setPortStates((prev) => {
        const current = prev[portName];
        if (!current) return prev;
        return {
          ...prev,
          [portName]: {
            ...current,
            error: `Could not read local file "${file.name}".`,
          },
        };
      });
    }
  }

  function handlePortVariadicAddFiles(portName: string, fileList: FileList | null) {
    if (!fileList || fileList.length === 0) return;
    const incoming: VariadicFileItem[] = Array.from(fileList)
      .sort((a, b) => compareUtf8Filenames(a.name, b.name))
      .map((file) => ({
        filename: file.name,
        size: file.size,
        source: file,
      }));
    setPortStates((prev) => {
      const current = prev[portName];
      if (!current) return prev;
      const base = current.source.kind === 'file' ? current.variadicFiles : [];
      const next = [...base, ...incoming];
      return {
        ...prev,
        [portName]: {
          ...current,
          bytes: new Uint8Array(0),
          file: null,
          variadicFiles: next,
          isBinary: true,
          tooLargeForEditor: false,
          text: '',
          source: { kind: 'file', filename: next.map((item) => item.filename).join(', ') },
          error: null,
        },
      };
    });
    setCopyState('idle');
    runner.reset();
  }

  function handlePortVariadicMove(portName: string, idx: number, delta: -1 | 1) {
    setPortStates((prev) => {
      const current = prev[portName];
      if (!current) return prev;
      const target = idx + delta;
      if (target < 0 || target >= current.variadicFiles.length) return prev;
      const next = [...current.variadicFiles];
      const [moved] = next.splice(idx, 1);
      next.splice(target, 0, moved);
      return {
        ...prev,
        [portName]: {
          ...current,
          variadicFiles: next,
          source: current.source.kind === 'file'
            ? { kind: 'file', filename: next.map((item) => item.filename).join(', ') }
            : current.source,
        },
      };
    });
    setCopyState('idle');
    runner.reset();
  }

  function handlePortVariadicRemove(portName: string, idx: number) {
    setPortStates((prev) => {
      const current = prev[portName];
      if (!current) return prev;
      const next = current.variadicFiles.filter((_, i) => i !== idx);
      return {
        ...prev,
        [portName]: {
          ...current,
          variadicFiles: next,
          source: next.length > 0
            ? { kind: 'file', filename: next.map((item) => item.filename).join(', ') }
            : { kind: 'custom' },
        },
      };
    });
    setCopyState('idle');
    runner.reset();
  }

  function handlePortVariadicSort(portName: string) {
    setPortStates((prev) => {
      const current = prev[portName];
      if (!current) return prev;
      const next = [...current.variadicFiles].sort((a, b) => compareUtf8Filenames(a.filename, b.filename));
      return {
        ...prev,
        [portName]: {
          ...current,
          variadicFiles: next,
          source: current.source.kind === 'file'
            ? { kind: 'file', filename: next.map((item) => item.filename).join(', ') }
            : current.source,
        },
      };
    });
    setCopyState('idle');
    runner.reset();
  }

  function handlePortResetPreset(portName: string) {
    const portPresets = presetsByPort.get(portName) ?? [];
    const fallback = portPresets[0];
    if (!fallback) return;
    setPortStates((prev) => {
      const current = prev[portName];
      if (!current) return prev;
      return {
        ...prev,
        [portName]: {
          ...current,
          selectedPresetId: current.selectedPresetId || fallback.exampleId,
          presetReloadSeq: current.presetReloadSeq + 1,
          error: null,
        },
      };
    });
    setCopyState('idle');
    runner.reset();
  }

  function suggestedOutputFilename(): string {
    const sinkCount = plan.ok ? plan.sinkStepIds.length : 0;
    const outType = sinkCount === 1
      ? (resolvedSteps.find((s) => s.stepId === (plan.ok ? plan.sinkStepIds[0] : ''))?.tool.outputs[0]?.type.id ?? '')
      : '';
    const ext = sinkCount >= 2 || outType.includes('json') ? 'json' : 'out';
    return `${recipe.ref.id}-${recipe.ref.version}-output.${ext}`;
  }

  function startRecipeRun(
    outputSink?: OutputWritableSink,
    outputSinks?: Record<string, OutputWritableSink>,
  ) {
    if (!plan.ok || busy || presetLoading || effectiveInputError) return;
    setCopyState('idle');
    setPrettyOutput(false);
    setOpfsClearNotice(null);
    setStreamedFilename(outputSink?.filename ?? null);
    setStreamedPortFilenames(
      outputSinks
        ? Object.fromEntries(Object.entries(outputSinks).map(([k, sink]) => [k, sink.filename]))
        : {},
    );
    const explicitOutputs = hasExplicitOutputs && recipe.outputs ? recipe.outputs : undefined;
    if (isMultiPort) {
      const portMap: Record<string, RecipeInitialInputValue> = {};
      for (const binding of recipeInputs) {
        const ps = portStates[binding.name];
        if (binding.port.variadic === true) {
          portMap[binding.name] = (ps?.variadicFiles ?? []).map((item) => item.source);
        } else {
          portMap[binding.name] = ps?.file ?? ps?.bytes ?? new Uint8Array(0);
        }
      }
      void runner.run(portMap, {
        outputSink,
        outputSinks,
        recipeOutputs: explicitOutputs,
        enableOpfsCheckpoints,
        resumeFromCheckpoints: enableOpfsCheckpoints,
      });
    } else {
      const source: StreamInputSource = inputFile ?? inputBytes;
      void runner.run(source, {
        gzipDecompressArtifact: decompressGzip && canOptInGzip ? gzipArtifact : undefined,
        outputSink,
        outputSinks,
        recipeOutputs: explicitOutputs,
        enableOpfsCheckpoints,
        resumeFromCheckpoints: enableOpfsCheckpoints,
      });
    }
  }

  function handleRun() {
    startRecipeRun();
  }

  async function handleStreamToDisk() {
    if (!plan.ok || busy || presetLoading || effectiveInputError) return;
    if (hasExplicitOutputs && recipeOutputs.length > 0) {
      const sinks: Record<string, OutputWritableSink> = {};
      for (const binding of recipeOutputs) {
        const suggested = suggestedNamedOutputFilename(recipe.ref.id, binding, resolvedSteps);
        const sink = await pickSaveFileSink(suggested);
        if (!sink) {
          for (const opened of Object.values(sinks)) {
            await opened.abort().catch(() => {});
          }
          return;
        }
        sinks[binding.name] = sink;
      }
      startRecipeRun(undefined, sinks);
      return;
    }
    const sink = await pickSaveFileSink(suggestedOutputFilename());
    if (!sink) return;
    startRecipeRun(sink);
  }

  async function handleClearOpfsCheckpoints() {
    const removed = await clearBrowserOpfsCheckpoints();
    setOpfsClearNotice(
      removed > 0
        ? `Cleared ${removed} OPFS checkpoint ${removed === 1 ? 'file' : 'files'}.`
        : 'OPFS checkpoints cleared (0 files present).',
    );
  }

  async function handleCopyFinalOutput() {
    if (!runner.state.finalOutputBytes) return;
    try {
      const exactText = new TextDecoder().decode(runner.state.finalOutputBytes);
      await navigator.clipboard.writeText(exactText);
      setCopyState('copied');
    } catch {
      setCopyState('failed');
    }
  }

  function handleDownloadFinalOutput() {
    const extension = finalIsJson ? 'json' : 'txt';
    const mediaType = finalIsJson ? 'application/json' : 'text/plain;charset=utf-8';
    const filename = `${recipe.ref.id}-${recipe.ref.version}-output.${extension}`;
    if (runner.state.finalOutputBlob) {
      downloadBlob(filename, runner.state.finalOutputBlob);
      return;
    }
    if (runner.state.finalOutputBytes) {
      downloadBytes(filename, runner.state.finalOutputBytes, mediaType);
    }
  }

  function handleDownloadNamedOutput(output: BrowserNamedRecipeOutput) {
    const binding = recipeOutputs.find((item) => item.name === output.name);
    const filename = binding
      ? suggestedNamedOutputFilename(recipe.ref.id, binding, resolvedSteps)
      : `${recipe.ref.id}-${output.name}.out`;
    if (output.blob) {
      downloadBlob(filename, output.blob);
      return;
    }
    if (output.bytes) {
      downloadBytes(filename, output.bytes, 'application/octet-stream');
    }
  }

  async function handleDownloadReceipt() {
    if (runner.state.phase !== 'completed' || !runner.state.inputDigests) {
      return;
    }
    const recipeSha256 = await sha256Hex(new TextEncoder().encode(canonicalJson(recipe)));
    if (namedOutputsMap && Object.keys(namedOutputsMap).length > 0) {
      const outputs: Record<string, StreamDigest> = {};
      for (const name of Object.keys(namedOutputsMap).sort()) {
        const out = namedOutputsMap[name];
        outputs[name] = { bytes: out.byteLength, sha256: out.sha256 };
      }
      const receiptText = buildRecipeReceipt({
        recipe: {
          id: recipe.ref.id,
          version: recipe.ref.version,
          sha256: recipeSha256,
        },
        decompress: runner.state.decompression ? 'gzip' : null,
        inputs: runner.state.inputDigests,
        outputs,
      });
      downloadBytes(
        `${recipe.ref.id}-${recipe.ref.version}.receipt.json`,
        new TextEncoder().encode(receiptText),
        'application/json',
      );
      return;
    }
    if (finalOutputByteLength === undefined || !runner.state.finalOutputSha256) {
      return;
    }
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

  function handleDownloadRunReport() {
    downloadJson(`browser-recipe-run-${recipe.ref.id}-${recipe.ref.version}.json`, {
      provenance: 'browser-observed',
      doesNotReplaceScientificValidation: true,
      snapshotId: catalog.snapshot.snapshotId,
      recipe: recipe.ref,
      composition: recipe.composition,
      scientificValidation: recipe.scientificValidation,
      phase: runner.state.phase,
      summary: runner.state.summary,
      totalElapsedMs: runner.state.totalElapsedMs ?? null,
      streamingStepIds: runner.state.streamingStepIds,
      resumedStepIds: runner.state.resumedStepIds ?? [],
      checkpointCount: runner.state.checkpointCount ?? 0,
      streamedToSink: runner.state.streamedToSink ?? false,
      inputBytes: runner.state.inputBytes ?? inputSize,
      inputSha256: runner.state.inputSha256 ?? null,
      inputDigests: runner.state.inputDigests ?? null,
      decompression: runner.state.decompression ?? null,
      finalOutputBytes: finalOutputByteLength ?? null,
      finalOutputSha256: runner.state.finalOutputSha256 ?? null,
      ...(namedOutputsMap
        ? {
            namedOutputs: Object.fromEntries(
              Object.entries(namedOutputsMap).map(([name, out]) => [
                name,
                {
                  fromStep: out.fromStep,
                  fromPort: out.fromPort,
                  bytes: out.byteLength,
                  sha256: out.sha256,
                  streamedToSink: out.streamedToSink ?? false,
                },
              ]),
            ),
          }
        : {}),
      steps: runner.state.steps.map((step) => ({
        stepId: step.stepId,
        tool: step.toolRef,
        artifactId: step.artifactId,
        artifactSha256: step.artifactSha256,
        configCanonical: canonicalJson(step.config),
        status: step.status,
        streamed: step.streamed ?? false,
        resumedFromCheckpoint: step.resumedFromCheckpoint ?? false,
        elapsedMs: step.elapsedMs ?? null,
        inputBytes: step.inputBytes ?? null,
        outputBytes: step.outputBytes ?? null,
        outputSha256: step.outputSha256 ?? null,
        failure: step.failure ?? null,
        errorMessage: step.errorMessage ?? null,
        warnings: step.warnings,
      })),
    });
  }

  const lastStep = resolvedSteps[resolvedSteps.length - 1];
  const showGzipHint = Boolean(
    canOptInGzip
    && !decompressGzip
    && inputSource.kind === 'file'
    && (hasGzipExtension(inputSource.filename) || inputIsGzipMagic || hasGzipMagic(inputBytes)),
  );

  return (
    <article className="max-w-4xl space-y-8">
      <PageHeader
        eyebrow={recipe.ref.id}
        title={recipe.name}
        description={recipe.summary}
      >
        <div className="flex flex-wrap items-center gap-2 pt-1 text-sm text-muted-foreground">
          <Badge variant="outline">{recipe.ref.version}</Badge>
          <StatusBadge kind={maturityKind(recipe.maturity)}>{recipe.maturity}</StatusBadge>
          <span>{pinned ? 'Pinned version' : 'Default version'} {recipe.ref.version}</span>
          {plan.ok && plan.topology === 'dag' ? <Badge variant="outline">Multi-port DAG</Badge> : null}
          {plan.ok ? <Badge variant="secondary">Browser runnable</Badge> : null}
          {!pinned ? (
            <Link
              className="font-medium text-foreground underline underline-offset-4"
              to={`/recipes/${recipe.ref.id}/versions/${recipe.ref.version}`}
            >
              Open the pinned version
            </Link>
          ) : null}
          <Button asChild variant="outline" size="sm" className="ml-auto">
            <Link
              to={`/recipes/composer?from=${encodeURIComponent(recipe.ref.id)}&version=${encodeURIComponent(recipe.ref.version)}`}
            >
              <Workflow /> Clone in Composer
            </Link>
          </Button>
        </div>
      </PageHeader>

      <Alert variant="muted">
        <Info />
        <AlertDescription>
          {isFixture
            ? 'Development fixture. Not a released Moonwater recipe. Not scientifically validated.'
            : recipe.maturity === 'released'
              ? 'Released Moonwater curated recipe. Composition compatibility is structural/contract-level, not scientific validation.'
              : 'Experimental Moonwater curated recipe. Not yet frozen at 1.0.0. Composition compatibility is structural/contract-level, not scientific validation.'}
        </AlertDescription>
      </Alert>

      <DefinitionList
        items={[
          ['Composition', <span key="c"><Mono>{recipe.composition}</Mono>. {recipe.compositionReason}</span>],
          ['Validation', <span key="v">Scientific validation: {recipe.scientificValidation}.</span>],
        ]}
      />

      <section className="space-y-4">
        <div className="space-y-1">
          <SectionHeading>Run in browser</SectionHeading>
          <p className="text-sm text-muted-foreground">
            {plan.ok
              ? 'Executes each pinned WASM step (moonwater-abi-v1 / moonwater-abi-v2) in deterministic topological order inside an isolated local Web Worker (no network access during execution). Local demonstration only — does not establish whole-workflow scientific validation.'
              : 'Live browser execution requires a compatible acyclic recipe whose steps all ship verified moonwater-abi-v1 or moonwater-abi-v2 browser WASM artifacts.'}
          </p>
        </div>

        {!plan.ok ? (
          <Alert variant="muted">
            <Info />
            <AlertDescription>
              Browser execution is unavailable for this recipe. {plan.reason}
            </AlertDescription>
          </Alert>
        ) : (
          <Card className="gap-4 py-5">
            <CardHeader className="px-5">
              <CardTitle className="text-sm">
                {isMultiPort ? `Pipeline inputs (${recipeInputs.length} named ports)` : 'Pipeline input'}
              </CardTitle>
              <CardDescription>
                {isMultiPort
                  ? 'Provide one local file, pasted text, or sample fixture for each named recipe input port. Files stay on your machine.'
                  : <>Choose a published fixture from the entry step (<Mono>{resolvedSteps[0].tool.name}</Mono>), paste FASTA/FASTQ text, or load a local file. Files stay on your machine.</>}
              </CardDescription>
            </CardHeader>
            <CardContent className="space-y-4 px-5">
              {isMultiPort ? (
                <div className="space-y-4">
                  {recipeInputs.map((binding) => {
                    const ps = portStates[binding.name];
                    const isVariadicPort = binding.port.variadic === true;
                    const variadicFiles = ps?.variadicFiles ?? [];
                    const psSize = isVariadicPort
                      ? variadicFiles.reduce((sum, item) => sum + item.size, 0)
                      : ps?.file
                        ? ps.file.size
                        : (ps?.bytes.byteLength ?? 0);
                    const portPresets = presetsByPort.get(binding.name) ?? [];
                    const portLoading = multiPortLoadRequests.some((r) => r.portName === binding.name);
                    return (
                      <div
                        key={binding.name}
                        data-testid={`recipe-input-port-${binding.name}`}
                        className="space-y-3 rounded-lg border bg-muted/15 p-4"
                      >
                        <div className="flex flex-wrap items-center justify-between gap-2">
                          <div className="flex flex-wrap items-center gap-2 text-sm">
                            <Mono className="font-semibold text-foreground">{binding.name}</Mono>
                            {isVariadicPort ? (
                              <Badge variant="secondary" className="font-mono text-[0.7rem]">variadic · ordered</Badge>
                            ) : null}
                            <span className="text-xs text-muted-foreground">
                              → <Mono>{binding.toStep}.{binding.toPort}</Mono> ({binding.tool.name})
                            </span>
                          </div>
                          <span className="font-mono text-xs text-muted-foreground">
                            {isVariadicPort ? `${variadicFiles.length} ${variadicFiles.length === 1 ? 'file' : 'files'} · ` : ''}
                            {formatByteCount(psSize)} ({psSize} bytes)
                          </span>
                        </div>

                        <div className="flex flex-wrap items-end gap-3">
                          {portPresets.length > 0 ? (
                            <div className="min-w-[14rem] flex-1">
                              <Field label={`Sample fixture (${binding.name})`} htmlFor={`recipe-preset-${binding.name}`}>
                                <NativeSelect
                                  id={`recipe-preset-${binding.name}`}
                                  value={ps?.selectedPresetId ?? ''}
                                  disabled={busy}
                                  onChange={(event) => handlePortPresetChange(binding.name, event.target.value)}
                                >
                                  {portPresets.map((preset) => (
                                    <option key={preset.exampleId} value={preset.exampleId}>
                                      {preset.label}
                                    </option>
                                  ))}
                                </NativeSelect>
                              </Field>
                            </div>
                          ) : null}
                          <div className="flex flex-wrap items-center gap-2">
                            <input
                              ref={(el) => {
                                portFileInputRefs.current[binding.name] = el;
                              }}
                              type="file"
                              multiple={isVariadicPort}
                              aria-label={isVariadicPort ? `Select local files for ${binding.name}` : `Select local file for ${binding.name}`}
                              data-testid={`recipe-port-file-${binding.name}`}
                              className="hidden"
                              accept=".bam,.vcf,.bed,.gff,.gff3,.gtf,.fa,.fasta,.fq,.fastq,.sizes,.fai,.tsv,.csv,.txt,.gz,.bgz,.bgzf,text/plain"
                              onChange={(event) => {
                                if (isVariadicPort) {
                                  handlePortVariadicAddFiles(binding.name, event.target.files);
                                } else {
                                  void handlePortFileUpload(binding.name, event.target.files?.[0]);
                                }
                                event.target.value = '';
                              }}
                            />
                            <Button
                              type="button"
                              variant="outline"
                              size="sm"
                              disabled={busy}
                              onClick={() => portFileInputRefs.current[binding.name]?.click()}
                            >
                              <FolderOpen />{' '}
                              {isVariadicPort
                                ? ps?.source.kind === 'file'
                                  ? `Add files (${binding.name})`
                                  : `Select files (${binding.name})`
                                : `Select ${binding.name}`}
                            </Button>
                            {isVariadicPort && variadicFiles.length > 1 ? (
                              <Button
                                type="button"
                                variant="outline"
                                size="sm"
                                disabled={busy}
                                onClick={() => handlePortVariadicSort(binding.name)}
                              >
                                <ArrowUpDown /> Sort A–Z
                              </Button>
                            ) : null}
                            {isVariadicPort && ps?.source.kind === 'file' && portPresets.length > 0 ? (
                              <Button
                                type="button"
                                variant="outline"
                                size="sm"
                                disabled={busy}
                                onClick={() => handlePortResetPreset(binding.name)}
                              >
                                <RotateCcw /> Use catalog fixtures
                              </Button>
                            ) : null}
                          </div>
                        </div>

                        {isVariadicPort ? (
                          <div className="overflow-hidden rounded-md border bg-background/60">
                            {portLoading ? (
                              <div className="p-3 text-xs text-muted-foreground">Loading verified catalog fixtures…</div>
                            ) : variadicFiles.length > 0 ? (
                              <>
                                <div className="flex flex-wrap items-center justify-between gap-2 border-b bg-muted/40 px-3 py-2 text-xs text-muted-foreground">
                                  <span>
                                    Ordered input list: <Mono className="text-foreground">{variadicFiles.length} {variadicFiles.length === 1 ? 'file' : 'files'}</Mono> · Total:{' '}
                                    <Mono className="text-foreground">{formatByteCount(psSize)}</Mono>
                                  </span>
                                  <span>Streamed sequentially via <Mono>File.slice()</Mono> (header from file #1)</span>
                                </div>
                                <ol className="divide-y text-xs">
                                  {variadicFiles.map((item, idx) => (
                                    <li
                                      key={`${item.filename}-${item.size}-${idx}`}
                                      className="flex flex-wrap items-center justify-between gap-2 px-3 py-1.5"
                                    >
                                      <div className="flex min-w-0 items-center gap-2">
                                        <span className="w-6 shrink-0 font-mono text-muted-foreground">{idx + 1}.</span>
                                        <Mono className="truncate text-foreground">{item.filename}</Mono>
                                        <span className="shrink-0 text-muted-foreground">({formatByteCount(item.size)})</span>
                                      </div>
                                      <div className="flex items-center gap-1">
                                        <Button
                                          type="button"
                                          variant="ghost"
                                          size="sm"
                                          className="h-7 px-2"
                                          aria-label={`Move ${item.filename} up`}
                                          disabled={busy || idx === 0}
                                          onClick={() => handlePortVariadicMove(binding.name, idx, -1)}
                                        >
                                          <ArrowUp className="size-3.5" />
                                        </Button>
                                        <Button
                                          type="button"
                                          variant="ghost"
                                          size="sm"
                                          className="h-7 px-2"
                                          aria-label={`Move ${item.filename} down`}
                                          disabled={busy || idx === variadicFiles.length - 1}
                                          onClick={() => handlePortVariadicMove(binding.name, idx, 1)}
                                        >
                                          <ArrowDown className="size-3.5" />
                                        </Button>
                                        <Button
                                          type="button"
                                          variant="ghost"
                                          size="sm"
                                          className="h-7 px-2"
                                          aria-label={`Remove ${item.filename}`}
                                          disabled={busy}
                                          onClick={() => handlePortVariadicRemove(binding.name, idx)}
                                        >
                                          <X className="size-3.5" />
                                        </Button>
                                      </div>
                                    </li>
                                  ))}
                                </ol>
                              </>
                            ) : (
                              <div className="p-3 text-xs text-muted-foreground">
                                No files selected. Click <Mono>Select files ({binding.name})</Mono> to choose one or more local BAM files.
                              </div>
                            )}
                          </div>
                        ) : ps?.isBinary ? (
                          <div className="rounded-md border bg-muted/30 p-3 text-xs text-muted-foreground">
                            Binary file loaded:{' '}
                            <Mono className="text-foreground">
                              {ps.source.kind === 'file'
                                ? ps.source.filename
                                : ps.source.kind === 'preset'
                                  ? ps.source.label
                                  : 'binary input'}
                            </Mono>{' '}
                            ({formatByteCount(psSize)}
                            {ps.file ? ' — kept as a local file handle; preview disabled above 1 MiB' : ''}).
                          </div>
                        ) : ps?.tooLargeForEditor ? (
                          <div className="rounded-md border bg-muted/30 p-3 text-xs text-muted-foreground">
                            Selected <Mono className="text-foreground">{formatByteCount(psSize)}</Mono> ({psSize} bytes) — kept as a local file handle (preview disabled above 1 MiB).
                          </div>
                        ) : (
                          <textarea
                            id={`recipe-input-${binding.name}`}
                            aria-label={`Recipe input ${binding.name}`}
                            rows={5}
                            spellCheck={false}
                            disabled={busy || portLoading}
                            value={portLoading ? 'Loading verified catalog fixture…' : (ps?.text ?? '')}
                            onChange={(event) => handlePortTextChange(binding.name, event.target.value)}
                            placeholder={`Paste plain-text input for port "${binding.name}"…`}
                            className="w-full rounded-md border border-input bg-background p-3 font-mono text-[0.8125rem] leading-relaxed text-foreground shadow-xs outline-none placeholder:text-muted-foreground focus-visible:border-ring focus-visible:ring-[3px] focus-visible:ring-ring/50 disabled:opacity-60"
                          />
                        )}

                        <p className="text-xs text-muted-foreground">
                          Source:{' '}
                          <Mono className="text-foreground">
                            {ps?.source.kind === 'preset'
                              ? `Catalog fixture (${ps.source.label})`
                              : ps?.source.kind === 'file'
                                ? `Local ${isVariadicPort ? 'files' : 'file'} (${ps.source.filename})`
                                : 'Custom text'}
                          </Mono>
                        </p>
                      </div>
                    );
                  })}
                </div>
              ) : (
                <>
                  <div className="flex flex-wrap items-end gap-3">
                    {presets.length > 0 ? (
                      <div className="min-w-[16rem] flex-1">
                        <Field label="Sample fixture preset" htmlFor="recipe-preset-select">
                          <NativeSelect
                            id="recipe-preset-select"
                            value={selectedPresetId}
                            disabled={busy}
                            onChange={(event) => handlePresetChange(event.target.value)}
                          >
                            {presets.map((preset) => (
                              <option key={preset.exampleId} value={preset.exampleId}>
                                {preset.label}
                                {!preset.matchesFirstStepFormat && preset.exampleFormat
                                  ? ` (${preset.exampleFormat} — differs from step 1 format)`
                                  : ''}
                              </option>
                            ))}
                          </NativeSelect>
                        </Field>
                      </div>
                    ) : null}
                    <div className="flex flex-wrap items-center gap-2">
                      <input
                        ref={fileInputRef}
                        type="file"
                        aria-label="Select local sequence file"
                        className="hidden"
                        accept=".fa,.fasta,.fna,.faa,.fq,.fastq,.bed,.vcf,.gff,.gff3,.gtf,.bam,.sizes,.fai,.tsv,.csv,.txt,.gz,.bgz,.bgzf,application/gzip,text/plain"
                        onChange={(event) => {
                          void handleFileUpload(event.target.files?.[0]);
                          event.target.value = '';
                        }}
                      />
                      <Button
                        type="button"
                        variant="outline"
                        size="sm"
                        disabled={busy}
                        onClick={() => fileInputRef.current?.click()}
                      >
                        <FolderOpen /> Select file
                      </Button>
                      {presets.length > 0 ? (
                        <Button
                          type="button"
                          variant="outline"
                          size="sm"
                          disabled={busy || presetLoading}
                          onClick={handleResetPreset}
                        >
                          <RotateCcw /> Reset preset
                        </Button>
                      ) : null}
                    </div>
                  </div>

                  {inputIsBinary ? (
                    <div
                      data-testid="recipe-binary-file-indicator"
                      className="rounded-lg border bg-muted/30 p-4 text-sm text-muted-foreground"
                    >
                      <p className="font-medium text-foreground">
                        Binary file loaded:{' '}
                        <Mono>
                          {inputSource.kind === 'file'
                            ? inputSource.filename
                            : inputSource.kind === 'preset'
                              ? inputSource.label
                              : 'binary input'}
                        </Mono>{' '}
                        ({formatByteCount(inputSize)})
                      </p>
                      <p className="mt-1 text-xs text-muted-foreground">
                        Raw binary bytes are preserved unmodified (kept as a local file handle; not decoded as UTF-8 text).
                      </p>
                      <Button
                        type="button"
                        variant="outline"
                        size="sm"
                        className="mt-3"
                        disabled={busy}
                        onClick={() => handleTextChange('')}
                      >
                        Switch to text input
                      </Button>
                    </div>
                  ) : inputTooLargeForEditor ? (
                    <div className="rounded-lg border bg-muted/30 p-4 text-sm text-muted-foreground">
                      <p>
                        Selected <Mono className="text-foreground">{formatByteCount(inputSize)}</Mono> ({inputSize} bytes) — kept as a local file handle (preview disabled above 1 MiB).
                      </p>
                      <Button
                        type="button"
                        variant="outline"
                        size="sm"
                        className="mt-3"
                        disabled={busy}
                        onClick={() => handleTextChange('')}
                      >
                        Switch to text input
                      </Button>
                    </div>
                  ) : (
                    <div className="grid gap-1.5">
                      <label htmlFor="recipe-input-textarea" className="text-xs font-medium text-muted-foreground">
                        Input bytes (UTF-8)
                      </label>
                      <textarea
                        id="recipe-input-textarea"
                        aria-label="Recipe input"
                        rows={7}
                        spellCheck={false}
                        disabled={busy || presetLoading}
                        value={presetLoading ? 'Loading verified catalog fixture…' : inputText}
                        onChange={(event) => handleTextChange(event.target.value)}
                        placeholder="Paste plain-text FASTA, FASTQ, or BED records here…"
                        className="w-full rounded-md border border-input bg-background p-3 font-mono text-[0.8125rem] leading-relaxed text-foreground shadow-xs outline-none placeholder:text-muted-foreground focus-visible:border-ring focus-visible:ring-[3px] focus-visible:ring-ring/50 disabled:opacity-60"
                      />
                    </div>
                  )}

                  {canOptInGzip ? (
                    <div className="flex items-start gap-2.5 rounded-lg border bg-muted/20 p-3">
                      <Checkbox
                        id="recipe-decompress-gzip"
                        checked={decompressGzip}
                        disabled={busy}
                        onCheckedChange={(checked) => setDecompressGzip(checked === true)}
                      />
                      <div className="space-y-1 text-sm leading-snug">
                        <label htmlFor="recipe-decompress-gzip" className="cursor-pointer font-medium">
                          Input is gzip / BGZF (decompress first with <Mono>moonwater.gzip-decompress</Mono>)
                        </label>
                        <p className="text-xs text-muted-foreground">
                          Explicit opt-in only. Runs the verified <Mono>moonwater.gzip-decompress</Mono> WASM module in the isolated worker before step 1.
                        </p>
                      </div>
                    </div>
                  ) : null}

                  {showGzipHint && inputSource.kind === 'file' ? (
                    <p data-testid="recipe-gzip-hint" className="rounded-lg border bg-muted/30 px-3 py-2 text-xs text-muted-foreground">
                      This file appears to be gzip/BGZF-compressed (<Mono>{inputSource.filename}</Mono>). Moonwater never auto-decompresses silently — check the gzip / BGZF option above to decompress it before step 1.
                    </p>
                  ) : null}

                  <div className="flex flex-wrap items-center justify-between gap-2 text-xs text-muted-foreground">
                    <span>
                      Source:{' '}
                      <Mono className="text-foreground">
                        {inputSource.kind === 'preset'
                          ? `Catalog fixture (${inputSource.label})`
                          : inputSource.kind === 'file'
                            ? `Local file (${inputSource.filename})`
                            : 'Custom text'}
                      </Mono>{' '}
                      · Size: <Mono className="text-foreground">{formatByteCount(inputSize)}</Mono>{' '}
                      ({inputSize} bytes)
                    </span>
                    <span>Streaming modules chunk large files · Non-streaming limit: 5 MiB · {sitePolicy.executeTimeoutMs / 1000}s timeout</span>
                  </div>
                </>
              )}

              {effectiveInputError ? (
                <Alert variant="destructive">
                  <AlertTriangle />
                  <AlertDescription>{effectiveInputError}</AlertDescription>
                </Alert>
              ) : null}

              {opfsSupported ? (
                <div className="flex flex-wrap items-center justify-between gap-2 rounded-lg border bg-muted/20 px-3 py-2 text-xs">
                  <label htmlFor="recipe-opfs-checkpoints-toggle" className="flex cursor-pointer items-center gap-2">
                    <Checkbox
                      id="recipe-opfs-checkpoints-toggle"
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
                      <span className="ml-1 text-muted-foreground">
                        — persist verified <Mono>StageCut</Mono> wave boundaries locally in browser storage
                      </span>
                    </span>
                  </label>
                  <div className="flex flex-wrap items-center gap-2">
                    {opfsClearNotice ? (
                      <span className="text-muted-foreground">{opfsClearNotice}</span>
                    ) : null}
                    <Button
                      type="button"
                      variant="ghost"
                      size="sm"
                      className="h-7 px-2 text-xs"
                      data-testid="recipe-clear-opfs-checkpoints"
                      disabled={busy}
                      onClick={() => void handleClearOpfsCheckpoints()}
                    >
                      <Trash2 className="size-3.5" /> Clear OPFS checkpoints
                    </Button>
                  </div>
                </div>
              ) : null}

              <div className="flex flex-wrap items-center gap-2 pt-1">
                <Button
                  type="button"
                  disabled={busy || presetLoading || Boolean(effectiveInputError)}
                  onClick={handleRun}
                >
                  <Play /> Run recipe
                </Button>
                {diskSinkSupported ? (
                  <Button
                    type="button"
                    variant="outline"
                    data-testid="recipe-stream-to-disk"
                    disabled={busy || presetLoading || Boolean(effectiveInputError)}
                    onClick={() => void handleStreamToDisk()}
                  >
                    <Download /> {hasExplicitOutputs ? `Stream ${recipeOutputs.length} outputs to disk` : 'Stream output to disk'}
                  </Button>
                ) : null}
                <Button
                  type="button"
                  variant="outline"
                  disabled={!busy}
                  onClick={runner.cancel}
                >
                  <Square /> Cancel
                </Button>
                <p role="status" className="ml-1 text-sm text-muted-foreground">
                  {presetLoading ? 'Loading sample fixture…' : runner.state.summary}
                </p>
              </div>
              <CliCommandSnippet command={recipeCliCommand} />
            </CardContent>
          </Card>
        )}
      </section>

      <section className="space-y-3">
        <div className="flex flex-wrap items-baseline justify-between gap-2">
          <SectionHeading>Steps</SectionHeading>
          {plan.ok && runner.state.totalElapsedMs !== undefined ? (
            <span className="font-mono text-xs text-muted-foreground">
              Total elapsed: {formatDurationMs(runner.state.totalElapsedMs)}
            </span>
          ) : null}
        </div>
        {plan.ok && runner.state.phase !== 'idle' && resolvedSteps.length > 0 ? (() => {
          const completedSteps = runner.state.steps.filter((t) => t.status === 'ok').length;
          const resumedSteps = runner.state.steps.filter((t) => t.resumedFromCheckpoint).length;
          const pct = Math.min(100, Math.round((completedSteps / resolvedSteps.length) * 100));
          return (
            <div
              data-testid="recipe-live-progress"
              className="space-y-1.5 border-y py-2.5 text-xs text-muted-foreground"
            >
              <div className="flex flex-wrap items-center justify-between gap-2">
                <span className="font-mono tabular-nums text-foreground">
                  {completedSteps} / {resolvedSteps.length} steps completed ({pct}%)
                </span>
                <div className="flex flex-wrap items-center gap-3 font-mono tabular-nums">
                  {enableOpfsCheckpoints ? (
                    <span>
                      OPFS checkpoints: on{resumedSteps > 0 ? ` · ${resumedSteps} resumed` : ''}
                    </span>
                  ) : null}
                  {runner.state.streamingStepIds.length > 0 ? (
                    <span>{runner.state.streamingStepIds.length} streamed</span>
                  ) : null}
                </div>
              </div>
              <div
                role="progressbar"
                aria-label="Recipe step completion"
                aria-valuemin={0}
                aria-valuemax={resolvedSteps.length}
                aria-valuenow={completedSteps}
                className="h-1 w-full overflow-hidden bg-muted"
              >
                <div
                  className="h-full bg-foreground transition-[width] duration-150"
                  style={{ width: `${pct}%` }}
                />
              </div>
            </div>
          );
        })() : null}
        {plan.ok && runner.state.streaming ? (
          <div
            data-testid="recipe-streaming-status"
            className="space-y-2 rounded-lg border bg-muted/30 px-3 py-2.5 text-xs text-muted-foreground"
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
        {plan.ok && runner.state.decompression ? (
          <div
            data-testid="recipe-gzip-decompression-notice"
            className="flex flex-wrap items-center justify-between gap-2 rounded-lg border bg-muted/30 px-4 py-2.5 text-xs text-muted-foreground"
          >
            <div className="flex flex-wrap items-center gap-2">
              <StatusBadge kind="pass">gzip</StatusBadge>
              <span className="text-foreground">
                {formatGzipDecompressionNotice(runner.state.decompression)}
              </span>
            </div>
            <span className="truncate font-mono">
              Decompressed SHA-256:{' '}
              <Mono className="text-foreground">{runner.state.decompression.decompressedSha256.slice(0, 16)}…</Mono>
            </span>
          </div>
        ) : null}
        <ol className="space-y-3">
          {plan.ok
            ? resolvedSteps.map((step, index) => (
                <RunnableStepItem
                  key={step.stepId}
                  step={step}
                  trace={runner.state.steps[index]}
                  isLast={index === resolvedSteps.length - 1}
                />
              ))
            : recipe.steps.map((step, index) => {
                const tool = findTool(catalog, step.tool.id, step.tool.version);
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

      {plan.ok && runner.state.phase === 'completed' && hasNamedOutputsResult && namedOutputsMap ? (
        <section className="space-y-3" data-testid="recipe-named-outputs">
          <div className="flex flex-wrap items-center justify-between gap-3">
            <div className="space-y-0.5">
              <SectionHeading>Named outputs ({Object.keys(namedOutputsMap).length})</SectionHeading>
              <p className="text-xs text-muted-foreground">
                Emitted simultaneously in a single streaming pass
                {runner.state.totalElapsedMs !== undefined
                  ? ` · ${formatDurationMs(runner.state.totalElapsedMs)} total`
                  : ''}
              </p>
            </div>
            <div className="flex flex-wrap items-center gap-2">
              {runner.state.inputDigests ? (
                <Button
                  type="button"
                  variant="outline"
                  size="sm"
                  onClick={() => void handleDownloadReceipt()}
                >
                  <ShieldCheck /> Download receipt (.json)
                </Button>
              ) : null}
              <Button
                type="button"
                variant="outline"
                size="sm"
                onClick={handleDownloadRunReport}
              >
                <Download /> Download run report
              </Button>
            </div>
          </div>

          <ul className="space-y-2.5">
            {(recipeOutputs.length > 0 ? recipeOutputs.map((b) => b.name) : Object.keys(namedOutputsMap).sort()).map((name) => {
              const out = namedOutputsMap[name];
              if (!out) return null;
              const binding = recipeOutputs.find((b) => b.name === name);
              const suggested = binding
                ? suggestedNamedOutputFilename(recipe.ref.id, binding, resolvedSteps)
                : `${recipe.ref.id}-${name}.out`;
              const diskFilename = streamedPortFilenames[name];
              return (
                <li
                  key={name}
                  data-testid={`recipe-named-output-${name}`}
                  className="flex flex-wrap items-center justify-between gap-3 rounded-lg border bg-card p-3.5 text-xs"
                >
                  <div className="space-y-1">
                    <div className="flex flex-wrap items-center gap-2">
                      <Mono className="text-sm font-semibold text-foreground">{name}</Mono>
                      <span className="text-muted-foreground">
                        ← <Mono>{out.fromStep}.{out.fromPort}</Mono>
                      </span>
                      <Badge variant="outline" className="font-mono text-[0.7rem]">
                        {formatByteCount(out.byteLength)} ({out.byteLength} bytes)
                      </Badge>
                      {out.streamedToSink ? (
                        <StatusBadge kind="pass">{`Disk sink: ${diskFilename ?? suggested}`}</StatusBadge>
                      ) : null}
                    </div>
                    <p className="text-muted-foreground">
                      SHA-256: <Hash value={out.sha256} />
                    </p>
                  </div>
                  <Button
                    type="button"
                    variant="outline"
                    size="sm"
                    disabled={Boolean(out.streamedToSink)}
                    onClick={() => handleDownloadNamedOutput(out)}
                  >
                    <Download /> Download {suggested}
                  </Button>
                </li>
              );
            })}
          </ul>

          <div className="space-y-1 rounded-lg border bg-muted/30 p-3 text-xs text-muted-foreground">
            <p>
              Snapshot: <Mono className="text-foreground">{catalog.snapshot.snapshotId}</Mono>
            </p>
            {runner.state.inputDigests ? (
              <p>
                Input ports:{' '}
                {Object.entries(runner.state.inputDigests).map(([portName, digest], idx) => (
                  <span key={portName}>
                    {idx > 0 ? ' · ' : ''}
                    <Mono className="text-foreground">{portName}</Mono>: <Hash value={digest.sha256} />
                  </span>
                ))}
              </p>
            ) : null}
            <p>
              Browser-observed outputs from local WebAssembly execution. Composition compatibility is structural/contract-level and does not constitute whole-workflow scientific validation.
            </p>
          </div>
        </section>
      ) : plan.ok && runner.state.phase === 'completed' && hasFinalOutput && finalOutputByteLength !== undefined ? (
        <section className="space-y-3">
          <div className="flex flex-wrap items-center justify-between gap-3">
            <div className="space-y-0.5">
              <SectionHeading>Final output</SectionHeading>
              <p className="text-xs text-muted-foreground">
                {plan.sinkStepIds.length >= 2 ? (
                  <>
                    Fan-out JSON bundle from <Mono className="text-foreground">{plan.sinkStepIds.join(', ')}</Mono> ·{' '}
                  </>
                ) : (
                  <>
                    From step <Mono className="text-foreground">{plan.sinkStepIds[0] ?? lastStep?.stepId}</Mono> ·{' '}
                  </>
                )}
                <Mono className="text-foreground">{formatByteCount(finalOutputByteLength)}</Mono>{' '}
                ({finalOutputByteLength} bytes)
                {runner.state.totalElapsedMs !== undefined
                  ? ` · ${formatDurationMs(runner.state.totalElapsedMs)} total`
                  : ''}
              </p>
            </div>
            <div className="flex flex-wrap items-center gap-2">
              {formattedFinalJson !== null ? (
                <Button
                  type="button"
                  variant="ghost"
                  size="sm"
                  onClick={() => setPrettyOutput((current) => !current)}
                >
                  {prettyOutput ? 'Show canonical bytes' : 'Pretty-print JSON'}
                </Button>
              ) : null}
              <Button
                type="button"
                variant="outline"
                size="sm"
                disabled={!runner.state.finalOutputBytes}
                onClick={() => void handleCopyFinalOutput()}
              >
                {copyState === 'copied' ? <Check /> : <Copy />}
                {copyState === 'copied' ? 'Copied output' : 'Copy output'}
              </Button>
              <Button
                type="button"
                variant="outline"
                size="sm"
                disabled={Boolean(runner.state.streamedToSink)}
                onClick={handleDownloadFinalOutput}
              >
                <Download /> Download output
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
              <Button
                type="button"
                variant="outline"
                size="sm"
                onClick={handleDownloadRunReport}
              >
                <Download /> Download run report
              </Button>
            </div>
          </div>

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

          {copyState === 'failed' ? (
            <p className="text-xs text-muted-foreground">Clipboard access was unavailable. Use Download output instead.</p>
          ) : null}
          {runner.state.finalPreviewTruncated ? (
            <p className="text-xs text-muted-foreground">
              Preview truncated to 1 MiB. Copy and download use the full observed output bytes.
            </p>
          ) : null}

          {recipeQcSummary ? <QcSummaryCard summary={recipeQcSummary} /> : null}

          <CodeBlock
            aria-label="Recipe final output"
            className="max-h-[28rem] min-h-24 whitespace-pre-wrap break-all"
          >
            {displayedFinalOutput || <span className="text-muted-foreground">(empty output — 0 bytes)</span>}
          </CodeBlock>

          <div className="space-y-1 rounded-lg border bg-muted/30 p-3 text-xs text-muted-foreground">
            <p>
              Snapshot: <Mono className="text-foreground">{catalog.snapshot.snapshotId}</Mono>
              {runner.state.inputSha256 ? <> · Input SHA-256: <Hash value={runner.state.inputSha256} /></> : null}
            </p>
            {isMultiPort && runner.state.inputDigests ? (
              <p>
                Input ports:{' '}
                {Object.entries(runner.state.inputDigests).map(([portName, digest], idx) => (
                  <span key={portName}>
                    {idx > 0 ? ' · ' : ''}
                    <Mono className="text-foreground">{portName}</Mono>: <Hash value={digest.sha256} />
                  </span>
                ))}
              </p>
            ) : null}
            {runner.state.finalOutputSha256 ? (
              <p>
                Final output SHA-256: <Hash value={runner.state.finalOutputSha256} />
              </p>
            ) : null}
            <p>
              Browser-observed output from local WebAssembly execution. Composition compatibility is structural/contract-level and does not constitute whole-workflow scientific validation.
            </p>
          </div>
        </section>
      ) : null}

      <section className="space-y-3" data-testid="recipe-dataflow-plan">
        <SectionHeading>Execution waves &amp; data-flow plan</SectionHeading>
        <p className="text-xs text-muted-foreground">
          {flowPlan.numWaves} execution {flowPlan.numWaves === 1 ? 'wave' : 'waves'} ·{' '}
          <Mono>stream</Mono> edges run lockstep in 256 KiB chunks · <Mono>stage-cut</Mono> edges materialize between waves.
        </p>
        <div className="grid gap-3 md:grid-cols-2">
          {flowPlan.waves.map((wave) => (
            <div
              key={wave.waveIndex}
              className="space-y-2 rounded-lg border bg-card p-3 text-xs"
            >
              <div className="flex items-center justify-between gap-2">
                <span className="font-mono font-semibold text-foreground">
                  Wave {wave.waveIndex}
                </span>
                <Badge variant="outline" className="px-1.5 py-0 font-mono text-[10px]">
                  {wave.stepIds.length} {wave.stepIds.length === 1 ? 'step' : 'steps'}
                </Badge>
              </div>
              <ul className="space-y-1">
                {wave.stepIds.map((stepId) => {
                  const sf = flowPlan.stepById[stepId];
                  if (!sf) return null;
                  return (
                    <li
                      key={stepId}
                      className="flex flex-wrap items-center justify-between gap-2 rounded border bg-muted/25 px-2 py-1"
                    >
                      <Mono className="text-foreground">{stepId}</Mono>
                      <span className="font-mono text-[11px] text-muted-foreground">
                        {sf.memoryClass} · {sf.volumeProfile}
                      </span>
                    </li>
                  );
                })}
              </ul>
            </div>
          ))}
        </div>
      </section>

      <section className="space-y-3">
        <SectionHeading>Connections</SectionHeading>
        <ul className="space-y-1.5">
          {recipe.inputs?.map((binding) => {
            const ef = flowPlan.edgeById[`in:${binding.name}->${binding.toStep}.${binding.toPort}`];
            return (
              <li
                key={`input-${binding.name}-${binding.toStep}-${binding.toPort}`}
                className="flex w-fit flex-wrap items-center gap-2 rounded-md border bg-muted/30 px-2.5 py-1 font-mono text-[0.8125rem]"
              >
                <span>
                  input:{binding.name} → {binding.toStep}.{binding.toPort}
                </span>
                {ef ? (
                  <Badge variant="outline" className="px-1.5 py-0 text-[10px]">
                    {ef.transferMode}
                  </Badge>
                ) : null}
              </li>
            );
          })}
          {recipe.edges.map((edge) => {
            const ef =
              flowPlan.edgeById[
                `step:${edge.fromStep}.${edge.fromPort}->${edge.toStep}.${edge.toPort}`
              ];
            return (
              <li
                key={`${edge.fromStep}.${edge.fromPort}-${edge.toStep}.${edge.toPort}`}
                className="flex w-fit flex-wrap items-center gap-2 rounded-md border bg-muted/30 px-2.5 py-1 font-mono text-[0.8125rem]"
              >
                <span>
                  {edge.fromStep}.{edge.fromPort} → {edge.toStep}.{edge.toPort}
                </span>
                {ef ? (
                  <Badge variant="outline" className="px-1.5 py-0 text-[10px]">
                    {ef.transferMode}
                  </Badge>
                ) : null}
              </li>
            );
          })}
          {recipe.outputs?.map((binding) => (
            <li
              key={`output-${binding.name}-${binding.fromStep}-${binding.fromPort}`}
              className="flex w-fit flex-wrap items-center gap-2 rounded-md border bg-muted/30 px-2.5 py-1 font-mono text-[0.8125rem]"
            >
              <span>
                {binding.fromStep}.{binding.fromPort} → output:{binding.name}
              </span>
              <Badge variant="outline" className="px-1.5 py-0 text-[10px]">
                named output
              </Badge>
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

function stepBadgeKind(status: StepStatus): BadgeKind {
  if (status === 'ok') return 'pass';
  if (status === 'error') return 'fail';
  if (status === 'running') return 'warn';
  return 'quiet';
}

function RunnableStepItem({
  step,
  trace,
  isLast,
}: {
  step: ResolvedRecipeStep;
  trace: RecipeStepTrace | undefined;
  isLast: boolean;
}) {
  const [previewOpen, setPreviewOpen] = useState(false);
  const status: StepStatus = trace?.status ?? 'idle';

  return (
    <li className="space-y-2">
      <div className="rounded-lg border p-4">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div className="flex flex-wrap items-center gap-2 text-sm">
            <span className="flex size-6 items-center justify-center rounded-full bg-muted font-mono text-xs">
              {step.index + 1}
            </span>
            <Mono className="font-medium">{step.stepId}</Mono>
            <span className="text-muted-foreground">uses</span>
            <Link
              className="font-medium underline-offset-4 hover:underline"
              to={`/tools/${step.tool.ref.id}/versions/${step.tool.ref.version}`}
            >
              {step.tool.name}
            </Link>
            <Badge variant="outline">{step.tool.ref.version}</Badge>
          </div>
          <div className="flex flex-wrap items-center gap-2">
            {trace?.resumedFromCheckpoint ? (
              <Badge variant="secondary" className="font-mono text-[0.65rem]">Resumed (OPFS)</Badge>
            ) : null}
            {trace?.streamed ? (
              <Badge variant="secondary" className="font-mono text-[0.65rem]">streamed</Badge>
            ) : null}
            {trace?.elapsedMs !== undefined ? (
              <span className="font-mono text-xs text-muted-foreground">{formatDurationMs(trace.elapsedMs)}</span>
            ) : null}
            <StatusBadge kind={stepBadgeKind(status)}>{status}</StatusBadge>
          </div>
        </div>

        {trace && (trace.inputBytes !== undefined || trace.outputBytes !== undefined) ? (
          <div className="mt-2 flex flex-wrap items-center gap-x-4 gap-y-1 text-xs text-muted-foreground">
            <span>
              Bytes:{' '}
              <Mono className="text-foreground">
                {trace.inputBytes !== undefined ? formatByteCount(trace.inputBytes) : '—'}
              </Mono>
              {' → '}
              <Mono className="text-foreground">
                {trace.outputBytes !== undefined ? formatByteCount(trace.outputBytes) : status === 'running' ? 'running…' : '—'}
              </Mono>
            </span>
            {trace.outputSha256 ? (
              <span className="truncate">
                Output SHA-256: <Mono className="text-foreground">{trace.outputSha256.slice(0, 16)}…</Mono>
              </span>
            ) : null}
          </div>
        ) : null}

        <CodeBlock className="mt-3 p-3">{JSON.stringify(step.config)}</CodeBlock>

        {status === 'error' && trace?.errorMessage ? (
          <Alert variant="destructive" className="mt-3">
            <AlertTriangle />
            <AlertDescription>
              {trace.failure ? <Mono className="font-medium">[{trace.failure}] </Mono> : null}
              {trace.errorMessage}
            </AlertDescription>
          </Alert>
        ) : null}

        {status === 'ok' && trace ? (
          <Collapsible open={previewOpen} onOpenChange={setPreviewOpen} className="mt-3">
            <CollapsibleTrigger asChild>
              <Button type="button" variant="ghost" size="sm" className="-ml-2 h-7 px-2 text-xs text-muted-foreground">
                {previewOpen ? <ChevronDown className="size-3.5" /> : <ChevronRight className="size-3.5" />}
                {previewOpen ? 'Hide step output' : `Inspect step output (${formatByteCount(trace.outputBytes ?? 0)})`}
              </Button>
            </CollapsibleTrigger>
            <CollapsibleContent className="mt-2 space-y-2">
              {trace.previewTruncated ? (
                <p className="text-xs text-muted-foreground">Preview truncated to 1 MiB. Full bytes were passed downstream.</p>
              ) : null}
              <CodeBlock
                aria-label={`Step ${step.stepId} output`}
                className="max-h-60 whitespace-pre-wrap break-all p-3"
              >
                {trace.preview ? trace.preview : <span className="text-muted-foreground">(empty output — 0 bytes)</span>}
              </CodeBlock>
            </CollapsibleContent>
          </Collapsible>
        ) : null}
      </div>

      {!isLast && step.outgoingEdge ? (
        <div className="flex items-center gap-2 pl-3 font-mono text-xs text-muted-foreground" aria-hidden="true">
          <ArrowDown className="size-3.5" />
          <span>
            {step.outgoingEdge.fromPort} → {step.outgoingEdge.toStep}.{step.outgoingEdge.toPort}
          </span>
        </div>
      ) : !isLast && step.outgoingEdges && step.outgoingEdges.length > 1 ? (
        <div className="flex items-center gap-2 pl-3 font-mono text-xs text-muted-foreground" aria-hidden="true">
          <ArrowDown className="size-3.5" />
          <span>
            {step.outgoingEdges[0].fromPort} → {step.outgoingEdges.map((edge) => `${edge.toStep}.${edge.toPort}`).join(', ')}
          </span>
        </div>
      ) : null}
    </li>
  );
}
